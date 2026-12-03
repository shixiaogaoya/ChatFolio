//! `SQLCipher` 4 逐库密钥派生、首页快验与单页 `HMAC-SHA512` / `AES-256-CBC` 解密。

use core::fmt;
#[cfg(test)]
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use aes::Aes256;
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha512;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::CryptoError;
use crate::key::{KeyHex, KeyMode, ResolvedKeyMode, normalize_rel_path};
use crate::{
    PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC,
    validate_first_page_len,
};

#[cfg(test)]
thread_local! {
    static PBKDF2_DERIVE_CALLS: Cell<usize> = const { Cell::new(0) };
}

type HmacSha512 = Hmac<Sha512>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;

/// 单页末尾 `HMAC-SHA512` 校验标签长度（字节）。
pub const HMAC_SIZE: usize = 64;

/// 单页末尾 `AES-256-CBC` `IV` 长度（字节）。
pub const IV_SIZE: usize = 16;

const HMAC_COVER_END: usize = SQLCIPHER4_PAGE_SIZE - HMAC_SIZE; // 4032
const PAYLOAD_END: usize = SQLCIPHER4_PAGE_SIZE - RESERVE_SIZE; // 4016

/// 数据库首页密钥校验状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerifyStatus {
    /// 已通过数据库真实首页 `HMAC-SHA512` 校验。
    Verified,
    /// 未通过校验。
    Rejected,
}

/// 单个数据库的派生加密密钥与 `HMAC` 校验密钥，离开作用域自动清零。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DerivedDbKeys {
    enc_key: [u8; 32],
    mac_key: [u8; 32],
}

impl DerivedDbKeys {
    /// 使用 32 字节原始密钥与 16 字节首页 `salt` 派生 `enc_key`（256,000 轮）与 `mac_key`（2 轮）。
    #[must_use]
    pub fn derive(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        Self::derive_from_passphrase(key, salt)
    }

    /// `Passphrase` 模式：使用 32 字节口令与 16 字节 `salt` 执行 256,000 轮 `PBKDF2-HMAC-SHA512`
    /// 派生 `enc_key`，并再执行 2 轮派生 `mac_key`。
    #[must_use]
    pub fn derive_from_passphrase(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        #[cfg(test)]
        PBKDF2_DERIVE_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
        let mut enc_key = [0_u8; 32];
        pbkdf2_hmac::<Sha512>(key.as_bytes(), salt, PBKDF2_ROUNDS, &mut enc_key);
        Self::from_enc_key_and_salt(enc_key, salt)
    }

    /// `RawEncKey` 模式：跳过 256,000 轮 `PBKDF2`，直接以 32 字节密钥作为 `enc_key`
    /// 并结合 `salt ^ 0x3a` 执行 2 轮 `PBKDF2-HMAC-SHA512` 派生 `mac_key`。
    #[must_use]
    pub fn from_raw_enc_key(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        Self::from_enc_key_and_salt(*key.as_bytes(), salt)
    }

    /// 对照数据库第 1 页（至少 4096 字节）按 `KeyMode` 解析并校验唯一有效的 `DerivedDbKeys` 与模式。
    pub fn resolve_for_first_page(
        key: &KeyHex,
        first_page: &[u8],
    ) -> Result<(Self, ResolvedKeyMode), CryptoError> {
        validate_first_page_len(first_page.len())?;
        let page = &first_page[..SQLCIPHER4_PAGE_SIZE];
        let salt: [u8; SALT_SIZE] =
            page[..SALT_SIZE]
                .try_into()
                .map_err(|_| CryptoError::InvalidPageLayout {
                    actual_bytes: first_page.len(),
                })?;

        match key.mode() {
            KeyMode::RawEncKey => {
                let derived = Self::from_raw_enc_key(key, &salt);
                verify_page_hmac(&derived.mac_key, page, 1)?;
                Ok((derived, ResolvedKeyMode::RawEncKey))
            }
            KeyMode::Passphrase => {
                let derived = Self::derive_from_passphrase(key, &salt);
                verify_page_hmac(&derived.mac_key, page, 1)?;
                Ok((derived, ResolvedKeyMode::Passphrase))
            }
            KeyMode::Auto => {
                let raw_derived = Self::from_raw_enc_key(key, &salt);
                match verify_page_hmac(&raw_derived.mac_key, page, 1) {
                    Ok(()) => return Ok((raw_derived, ResolvedKeyMode::RawEncKey)),
                    Err(CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. }) => {}
                    Err(other) => return Err(other),
                }

                let pass_derived = Self::derive_from_passphrase(key, &salt);
                verify_page_hmac(&pass_derived.mac_key, page, 1)?;
                Ok((pass_derived, ResolvedKeyMode::Passphrase))
            }
        }
    }

    fn from_enc_key_and_salt(enc_key: [u8; 32], salt: &[u8; SALT_SIZE]) -> Self {
        let mut mac_salt = [0_u8; SALT_SIZE];
        for (dst, &src) in mac_salt.iter_mut().zip(salt.iter()) {
            *dst = src ^ 0x3a;
        }
        let mut mac_key = [0_u8; 32];
        pbkdf2_hmac::<Sha512>(&enc_key, &mac_salt, 2, &mut mac_key);
        mac_salt.zeroize();

        Self { enc_key, mac_key }
    }

    #[must_use]
    pub(crate) const fn enc_key(&self) -> &[u8; 32] {
        &self.enc_key
    }

    #[must_use]
    pub(crate) const fn mac_key(&self) -> &[u8; 32] {
        &self.mac_key
    }
}

/// 校验证明给定 32 字节密钥是否匹配首页缓冲区（`page0` 至少 4096 字节），通过时返回解析出的模式。
pub fn verify_first_page_with_mode(
    key: &KeyHex,
    page0: &[u8],
) -> Result<Option<ResolvedKeyMode>, CryptoError> {
    match DerivedDbKeys::resolve_for_first_page(key, page0) {
        Ok((_, resolved)) => Ok(Some(resolved)),
        Err(CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// 校验证明给定 32 字节密钥是否匹配首页缓冲区（`page0` 至少 4096 字节）。
pub fn verify_first_page(key: &KeyHex, page0: &[u8]) -> Result<KeyVerifyStatus, CryptoError> {
    Ok(if verify_first_page_with_mode(key, page0)?.is_some() {
        KeyVerifyStatus::Verified
    } else {
        KeyVerifyStatus::Rejected
    })
}

/// 以严格只读模式打开数据库文件并读取前 4096 字节执行首页 `HMAC-SHA512` 校验，通过时返回解析出的模式。
pub fn verify_first_page_file_with_mode(
    key: &KeyHex,
    db_path: &Path,
) -> Result<Option<ResolvedKeyMode>, CryptoError> {
    let mut file = File::open(db_path)
        .map_err(|err| CryptoError::io(format!("只读打开数据库首页失败: {}", db_path.display()), &err))?;

    let mut page0 = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut read_total = 0_usize;
    while read_total < SQLCIPHER4_PAGE_SIZE {
        let n = file
            .read(&mut page0[read_total..])
            .map_err(|err| CryptoError::io(format!("读取数据库首页失败: {}", db_path.display()), &err))?;
        if n == 0 {
            break;
        }
        read_total += n;
    }

    validate_first_page_len(read_total)?;
    verify_first_page_with_mode(key, &page0)
}

/// 以严格只读模式打开数据库文件并读取前 4096 字节执行首页 `HMAC-SHA512` 校验。
pub fn verify_first_page_file(key: &KeyHex, db_path: &Path) -> Result<KeyVerifyStatus, CryptoError> {
    Ok(
        if verify_first_page_file_with_mode(key, db_path)?.is_some() {
            KeyVerifyStatus::Verified
        } else {
            KeyVerifyStatus::Rejected
        },
    )
}

/// 校验单个 4096 字节加密页的 `HMAC-SHA512`（1-based `page_no`）。
pub fn verify_page_hmac(
    mac_key: &[u8; 32],
    encrypted_page: &[u8],
    page_no: u32,
) -> Result<(), CryptoError> {
    if encrypted_page.len() != SQLCIPHER4_PAGE_SIZE || page_no == 0 {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: encrypted_page.len(),
        });
    }

    let offset = if page_no == 1 { SALT_SIZE } else { 0 };
    let mut mac = <HmacSha512 as Mac>::new_from_slice(mac_key)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    mac.update(&encrypted_page[offset..HMAC_COVER_END]);
    mac.update(&page_no.to_le_bytes());

    if mac
        .verify_slice(&encrypted_page[HMAC_COVER_END..SQLCIPHER4_PAGE_SIZE])
        .is_err()
    {
        return if page_no == 1 {
            Err(CryptoError::HmacMismatch)
        } else {
            Err(CryptoError::PageHmacMismatch { page_no })
        };
    }
    Ok(())
}

/// 解密单个 4096 字节加密页到 `out_page`：先验 `HMAC-SHA512`，再做 `AES-256-CBC` 解密，
/// 第 1 页写回 `SQLite format 3\0`，并清零末尾 80 字节保留区。
pub fn decrypt_page_into(
    derived: &DerivedDbKeys,
    encrypted_page: &[u8],
    page_no: u32,
    out_page: &mut [u8],
) -> Result<(), CryptoError> {
    if encrypted_page.len() != SQLCIPHER4_PAGE_SIZE || out_page.len() != SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: encrypted_page.len().min(out_page.len()),
        });
    }

    verify_page_hmac(&derived.mac_key, encrypted_page, page_no)?;

    let offset = if page_no == 1 { SALT_SIZE } else { 0 };
    let iv = &encrypted_page[PAYLOAD_END..HMAC_COVER_END];

    out_page[offset..PAYLOAD_END].copy_from_slice(&encrypted_page[offset..PAYLOAD_END]);
    let decryptor = Aes256CbcDec::new_from_slices(&derived.enc_key, iv)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    decryptor
        .decrypt_padded_mut::<NoPadding>(&mut out_page[offset..PAYLOAD_END])
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;

    if page_no == 1 {
        out_page[..SALT_SIZE].copy_from_slice(SQLITE_HEADER_MAGIC);
    }
    out_page[PAYLOAD_END..SQLCIPHER4_PAGE_SIZE].fill(0);
    Ok(())
}

/// 便捷单页解密，返回新建的 4096 字节明文页。
pub fn decrypt_page(
    derived: &DerivedDbKeys,
    encrypted_page: &[u8],
    page_no: u32,
) -> Result<[u8; SQLCIPHER4_PAGE_SIZE], CryptoError> {
    let mut out = [0_u8; SQLCIPHER4_PAGE_SIZE];
    decrypt_page_into(derived, encrypted_page, page_no, &mut out)?;
    Ok(out)
}

#[derive(Clone)]
struct CachedDerivedKeyEntry {
    derived: DerivedDbKeys,
    key_fingerprint: [u8; 4],
    key_mode: KeyMode,
    resolved_mode: ResolvedKeyMode,
}

impl Zeroize for CachedDerivedKeyEntry {
    fn zeroize(&mut self) {
        self.derived.zeroize();
        self.key_fingerprint.zeroize();
    }
}

/// 按 `(rel_path, salt)` 缓存单库派生密钥的内存缓存，离开作用域自动清零。
///
/// 在 `Passphrase` 模式下避免重复执行 256,000 轮 `PBKDF2-HMAC-SHA512`；
/// `Debug` 实现严格脱敏，仅输出当前缓存条目数。
#[derive(Default)]
pub struct DerivedDbKeyCache {
    entries: HashMap<(String, [u8; SALT_SIZE]), CachedDerivedKeyEntry>,
}

impl DerivedDbKeyCache {
    /// 创建空的派生密钥缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回当前缓存的数据库密钥条目数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 返回缓存是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 立即清零并清空全部缓存派生密钥。
    pub fn clear(&mut self) {
        self.zeroize();
    }

    /// 判断 `(rel_path, salt)` 是否已存在缓存条目（内部自动归一化相对路径）。
    #[must_use]
    pub fn contains(&self, rel_path: &str, salt: &[u8; SALT_SIZE]) -> bool {
        let key = (normalize_rel_path(rel_path), *salt);
        self.entries.contains_key(&key)
    }

    /// 按 `(rel_path, salt)` 命中并快速复验第 1 页 `HMAC-SHA512`，未命中时执行解析并写入缓存。
    pub fn get_or_resolve(
        &mut self,
        rel_path: &str,
        key: &KeyHex,
        first_page: &[u8],
    ) -> Result<(DerivedDbKeys, ResolvedKeyMode), CryptoError> {
        if let Some(hit) = self.get_cached(rel_path, key, first_page)? {
            return Ok(hit);
        }

        let page = &first_page[..SQLCIPHER4_PAGE_SIZE];
        let salt: [u8; SALT_SIZE] =
            page[..SALT_SIZE]
                .try_into()
                .map_err(|_| CryptoError::InvalidPageLayout {
                    actual_bytes: first_page.len(),
                })?;
        let (derived, resolved_mode) = DerivedDbKeys::resolve_for_first_page(key, page)?;
        self.insert_resolved(rel_path, salt, key, resolved_mode, derived.clone());
        Ok((derived, resolved_mode))
    }

    pub(crate) fn get_cached(
        &self,
        rel_path: &str,
        key: &KeyHex,
        first_page: &[u8],
    ) -> Result<Option<(DerivedDbKeys, ResolvedKeyMode)>, CryptoError> {
        validate_first_page_len(first_page.len())?;
        let page = &first_page[..SQLCIPHER4_PAGE_SIZE];
        let salt: [u8; SALT_SIZE] =
            page[..SALT_SIZE]
                .try_into()
                .map_err(|_| CryptoError::InvalidPageLayout {
                    actual_bytes: first_page.len(),
                })?;
        let cache_key = (normalize_rel_path(rel_path), salt);
        let Some(entry) = self.entries.get(&cache_key) else {
            return Ok(None);
        };
        if entry.key_fingerprint != key.fingerprint_prefix() || entry.key_mode != key.mode() {
            return Ok(None);
        }
        verify_page_hmac(entry.derived.mac_key(), page, 1)?;
        Ok(Some((entry.derived.clone(), entry.resolved_mode)))
    }

    pub(crate) fn insert_resolved(
        &mut self,
        rel_path: &str,
        salt: [u8; SALT_SIZE],
        key: &KeyHex,
        resolved_mode: ResolvedKeyMode,
        derived: DerivedDbKeys,
    ) {
        let cache_key = (normalize_rel_path(rel_path), salt);
        self.entries.insert(
            cache_key,
            CachedDerivedKeyEntry {
                derived,
                key_fingerprint: key.fingerprint_prefix(),
                key_mode: key.mode(),
                resolved_mode,
            },
        );
    }
}

impl Zeroize for DerivedDbKeyCache {
    fn zeroize(&mut self) {
        for (_, mut entry) in self.entries.drain() {
            entry.zeroize();
        }
        self.entries.shrink_to_fit();
    }
}

impl ZeroizeOnDrop for DerivedDbKeyCache {}

impl Drop for DerivedDbKeyCache {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl fmt::Debug for DerivedDbKeyCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DerivedDbKeyCache")
            .field("entries", &self.entries.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::test_support::write_synthetic_encrypted_db;

    const TEST_MASTER_HEX: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
    const TEST_ALT_HEX: &str =
        "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";

    fn must_ok<T, E: fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn assert_zeroize_on_drop<T: ZeroizeOnDrop>() {}

    #[test]
    fn derived_db_key_cache_reuses_passphrase_derivation_and_redacts_debug() {
        assert_zeroize_on_drop::<DerivedDbKeyCache>();

        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let db_path = tmp.path().join("msg.db");
        let pass_key = must_ok(KeyHex::from_passphrase_hex(TEST_MASTER_HEX), "解析主密钥");
        let alt_key = must_ok(KeyHex::from_passphrase_hex(TEST_ALT_HEX), "解析备选密钥");
        let salt = [0x42_u8; SALT_SIZE];

        must_ok(
            write_synthetic_encrypted_db(
                tmp.path(),
                &db_path,
                &pass_key,
                salt,
                &["CREATE TABLE t (id INTEGER PRIMARY KEY);"],
            ),
            "写入加密测试库",
        );
        let enc_bytes = must_ok(std::fs::read(&db_path), "读取加密测试库");
        let page0 = &enc_bytes[..SQLCIPHER4_PAGE_SIZE];

        let mut cache = DerivedDbKeyCache::new();
        assert!(cache.is_empty());

        PBKDF2_DERIVE_CALLS.with(|c| c.set(0));
        let (first_keys, mode1) = must_ok(
            cache.get_or_resolve("message/message_0.db", &pass_key, page0),
            "首次派生密钥并写入缓存",
        );
        assert_eq!(mode1, ResolvedKeyMode::Passphrase);
        assert_eq!(PBKDF2_DERIVE_CALLS.with(Cell::get), 1);
        assert_eq!(cache.len(), 1);
        assert!(cache.contains("./Message\\Message_0.db", &salt));

        // 命中缓存：路径格式不同但归一化一致，不再调用 256,000 轮 PBKDF2
        let (second_keys, mode2) = must_ok(
            cache.get_or_resolve("./Message\\Message_0.db", &pass_key, page0),
            "二次命中缓存",
        );
        assert_eq!(mode2, ResolvedKeyMode::Passphrase);
        assert_eq!(PBKDF2_DERIVE_CALLS.with(Cell::get), 1);
        assert_eq!(first_keys.enc_key(), second_keys.enc_key());
        assert_eq!(first_keys.mac_key(), second_keys.mac_key());

        // Debug 仅输出条目数，绝不含密钥、路径或盐值
        let dbg = format!("{cache:?}");
        assert_eq!(dbg, "DerivedDbKeyCache { entries: 1 }");
        assert!(!dbg.contains("message"));
        assert!(!dbg.contains("4242"));
        assert!(!dbg.contains("00112233"));

        // 更换错误密钥不能误命中已缓存条目
        let wrong_res = cache.get_or_resolve("message/message_0.db", &alt_key, page0);
        assert_eq!(wrong_res.err(), Some(CryptoError::HmacMismatch));
        assert_eq!(cache.len(), 1);

        // clear() 清零后重新触发派生
        cache.clear();
        assert!(cache.is_empty());
        assert!(!cache.contains("message/message_0.db", &salt));
        PBKDF2_DERIVE_CALLS.with(|c| c.set(0));
        let _ = must_ok(
            cache.get_or_resolve("message/message_0.db", &pass_key, page0),
            "clear 后重新派生",
        );
        assert_eq!(PBKDF2_DERIVE_CALLS.with(Cell::get), 1);
    }
}
