//! 脱敏密钥类型（`KeyHex`、`OfflineV2MediaKey`）与统一 `KeySet` 解析契约。

use core::fmt;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::CryptoError;

/// 32 字节数据库主密钥长度。
pub const MASTER_KEY_BYTES: usize = 32;

/// 16 字节离线 V2 媒体 AES 密钥长度。
pub const V2_AES_KEY_BYTES: usize = 16;

/// 16 字节离线自定义表情 AES-128-CBC 密钥长度。
pub const EMOTICON_AES_KEY_BYTES: usize = 16;

/// 数据库密钥的派生解析模式，兼容传统 `passphrase`（256,000 轮 `PBKDF2`）与微信 `4.1.10+`/`4.2` `raw_enc_key` 直解。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyMode {
    /// 自动判定：优先校验 `RawEncKey`（2 轮 `mac_key`），未命中再回退 `Passphrase`（256,000 轮 `PBKDF2`）。
    #[default]
    Auto,
    /// 口令模式：执行 256,000 轮 `PBKDF2-HMAC-SHA512` 派生单库 `enc_key`。
    Passphrase,
    /// 原始派生密钥模式：直接以 32 字节作为 `enc_key`，仅执行 2 轮 `mac_key` 派生。
    RawEncKey,
}

impl KeyMode {
    /// 是否为自动模式。
    #[must_use]
    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// 首页校验后实际确认的密钥模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedKeyMode {
    /// 已通过 256,000 轮 `PBKDF2-HMAC-SHA512` 派生校验。
    Passphrase,
    /// 已通过 `raw_enc_key` 直接校验。
    RawEncKey,
}

/// 严格脱敏的 32 字节数据库密钥包装类型。
///
/// 底层字节实现 `Zeroize` 与 `ZeroizeOnDrop`，`Debug` 与 `Display` 仅输出真实 `SHA-256` 前 4 字节指纹。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct KeyHex {
    raw: [u8; MASTER_KEY_BYTES],
    fingerprint_prefix: [u8; 4],
    #[zeroize(skip)]
    mode: KeyMode,
}

impl KeyHex {
    /// 从 64 位十六进制字符串解析 32 字节密钥（默认 `KeyMode::Auto`），并计算 `SHA-256` 脱敏指纹。
    pub fn from_hex(hex: &str) -> Result<Self, CryptoError> {
        Self::from_hex_with_mode(hex, KeyMode::Auto)
    }

    /// 从 64 位十六进制字符串及显式 `KeyMode` 解析 32 字节密钥。
    pub fn from_hex_with_mode(hex: &str, mode: KeyMode) -> Result<Self, CryptoError> {
        let raw = decode_hex_array::<MASTER_KEY_BYTES>(hex)?;
        Ok(Self::from_bytes_with_mode(raw, mode))
    }

    /// 解析显式标注为 `KeyMode::RawEncKey` 的 64 位十六进制密钥。
    pub fn from_raw_enc_hex(hex: &str) -> Result<Self, CryptoError> {
        Self::from_hex_with_mode(hex, KeyMode::RawEncKey)
    }

    /// 解析显式标注为 `KeyMode::Passphrase` 的 64 位十六进制密钥。
    pub fn from_passphrase_hex(hex: &str) -> Result<Self, CryptoError> {
        Self::from_hex_with_mode(hex, KeyMode::Passphrase)
    }

    /// 从 32 字节原始数组构造密钥（默认 `KeyMode::Auto`）并计算 `SHA-256` 脱敏指纹。
    #[must_use]
    pub fn from_bytes(bytes: [u8; MASTER_KEY_BYTES]) -> Self {
        Self::from_bytes_with_mode(bytes, KeyMode::Auto)
    }

    /// 从 32 字节原始数组与显式 `KeyMode` 构造密钥。
    #[must_use]
    pub fn from_bytes_with_mode(bytes: [u8; MASTER_KEY_BYTES], mode: KeyMode) -> Self {
        let digest = Sha256::digest(bytes);
        let fingerprint_prefix = [digest[0], digest[1], digest[2], digest[3]];
        Self {
            raw: bytes,
            fingerprint_prefix,
            mode,
        }
    }

    /// 构造显式 `KeyMode::RawEncKey` 的 32 字节密钥。
    #[must_use]
    pub fn from_raw_enc_bytes(bytes: [u8; MASTER_KEY_BYTES]) -> Self {
        Self::from_bytes_with_mode(bytes, KeyMode::RawEncKey)
    }

    /// 构造显式 `KeyMode::Passphrase` 的 32 字节密钥。
    #[must_use]
    pub fn from_passphrase_bytes(bytes: [u8; MASTER_KEY_BYTES]) -> Self {
        Self::from_bytes_with_mode(bytes, KeyMode::Passphrase)
    }

    /// 返回附加指定 `KeyMode` 的副本。
    #[must_use]
    pub const fn with_mode(mut self, mode: KeyMode) -> Self {
        self.mode = mode;
        self
    }

    /// 返回当前密钥配置的派生解析模式。
    #[must_use]
    pub const fn mode(&self) -> KeyMode {
        self.mode
    }

    /// 借用原始 32 字节密钥切片（仅限内存加解密调用）。
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; MASTER_KEY_BYTES] {
        &self.raw
    }

    #[must_use]
    pub(crate) const fn fingerprint_prefix(&self) -> [u8; 4] {
        self.fingerprint_prefix
    }

    /// 返回不可逆的 8 位十六进制脱敏指纹（`fp:xxxxxxxx`）。
    #[must_use]
    pub fn redacted_tag(&self) -> String {
        format_fingerprint(self.fingerprint_prefix)
    }

    /// 导出装在 `Zeroizing<String>` 中的 64 位小写十六进制密钥。
    #[must_use]
    pub fn to_hex_zeroizing(&self) -> Zeroizing<String> {
        encode_hex_zeroizing(&self.raw)
    }
}

impl fmt::Debug for KeyHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyHex([REDACTED; {}])", self.redacted_tag())
    }
}

impl fmt::Display for KeyHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED; {}]", self.redacted_tag())
    }
}

/// 离线 V2 媒体密钥（16 字节 `AES` 密钥 + 1 字节 `XOR` 密钥）。
///
/// 实现 `Zeroize` 与 `ZeroizeOnDrop`，`Debug` 与 `Display` 严格脱敏。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct OfflineV2MediaKey {
    aes_key: [u8; V2_AES_KEY_BYTES],
    xor_key: u8,
    fingerprint_prefix: [u8; 4],
}

impl OfflineV2MediaKey {
    /// 从原始 16 字节 `AES` 密钥与 1 字节 `XOR` 密钥构造，并计算 `SHA-256` 脱敏指纹。
    #[must_use]
    pub fn from_raw(aes_key: [u8; V2_AES_KEY_BYTES], xor_key: u8) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(aes_key);
        hasher.update([xor_key]);
        let digest = hasher.finalize();
        let fingerprint_prefix = [digest[0], digest[1], digest[2], digest[3]];
        Self {
            aes_key,
            xor_key,
            fingerprint_prefix,
        }
    }

    /// 从 32 位十六进制 `AES` 密钥字符串与 `XOR` 字节构造。
    pub fn from_aes_hex_and_xor(aes_hex: &str, xor_key: u8) -> Result<Self, CryptoError> {
        let aes_key = decode_hex_array::<V2_AES_KEY_BYTES>(aes_hex)?;
        Ok(Self::from_raw(aes_key, xor_key))
    }

    /// 返回 16 字节 `AES` 密钥引用。
    #[must_use]
    pub const fn aes_key(&self) -> &[u8; V2_AES_KEY_BYTES] {
        &self.aes_key
    }

    /// 返回 1 字节 `XOR` 密钥。
    #[must_use]
    pub const fn xor_key(&self) -> u8 {
        self.xor_key
    }

    /// 返回不可逆的 8 位十六进制脱敏指纹（`fp:xxxxxxxx`）。
    #[must_use]
    pub fn redacted_tag(&self) -> String {
        format_fingerprint(self.fingerprint_prefix)
    }
}

impl fmt::Debug for OfflineV2MediaKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OfflineV2MediaKey([REDACTED; {}])", self.redacted_tag())
    }
}

impl fmt::Display for OfflineV2MediaKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED; {}]", self.redacted_tag())
    }
}

/// 离线自定义表情 `AES-128-CBC` 密钥（16 字节，用于无本地 `kvcomm` 时的兜底解密）。
///
/// 实现 `Zeroize` 与 `ZeroizeOnDrop`，`Debug` 与 `Display` 严格脱敏。
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct OfflineEmoticonKey {
    aes_key: [u8; EMOTICON_AES_KEY_BYTES],
    fingerprint_prefix: [u8; 4],
}

impl OfflineEmoticonKey {
    /// 从原始 16 字节 `AES` 密钥构造，并计算 `SHA-256` 脱敏指纹。
    #[must_use]
    pub fn from_raw(aes_key: [u8; EMOTICON_AES_KEY_BYTES]) -> Self {
        let digest = Sha256::digest(aes_key);
        let fingerprint_prefix = [digest[0], digest[1], digest[2], digest[3]];
        Self {
            aes_key,
            fingerprint_prefix,
        }
    }

    /// 从 32 位十六进制 `AES` 密钥字符串构造。
    pub fn from_aes_hex(aes_hex: &str) -> Result<Self, CryptoError> {
        let aes_key = decode_hex_array::<EMOTICON_AES_KEY_BYTES>(aes_hex)?;
        Ok(Self::from_raw(aes_key))
    }

    /// 返回 16 字节 `AES` 密钥引用。
    #[must_use]
    pub const fn aes_key(&self) -> &[u8; EMOTICON_AES_KEY_BYTES] {
        &self.aes_key
    }

    /// 返回不可逆的 8 位十六进制脱敏指纹（`fp:xxxxxxxx`）。
    #[must_use]
    pub fn redacted_tag(&self) -> String {
        format_fingerprint(self.fingerprint_prefix)
    }
}

impl fmt::Debug for OfflineEmoticonKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OfflineEmoticonKey([REDACTED; {}])", self.redacted_tag())
    }
}

impl fmt::Display for OfflineEmoticonKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[REDACTED; {}]", self.redacted_tag())
    }
}

/// 统一密钥集合，兼容单主密钥、`Per-DB` 相对路径映射、离线 V2 媒体密钥与离线表情包密钥。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct KeySet {
    /// 可选全局主密钥（当 `db_keys` 未精确命中时作为兜底）。
    pub master_key: Option<KeyHex>,
    /// 按数据库相对路径（或文件名）索引的 `Per-DB` 密钥映射。
    pub db_keys: BTreeMap<String, KeyHex>,
    /// 可选离线 V2 媒体解密密钥。
    pub v2_media_key: Option<OfflineV2MediaKey>,
    /// 可选离线自定义表情 `AES-128-CBC` 密钥（缺失 `kvcomm` 时兜底使用）。
    pub emoticon_key: Option<OfflineEmoticonKey>,
}

impl KeySet {
    /// 创建空 `KeySet`。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 构造仅含单主密钥的 `KeySet`。
    #[must_use]
    pub fn with_master_key(master_key: KeyHex) -> Self {
        Self {
            master_key: Some(master_key),
            db_keys: BTreeMap::new(),
            v2_media_key: None,
            emoticon_key: None,
        }
    }

    /// 归一化相对路径后插入一条 `Per-DB` 密钥。
    pub fn insert_db_key(&mut self, rel_path: &str, key: KeyHex) {
        self.db_keys.insert(normalize_rel_path(rel_path), key);
    }

    /// 解析目标数据库相对路径对应的解密密钥。
    ///
    /// 匹配优先级：归一化精确相对路径 -> 仅文件名匹配 -> 回退 `master_key`。
    #[must_use]
    pub fn resolve_for_db(&self, rel_path: &str) -> Option<&KeyHex> {
        let normalized = normalize_rel_path(rel_path);
        if let Some(exact) = self.db_keys.get(&normalized) {
            return Some(exact);
        }
        if let Some((_, matched)) = self
            .db_keys
            .iter()
            .find(|(k, _)| normalize_rel_path(k) == normalized)
        {
            return Some(matched);
        }

        if let Some(file_name) = normalized.rsplit('/').next().filter(|s| !s.is_empty()) {
            if let Some(by_name) = self.db_keys.get(file_name) {
                return Some(by_name);
            }
            if let Some((_, matched)) = self.db_keys.iter().find(|(k, _)| {
                normalize_rel_path(k)
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name == file_name)
            }) {
                return Some(matched);
            }
        }

        self.master_key.as_ref()
    }

    /// 从 JSON 字符串解析 `KeySet`。
    ///
    /// 兼容 `master_key` / `key_hex`、`db_keys`、`v2_media_key` 及可选 `key_mode` /
    /// `master_key_mode` / `db_key_modes` 字段，解析后临时字符串均在作用域结束时自动清零。
    pub fn from_json_str(json: &str) -> Result<Self, CryptoError> {
        let raw: KeySetJsonRaw =
            serde_json::from_str(json).map_err(|err| CryptoError::JsonError(err.to_string()))?;

        let master_mode = raw.master_key_mode.unwrap_or(raw.key_mode);
        let master_hex = raw.master_key.as_deref().or(raw.key_hex.as_deref());
        let master_key = match master_hex {
            Some(hex) if !hex.trim().is_empty() => {
                Some(KeyHex::from_hex_with_mode(hex, master_mode)?)
            }
            _ => None,
        };

        let mut normalized_modes = BTreeMap::new();
        for (rel_path, mode) in &raw.db_key_modes {
            let norm = normalize_rel_path(rel_path);
            if !norm.is_empty() {
                normalized_modes.insert(norm, *mode);
            }
        }

        let mut db_keys = BTreeMap::new();
        for (rel_path, hex) in &raw.db_keys {
            let norm = normalize_rel_path(rel_path);
            if norm.is_empty() {
                return Err(CryptoError::JsonError(
                    "db_keys 中存在空的数据库相对路径".to_owned(),
                ));
            }
            let mode = normalized_modes
                .get(&norm)
                .copied()
                .unwrap_or(raw.key_mode);
            db_keys.insert(norm, KeyHex::from_hex_with_mode(hex, mode)?);
        }

        let v2_media_key = match raw.v2_media_key.as_ref() {
            Some(v2) => Some(OfflineV2MediaKey::from_aes_hex_and_xor(
                &v2.aes_key_hex,
                v2.xor_key,
            )?),
            None => None,
        };

        let emoticon_key = match raw.emoticon_key.as_ref() {
            Some(em) => Some(OfflineEmoticonKey::from_aes_hex(em.aes_key_hex())?),
            None => None,
        };

        Ok(Self {
            master_key,
            db_keys,
            v2_media_key,
            emoticon_key,
        })
    }

    /// 将 `KeySet` 序列化为装在 `Zeroizing<String>` 中的 JSON 字符串。
    pub fn to_json_zeroizing(&self) -> Result<Zeroizing<String>, CryptoError> {
        let master_key_mode = self
            .master_key
            .as_ref()
            .map(KeyHex::mode)
            .filter(|m| !m.is_auto());
        let mut raw = KeySetJsonSer {
            master_key: self
                .master_key
                .as_ref()
                .map(|k| k.to_hex_zeroizing().to_string()),
            master_key_mode,
            db_keys: BTreeMap::new(),
            db_key_modes: BTreeMap::new(),
            v2_media_key: self.v2_media_key.as_ref().map(|v2| V2MediaKeyJsonRaw {
                aes_key_hex: encode_hex_zeroizing(v2.aes_key()).to_string(),
                xor_key: v2.xor_key(),
            }),
            emoticon_key: self
                .emoticon_key
                .as_ref()
                .map(|em| encode_hex_zeroizing(em.aes_key()).to_string()),
        };

        for (rel_path, key) in &self.db_keys {
            let norm = normalize_rel_path(rel_path);
            raw.db_keys
                .insert(norm.clone(), key.to_hex_zeroizing().to_string());
            if !key.mode().is_auto() {
                raw.db_key_modes.insert(norm, key.mode());
            }
        }

        let serialized = serde_json::to_string_pretty(&raw)
            .map_err(|err| CryptoError::JsonError(err.to_string()))?;
        Ok(Zeroizing::new(serialized))
    }
}

impl fmt::Debug for KeySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("KeySet");
        let master_tag = self
            .master_key
            .as_ref()
            .map_or_else(|| "None".to_owned(), KeyHex::redacted_tag);
        s.field("master_key", &master_tag);

        let db_tags: BTreeMap<String, String> = self
            .db_keys
            .iter()
            .map(|(path, key)| (normalize_rel_path(path), key.redacted_tag()))
            .collect();
        s.field("db_keys", &db_tags);

        let v2_tag = self
            .v2_media_key
            .as_ref()
            .map_or_else(|| "None".to_owned(), OfflineV2MediaKey::redacted_tag);
        s.field("v2_media_key", &v2_tag);

        let emoticon_tag = self
            .emoticon_key
            .as_ref()
            .map_or_else(|| "None".to_owned(), OfflineEmoticonKey::redacted_tag);
        s.field("emoticon_key", &emoticon_tag);
        s.finish()
    }
}

impl fmt::Display for KeySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Deserialize)]
struct KeySetJsonRaw {
    #[serde(default)]
    master_key: Option<String>,
    #[serde(default)]
    key_hex: Option<String>,
    #[serde(default)]
    key_mode: KeyMode,
    #[serde(default)]
    master_key_mode: Option<KeyMode>,
    #[serde(default)]
    db_keys: BTreeMap<String, String>,
    #[serde(default)]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(default)]
    v2_media_key: Option<V2MediaKeyJsonRaw>,
    #[serde(default)]
    emoticon_key: Option<EmoticonKeyJsonRaw>,
}

impl Drop for KeySetJsonRaw {
    fn drop(&mut self) {
        if let Some(ref mut mk) = self.master_key {
            mk.zeroize();
        }
        if let Some(ref mut kh) = self.key_hex {
            kh.zeroize();
        }
        for val in self.db_keys.values_mut() {
            val.zeroize();
        }
        if let Some(ref mut v2) = self.v2_media_key {
            v2.zeroize();
        }
        if let Some(ref mut em) = self.emoticon_key {
            em.zeroize();
        }
    }
}

#[derive(Serialize)]
struct KeySetJsonSer {
    #[serde(skip_serializing_if = "Option::is_none")]
    master_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    master_key_mode: Option<KeyMode>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    db_keys: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    v2_media_key: Option<V2MediaKeyJsonRaw>,
    #[serde(skip_serializing_if = "Option::is_none")]
    emoticon_key: Option<String>,
}

impl Drop for KeySetJsonSer {
    fn drop(&mut self) {
        if let Some(ref mut mk) = self.master_key {
            mk.zeroize();
        }
        for val in self.db_keys.values_mut() {
            val.zeroize();
        }
        if let Some(ref mut v2) = self.v2_media_key {
            v2.zeroize();
        }
        if let Some(ref mut em) = self.emoticon_key {
            em.zeroize();
        }
    }
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct V2MediaKeyJsonRaw {
    aes_key_hex: String,
    xor_key: u8,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum EmoticonKeyJsonRaw {
    Hex(String),
    Object { aes_key_hex: String },
}

impl EmoticonKeyJsonRaw {
    fn aes_key_hex(&self) -> &str {
        match self {
            Self::Hex(hex) => hex,
            Self::Object { aes_key_hex } => aes_key_hex,
        }
    }
}

impl Zeroize for EmoticonKeyJsonRaw {
    fn zeroize(&mut self) {
        match self {
            Self::Hex(hex) => hex.zeroize(),
            Self::Object { aes_key_hex } => aes_key_hex.zeroize(),
        }
    }
}

impl Drop for EmoticonKeyJsonRaw {
    fn drop(&mut self) {
        self.zeroize();
    }
}

/// 归一化数据库相对路径：反斜杠转正斜杠、去除前缀 `./` 与 `/`、转小写。
#[must_use]
pub fn normalize_rel_path(rel_path: &str) -> String {
    let replaced = rel_path.trim().replace('\\', "/");
    let mut current = replaced.as_str();
    loop {
        if let Some(rest) = current.strip_prefix("./") {
            current = rest;
        } else if let Some(rest) = current.strip_prefix('/') {
            current = rest;
        } else {
            break;
        }
    }
    current.to_ascii_lowercase()
}

fn format_fingerprint(prefix: [u8; 4]) -> String {
    format!(
        "fp:{:02x}{:02x}{:02x}{:02x}",
        prefix[0], prefix[1], prefix[2], prefix[3]
    )
}

fn encode_hex_zeroizing(bytes: &[u8]) -> Zeroizing<String> {
    const HEX_LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = Zeroizing::new(String::with_capacity(bytes.len() * 2));
    for &b in bytes {
        out.push(char::from(HEX_LUT[usize::from(b >> 4)]));
        out.push(char::from(HEX_LUT[usize::from(b & 0x0f)]));
    }
    out
}

fn decode_hex_array<const N: usize>(hex: &str) -> Result<[u8; N], CryptoError> {
    let trimmed = hex.trim();
    let expected_hex_len = N * 2;
    if trimmed.len() != expected_hex_len {
        return Err(CryptoError::InvalidKeyLength {
            expected: N,
            actual: trimmed.len() / 2,
        });
    }

    let mut raw = [0_u8; N];
    let bytes = trimmed.as_bytes();
    let (chunks, _) = bytes.as_chunks::<2>();
    for (idx, pair) in chunks.iter().enumerate() {
        let hi = decode_hex_nibble(pair[0])?;
        let lo = decode_hex_nibble(pair[1])?;
        raw[idx] = (hi << 4) | lo;
    }
    Ok(raw)
}

fn decode_hex_nibble(byte: u8) -> Result<u8, CryptoError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CryptoError::HexError(format!(
            "包含非法十六进制字符: 0x{byte:02x}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn must_ok<T, E: fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    #[test]
    fn offline_emoticon_key_roundtrip_and_redacted_display() {
        let hex = "00112233445566778899aabbccddeeff";
        let key = must_ok(OfflineEmoticonKey::from_aes_hex(hex), "合法 32 位表情密钥应解析");
        assert_eq!(
            key.aes_key(),
            &[
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff
            ]
        );
        let dbg = format!("{key:?}");
        let disp = format!("{key}");
        assert!(!dbg.contains("001122334455"));
        assert!(!disp.contains("aabbccddeeff"));
        assert!(dbg.contains("REDACTED"));
        assert!(disp.starts_with("[REDACTED; fp:"));

        let mut key_set = KeySet::new();
        key_set.emoticon_key = Some(key.clone());
        let json = must_ok(key_set.to_json_zeroizing(), "序列化含 emoticon_key 的 KeySet");
        let parsed = must_ok(KeySet::from_json_str(&json), "反序列化 hex emoticon_key");
        assert_eq!(parsed.emoticon_key.as_ref(), Some(&key));

        let object_json = format!(r#"{{"emoticon_key":{{"aes_key_hex":"{hex}"}}}}"#);
        let parsed_obj = must_ok(
            KeySet::from_json_str(&object_json),
            "反序列化对象形式 emoticon_key",
        );
        assert_eq!(parsed_obj.emoticon_key.as_ref(), Some(&key));
    }

    #[test]
    fn offline_emoticon_key_rejects_bad_length() {
        let err = OfflineEmoticonKey::from_aes_hex("00112233");
        assert!(matches!(err, Err(CryptoError::InvalidKeyLength { .. })));
    }
}
