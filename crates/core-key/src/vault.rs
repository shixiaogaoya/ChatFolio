//! 账号隔离的 `Windows DPAPI`（`CurrentUser` 作用域）本地加密保险库 `accounts/<account_id>/vault.dpapi`。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static VAULT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

use chatfolio_core_crypto::{
    KeyMode, KeySet, OfflineEmoticonKey, OfflineV2MediaKey, normalize_rel_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::KeyError;
use crate::verify::{VerifiedKeySetReport, verify_keyset_against_db_storage};
use crate::win32_ffi::{dpapi_protect, dpapi_unprotect};

const VAULT_FILE_NAME: &str = "vault.dpapi";
const VAULT_SCHEMA_VERSION: u32 = 1;

/// 账号密钥来源类型（支持本机多账号与手动指定离线 `xwechat_files` 目录导入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSourceKind {
    /// 本机微信进程只读内存扫描。
    LocalProcess,
    /// 手动指定离线 `xwechat_files` 备份目录导入。
    OfflineDirectory,
    /// 用户手动导入 `KeySet` / 十六进制密钥。
    ManualImport,
    /// 外部 `providers/` CLI 扩展提供。
    ExternalProvider,
}

/// 加密保存于 `vault.dpapi` 中的账号与目录导入元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultMetadata {
    /// 保险库格式版本号。
    pub schema_version: u32,
    /// 账号隔离目录名（对应 `accounts/<account_id>`）。
    pub account_id: String,
    /// 微信账号 `wxid`。
    pub wxid: String,
    /// 密钥与目录来源类型。
    pub source_kind: AccountSourceKind,
    /// 可选关联的 `xwechat_files` 根目录（本机或离线备份目录）。
    pub xwechat_files_dir: Option<String>,
    /// 目标账号 `db_storage` 目录路径。
    pub db_storage_dir: String,
    /// 最近一次验真保存的 Unix 秒级时间戳。
    pub saved_at_unix: u64,
}

impl VaultMetadata {
    /// 创建本机运行态或离线 `xwechat_files` 导入元数据。
    #[must_use]
    pub fn new(
        account_id: impl Into<String>,
        wxid: impl Into<String>,
        source_kind: AccountSourceKind,
        db_storage_dir: impl Into<String>,
    ) -> Self {
        let saved_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            schema_version: VAULT_SCHEMA_VERSION,
            account_id: account_id.into(),
            wxid: wxid.into(),
            source_kind,
            xwechat_files_dir: None,
            db_storage_dir: db_storage_dir.into(),
            saved_at_unix,
        }
    }

    /// 绑定离线或本机 `xwechat_files` 根目录路径。
    #[must_use]
    pub fn with_xwechat_files_dir(mut self, dir: impl Into<String>) -> Self {
        self.xwechat_files_dir = Some(dir.into());
        self
    }
}

/// 从 `vault.dpapi` 加载并重新通过真实数据库首页 `HMAC-SHA512` 自检后的完整保险库状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedVault {
    /// 账号与目录元数据。
    pub metadata: VaultMetadata,
    /// 已重新验真的统一 `KeySet`（含可选 `v2_media_key` 与 `emoticon_key`）。
    pub key_set: KeySet,
    /// 本次加载复用自检的验证报告。
    pub verification: VerifiedKeySetReport,
}

/// 从账号 `vault.dpapi` 只读解封的离线媒体解密密钥组（均已脱敏）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultOfflineMediaKeys {
    /// 可选离线 V2 图片媒体密钥。
    pub v2_media_key: Option<OfflineV2MediaKey>,
    /// 可选离线自定义表情 `AES-128-CBC` 密钥。
    pub emoticon_key: Option<OfflineEmoticonKey>,
}

#[derive(Serialize, Deserialize)]
struct VaultPayloadSerDe {
    metadata: VaultMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_key_mode: Option<KeyMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    db_keys: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v2_media_key: Option<VaultV2MediaSerDe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    emoticon_key: Option<String>,
}

impl Drop for VaultPayloadSerDe {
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
struct VaultV2MediaSerDe {
    aes_key_hex: String,
    xor_key: u8,
}

/// 校验 `account_id` 合法性，防止路径穿越污染工作区目录。
pub fn validate_account_id(account_id: &str) -> Result<(), KeyError> {
    let trimmed = account_id.trim();
    if trimmed.is_empty()
        || trimmed != account_id
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return Err(KeyError::InvalidAccountId {
            account_id: account_id.to_owned(),
        });
    }
    Ok(())
}

/// 解析账号隔离保险库文件路径：`<workspace_dir>/accounts/<account_id>/vault.dpapi`。
pub fn vault_file_path(workspace_dir: &Path, account_id: &str) -> Result<PathBuf, KeyError> {
    validate_account_id(account_id)?;
    Ok(workspace_dir
        .join("accounts")
        .join(account_id)
        .join(VAULT_FILE_NAME))
}

/// 列出工作目录下已保存 `vault.dpapi` 的所有账号 `account_id`（按字典序）。
pub fn list_vault_accounts(workspace_dir: &Path) -> Result<Vec<String>, KeyError> {
    let accounts_root = workspace_dir.join("accounts");
    if !accounts_root.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&accounts_root).map_err(|err| {
        KeyError::io(
            format!("读取账号目录失败: {}", accounts_root.display()),
            &err,
        )
    })?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            KeyError::io(
                format!("读取账号目录项失败: {}", accounts_root.display()),
                &err,
            )
        })?;
        let path = entry.path();
        if path.is_dir()
            && path.join(VAULT_FILE_NAME).is_file()
            && let Some(name) = path.file_name().and_then(|s| s.to_str())
            && validate_account_id(name).is_ok()
        {
            out.push(name.to_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// 在强制完成逐库 `HMAC-SHA512` 验真后，使用 `Windows DPAPI`（`CurrentUser`）原子加密保存 `accounts/<account_id>/vault.dpapi`。
pub fn save_verified_vault(
    workspace_dir: &Path,
    metadata: &VaultMetadata,
    key_set: &KeySet,
    target_dbs: &[String],
) -> Result<PathBuf, KeyError> {
    let vault_path = vault_file_path(workspace_dir, &metadata.account_id)?;
    let db_storage_dir = Path::new(metadata.db_storage_dir.trim());
    verify_keyset_against_db_storage(key_set, db_storage_dir, None, target_dbs)?;

    let json_key_set = key_set.to_json_zeroizing()?;
    let raw_key_fields: RawKeySetFields = serde_json::from_str(&json_key_set).map_err(|err| {
        KeyError::Json {
            context: "解析序列化 KeySet 失败".to_owned(),
            detail: err.to_string(),
        }
    })?;

    let payload = VaultPayloadSerDe {
        metadata: metadata.clone(),
        master_key: raw_key_fields.master_key.clone(),
        master_key_mode: raw_key_fields.master_key_mode,
        db_keys: raw_key_fields.db_keys.clone(),
        db_key_modes: raw_key_fields.db_key_modes.clone(),
        v2_media_key: raw_key_fields.v2_media_key.as_ref().map(|v2| VaultV2MediaSerDe {
            aes_key_hex: v2.aes_key_hex.clone(),
            xor_key: v2.xor_key,
        }),
        emoticon_key: raw_key_fields.emoticon_key.clone(),
    };
    drop(raw_key_fields);

    let serialized = Zeroizing::new(serde_json::to_string(&payload).map_err(|err| KeyError::Json {
        context: "序列化保险库记录失败".to_owned(),
        detail: err.to_string(),
    })?);
    drop(payload);

    let entropy = account_entropy(&metadata.account_id);
    let protected = dpapi_protect(serialized.as_bytes(), Some(&entropy))?;

    if let Some(parent) = vault_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| KeyError::io(format!("创建账号保险库目录失败: {}", parent.display()), &err))?;
    }
    let tmp_path = create_and_write_exclusive_vault_tmp(&vault_path, &protected)?;
    if let Err(err) = fs::rename(&tmp_path, &vault_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(KeyError::io(
            format!("原子落盘保险库失败: {}", vault_path.display()),
            &err,
        ));
    }

    Ok(vault_path)
}

fn create_and_write_exclusive_vault_tmp(
    vault_path: &Path,
    protected: &[u8],
) -> Result<PathBuf, KeyError> {
    let parent = vault_path.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    for _ in 0..64_u8 {
        let seq = VAULT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".vault.dpapi.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(protected).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(KeyError::io(
                        format!("写入临时保险库失败: {}", tmp_path.display()),
                        &err,
                    ));
                }
                return Ok(tmp_path);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(KeyError::io(
                    format!("排他创建临时保险库失败: {}", tmp_path.display()),
                    &err,
                ));
            }
        }
    }

    Err(KeyError::Io {
        context: format!("排他创建临时保险库失败: {}", vault_path.display()),
        message: "重试分配唯一临时文件名次数耗尽".to_owned(),
    })
}

/// 加载 `accounts/<account_id>/vault.dpapi`，解密后强制对真实数据库首页执行 `HMAC-SHA512` 复验；
/// 仅在账号错配或首页 `HMAC-SHA512` 校验失败时自动淘汰删除该缓存文件并返回 `VAULT_INVALIDATED`；
/// 目录暂不可达或目标库缺失等非密码学失效错误保留缓存以便恢复后重试。
pub fn load_and_verify_vault(
    workspace_dir: &Path,
    account_id: &str,
    db_storage_override: Option<&Path>,
    target_dbs: &[String],
) -> Result<LoadedVault, KeyError> {
    let vault_path = vault_file_path(workspace_dir, account_id)?;
    if !vault_path.is_file() {
        return Err(KeyError::VaultNotFound {
            account_id: account_id.to_owned(),
        });
    }

    let parsed = unprotect_vault_payload(&vault_path, account_id)?;

    if parsed.metadata.account_id != account_id {
        let _ = fs::remove_file(&vault_path);
        return Err(KeyError::VaultInvalidated {
            account_id: account_id.to_owned(),
            reason: "保险库元数据 account_id 与请求账号不一致".to_owned(),
        });
    }

    let key_set_json = build_keyset_json_from_vault(&parsed)?;
    let key_set = KeySet::from_json_str(&key_set_json)?;
    let metadata = parsed.metadata.clone();
    drop(parsed);

    let effective_db_storage = db_storage_override
        .map_or_else(|| PathBuf::from(metadata.db_storage_dir.trim()), PathBuf::from);

    match verify_keyset_against_db_storage(&key_set, &effective_db_storage, None, target_dbs) {
        Ok(verification) => Ok(LoadedVault {
            metadata,
            key_set,
            verification,
        }),
        Err(err @ KeyError::HmacVerifyFailed { .. }) => {
            let _ = fs::remove_file(&vault_path);
            Err(KeyError::VaultInvalidated {
                account_id: account_id.to_owned(),
                reason: err.to_string(),
            })
        }
        Err(other) => Err(other),
    }
}

/// 仅通过 `Windows DPAPI` 只读解封当前账号 `vault.dpapi` 中的脱敏元数据与可选离线 `V2` 媒体密钥。
///
/// 不暴露数据库主密钥或 `Per-DB` 密钥，也不执行 `db_storage` 首页 `HMAC-SHA512` 校验或删除 `vault.dpapi`，
/// 适用于离线已解密账号的只读聊天媒体浏览场景。
pub fn read_vault_metadata_and_v2_key(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(VaultMetadata, Option<OfflineV2MediaKey>), KeyError> {
    let (metadata, media_keys) = read_vault_metadata_and_media_keys(workspace_dir, account_id)?;
    Ok((metadata, media_keys.v2_media_key))
}

/// 仅通过 `Windows DPAPI` 只读解封当前账号 `vault.dpapi` 中的脱敏元数据与全部离线媒体密钥
/// （包含可选 `v2_media_key` 与可选 `emoticon_key`）。
pub fn read_vault_metadata_and_media_keys(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(VaultMetadata, VaultOfflineMediaKeys), KeyError> {
    let vault_path = vault_file_path(workspace_dir, account_id)?;
    if !vault_path.is_file() {
        return Err(KeyError::VaultNotFound {
            account_id: account_id.to_owned(),
        });
    }

    let parsed = unprotect_vault_payload(&vault_path, account_id)?;
    if parsed.metadata.account_id != account_id {
        return Err(KeyError::VaultInvalidated {
            account_id: account_id.to_owned(),
            reason: "保险库元数据 account_id 与请求账号不一致".to_owned(),
        });
    }

    let metadata = parsed.metadata.clone();
    let v2_media_key = parsed
        .v2_media_key
        .as_ref()
        .map(|v2| OfflineV2MediaKey::from_aes_hex_and_xor(&v2.aes_key_hex, v2.xor_key))
        .transpose()?;
    let emoticon_key = parsed
        .emoticon_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(OfflineEmoticonKey::from_aes_hex)
        .transpose()?;
    drop(parsed);

    Ok((
        metadata,
        VaultOfflineMediaKeys {
            v2_media_key,
            emoticon_key,
        },
    ))
}

fn unprotect_vault_payload(
    vault_path: &Path,
    account_id: &str,
) -> Result<VaultPayloadSerDe, KeyError> {
    let ciphertext = fs::read(vault_path).map_err(|err| {
        KeyError::io(format!("读取保险库文件失败: {}", vault_path.display()), &err)
    })?;
    let entropy = account_entropy(account_id);
    let plain_bytes = dpapi_unprotect(&ciphertext, Some(&entropy))?;
    let plain_str = core::str::from_utf8(&plain_bytes).map_err(|err| KeyError::Json {
        context: "保险库明文非有效 UTF-8".to_owned(),
        detail: err.to_string(),
    })?;

    serde_json::from_str(plain_str).map_err(|err| KeyError::Json {
        context: "解析保险库 JSON 失败".to_owned(),
        detail: err.to_string(),
    })
}

/// 删除指定账号的 `vault.dpapi` 缓存文件，返回是否存在并被删除。
pub fn remove_vault(workspace_dir: &Path, account_id: &str) -> Result<bool, KeyError> {
    let vault_path = vault_file_path(workspace_dir, account_id)?;
    if !vault_path.exists() {
        return Ok(false);
    }
    fs::remove_file(&vault_path)
        .map_err(|err| KeyError::io(format!("删除保险库文件失败: {}", vault_path.display()), &err))?;
    Ok(true)
}

fn account_entropy(account_id: &str) -> Vec<u8> {
    format!("chatfolio:vault:v1:{account_id}").into_bytes()
}

fn secret_entropy(scope: &str) -> Vec<u8> {
    format!("chatfolio:secret:v1:{scope}").into_bytes()
}

fn reject_symlink_or_dir(path: &Path, label: &str) -> Result<bool, KeyError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(KeyError::Io {
                    context: format!("{label}路径非法: {}", path.display()),
                    message: "目标不允许指向目录或符号链接".to_owned(),
                });
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(KeyError::io(format!("读取{label}状态失败: {}", path.display()), &err)),
    }
}

/// 计算任意敏感明文的 8 位小写 SHA-256 指纹（仅用于日志与状态展示）。
#[must_use]
pub fn secret_fingerprint_8(plaintext: &str) -> String {
    let digest = Sha256::digest(plaintext.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

/// 使用 `Windows DPAPI`（`CurrentUser` + 作用域熵）原子保存通用凭据并返回 8 位指纹。
pub fn save_dpapi_secret(
    secret_path: &Path,
    entropy_scope: &str,
    plaintext: &str,
) -> Result<String, KeyError> {
    let scope = entropy_scope.trim();
    if scope.is_empty() {
        return Err(KeyError::InvalidKeyFormat {
            detail: "DPAPI 凭据作用域标识不能为空".to_owned(),
        });
    }
    if plaintext.trim().is_empty() {
        return Err(KeyError::InvalidKeyFormat {
            detail: "待加密保存的凭据内容不能为空".to_owned(),
        });
    }
    let _ = reject_symlink_or_dir(secret_path, "DPAPI 凭据文件")?;
    if let Some(parent) = secret_path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            KeyError::io(format!("创建凭据目录失败: {}", parent.display()), &err)
        })?;
    }

    let entropy = secret_entropy(scope);
    let protected = dpapi_protect(plaintext.as_bytes(), Some(&entropy))?;
    let tmp_path = create_and_write_exclusive_vault_tmp(secret_path, &protected)?;
    if let Err(err) = fs::rename(&tmp_path, secret_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(KeyError::io(
            format!("原子落盘凭据文件失败: {}", secret_path.display()),
            &err,
        ));
    }

    Ok(secret_fingerprint_8(plaintext))
}

/// 读取并解封通用 `Windows DPAPI` 凭据文件；若文件不存在则返回 `Ok(None)`。
pub fn load_dpapi_secret(
    secret_path: &Path,
    entropy_scope: &str,
) -> Result<Option<Zeroizing<String>>, KeyError> {
    if !reject_symlink_or_dir(secret_path, "DPAPI 凭据文件")? {
        return Ok(None);
    }
    let ciphertext = fs::read(secret_path).map_err(|err| {
        KeyError::io(format!("读取凭据文件失败: {}", secret_path.display()), &err)
    })?;
    let entropy = secret_entropy(entropy_scope.trim());
    let plain_bytes = Zeroizing::new(dpapi_unprotect(&ciphertext, Some(&entropy))?);
    let plain_str = core::str::from_utf8(&plain_bytes).map_err(|err| KeyError::Json {
        context: "DPAPI 凭据明文非有效 UTF-8".to_owned(),
        detail: err.to_string(),
    })?;
    Ok(Some(Zeroizing::new(plain_str.to_owned())))
}

/// 安全删除通用 `Windows DPAPI` 凭据文件；若不存在则返回 `Ok(false)`。
pub fn remove_dpapi_secret(secret_path: &Path) -> Result<bool, KeyError> {
    if !reject_symlink_or_dir(secret_path, "DPAPI 凭据文件")? {
        return Ok(false);
    }
    fs::remove_file(secret_path).map_err(|err| {
        KeyError::io(format!("删除凭据文件失败: {}", secret_path.display()), &err)
    })?;
    Ok(true)
}

fn build_keyset_json_from_vault(parsed: &VaultPayloadSerDe) -> Result<Zeroizing<String>, KeyError> {
    let mut normalized_db_keys = BTreeMap::new();
    for (rel, hex) in &parsed.db_keys {
        normalized_db_keys.insert(normalize_rel_path(rel), hex.clone());
    }
    let mut normalized_db_modes = BTreeMap::new();
    for (rel, mode) in &parsed.db_key_modes {
        normalized_db_modes.insert(normalize_rel_path(rel), *mode);
    }
    let raw = RawKeySetFields {
        master_key: parsed.master_key.clone(),
        master_key_mode: parsed.master_key_mode,
        db_keys: normalized_db_keys,
        db_key_modes: normalized_db_modes,
        v2_media_key: parsed.v2_media_key.as_ref().map(|v2| VaultV2MediaSerDe {
            aes_key_hex: v2.aes_key_hex.clone(),
            xor_key: v2.xor_key,
        }),
        emoticon_key: parsed.emoticon_key.clone(),
    };
    let s = serde_json::to_string(&raw).map_err(|err| KeyError::Json {
        context: "重构 KeySet JSON 失败".to_owned(),
        detail: err.to_string(),
    })?;
    Ok(Zeroizing::new(s))
}

#[derive(Serialize, Deserialize)]
struct RawKeySetFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_key_mode: Option<KeyMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    db_keys: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    db_key_modes: BTreeMap<String, KeyMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v2_media_key: Option<VaultV2MediaSerDe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    emoticon_key: Option<String>,
}

impl Drop for RawKeySetFields {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn write_protected_vault_fixture(
        workspace: &Path,
        entropy_account_id: &str,
        payload: &VaultPayloadSerDe,
    ) -> PathBuf {
        let vault_path = must_ok(
            vault_file_path(workspace, entropy_account_id),
            "构造测试 vault 路径",
        );
        if let Some(parent) = vault_path.parent() {
            must_ok(fs::create_dir_all(parent), "创建测试 vault 目录");
        }
        let serialized = Zeroizing::new(must_ok(
            serde_json::to_string(payload),
            "序列化测试 vault payload",
        ));
        let entropy = account_entropy(entropy_account_id);
        let protected = must_ok(
            dpapi_protect(serialized.as_bytes(), Some(&entropy)),
            "DPAPI 保护测试 vault",
        );
        must_ok(fs::write(&vault_path, protected), "写入测试 vault 文件");
        vault_path
    }

    #[test]
    fn read_vault_metadata_and_v2_key_handles_offline_with_and_without_v2_key() {
        let dir = must_ok(tempdir(), "创建临时目录");
        let workspace = dir.path().join("workspace");
        let nonexistent_db_storage = dir.path().join("detached_offline").join("db_storage");
        let offline_root = dir.path().join("detached_offline").join("xwechat_files");

        // 1. 含 v2_media_key 且 db_storage 不在场的离线场景
        let meta_with_v2 = VaultMetadata::new(
            "wxid_synthetic_with_v2",
            "wxid_synthetic_with_v2",
            AccountSourceKind::OfflineDirectory,
            nonexistent_db_storage.to_string_lossy().as_ref(),
        )
        .with_xwechat_files_dir(offline_root.to_string_lossy().as_ref());

        let aes_hex = "00112233445566778899aabbccddeeff";
        let mut db_keys = BTreeMap::new();
        db_keys.insert(
            "message/message_0.db".to_owned(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
        );
        let payload_with_v2 = VaultPayloadSerDe {
            metadata: meta_with_v2.clone(),
            master_key: Some(
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            ),
            master_key_mode: Some(KeyMode::Passphrase),
            db_keys,
            db_key_modes: BTreeMap::new(),
            v2_media_key: Some(VaultV2MediaSerDe {
                aes_key_hex: aes_hex.to_owned(),
                xor_key: 0x5A,
            }),
            emoticon_key: Some("11223344556677889900aabbccddeeff".to_owned()),
        };
        let vault_with_v2_path =
            write_protected_vault_fixture(&workspace, "wxid_synthetic_with_v2", &payload_with_v2);

        let (read_meta, read_v2) = must_ok(
            read_vault_metadata_and_v2_key(&workspace, "wxid_synthetic_with_v2"),
            "离线读取含 v2_media_key 的保险库应成功",
        );
        assert_eq!(read_meta, meta_with_v2);
        let expected_v2 = must_ok(
            OfflineV2MediaKey::from_aes_hex_and_xor(aes_hex, 0x5A),
            "构造预期 OfflineV2MediaKey",
        );
        assert_eq!(read_v2.as_ref(), Some(&expected_v2));
        let (_, read_media_keys) = must_ok(
            read_vault_metadata_and_media_keys(&workspace, "wxid_synthetic_with_v2"),
            "离线读取含 emoticon_key 的保险库应成功",
        );
        let expected_emoticon = must_ok(
            OfflineEmoticonKey::from_aes_hex("11223344556677889900aabbccddeeff"),
            "构造预期 OfflineEmoticonKey",
        );
        assert_eq!(
            read_media_keys.emoticon_key.as_ref(),
            Some(&expected_emoticon)
        );
        assert!(vault_with_v2_path.is_file());

        // 2. 不含 v2_media_key 与 emoticon_key 的离线场景
        let meta_without_v2 = VaultMetadata::new(
            "wxid_synthetic_no_v2",
            "wxid_synthetic_no_v2",
            AccountSourceKind::ManualImport,
            nonexistent_db_storage.to_string_lossy().as_ref(),
        );
        let payload_without_v2 = VaultPayloadSerDe {
            metadata: meta_without_v2.clone(),
            master_key: Some(
                "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".to_owned(),
            ),
            master_key_mode: None,
            db_keys: BTreeMap::new(),
            db_key_modes: BTreeMap::new(),
            v2_media_key: None,
            emoticon_key: None,
        };
        write_protected_vault_fixture(&workspace, "wxid_synthetic_no_v2", &payload_without_v2);

        let (read_meta_none, read_v2_none) = must_ok(
            read_vault_metadata_and_v2_key(&workspace, "wxid_synthetic_no_v2"),
            "离线读取不含 v2_media_key 的保险库应成功",
        );
        assert_eq!(read_meta_none, meta_without_v2);
        assert!(read_v2_none.is_none());
    }

    #[test]
    fn read_vault_metadata_and_v2_key_rejects_invalid_id_missing_and_never_deletes() {
        let dir = must_ok(tempdir(), "创建临时目录");
        let workspace = dir.path().join("workspace");

        // 1. 非法 account_id（路径穿越、分隔符、空值、控制字符、冒号）
        for bad_id in [
            "",
            "   ",
            " acc",
            "acc ",
            ".",
            "..",
            "../escape",
            "a/b",
            r"a\b",
            "C:foo",
            "acc\0id",
        ] {
            let Err(err) = read_vault_metadata_and_v2_key(&workspace, bad_id) else {
                panic!("非法 account_id `{bad_id}` 必须被拒绝");
            };
            assert_eq!(err.code(), "INVALID_ACCOUNT_ID");
        }

        // 2. 缺文件错误码
        let Err(missing_err) = read_vault_metadata_and_v2_key(&workspace, "wxid_missing") else {
            panic!("缺失保险库必须返回 VAULT_NOT_FOUND");
        };
        assert_eq!(missing_err.code(), "VAULT_NOT_FOUND");

        // 3. 元数据 account_id 不一致时返回 VAULT_INVALIDATED 但绝不删除 vault.dpapi
        let mismatched_payload = VaultPayloadSerDe {
            metadata: VaultMetadata::new(
                "wxid_other",
                "wxid_other",
                AccountSourceKind::OfflineDirectory,
                "C:\\nonexistent\\db_storage",
            ),
            master_key: None,
            master_key_mode: None,
            db_keys: BTreeMap::new(),
            db_key_modes: BTreeMap::new(),
            v2_media_key: None,
            emoticon_key: None,
        };
        let mismatched_path =
            write_protected_vault_fixture(&workspace, "wxid_expected", &mismatched_payload);
        let Err(mismatch_err) = read_vault_metadata_and_v2_key(&workspace, "wxid_expected") else {
            panic!("account_id 不一致必须失败");
        };
        assert_eq!(mismatch_err.code(), "VAULT_INVALIDATED");
        assert!(
            mismatched_path.is_file(),
            "只读解封辅助绝不能删除 vault.dpapi"
        );
    }

    #[test]
    fn dpapi_secret_roundtrip_scope_isolation_and_removal() {
        let dir = must_ok(tempdir(), "创建临时目录");
        let secret_path = dir.path().join("workspace").join("ai-api-key.dpapi");
        let synth_token = ["sk-synth-", "demo-12345678"].concat();

        assert_eq!(secret_fingerprint_8(&synth_token).len(), 8);
        let fp = must_ok(
            save_dpapi_secret(&secret_path, "ai-analysis-api-key", &synth_token),
            "写入 DPAPI 凭据",
        );
        assert_eq!(fp, secret_fingerprint_8(&synth_token));

        let loaded = must_ok(
            load_dpapi_secret(&secret_path, "ai-analysis-api-key"),
            "读取 DPAPI 凭据",
        );
        assert_eq!(loaded.as_deref().map(String::as_str), Some(synth_token.as_str()));

        // 错误 scope 不得解密成功
        let Err(wrong_scope_err) = load_dpapi_secret(&secret_path, "wrong-scope") else {
            panic!("错误 DPAPI 作用域熵必须解封失败");
        };
        assert_eq!(wrong_scope_err.code(), "DPAPI_FAILED");

        // 删除后读取返回 None
        assert!(must_ok(remove_dpapi_secret(&secret_path), "删除 DPAPI 凭据"));
        assert!(!must_ok(remove_dpapi_secret(&secret_path), "重复删除返回 false"));
        assert!(must_ok(
            load_dpapi_secret(&secret_path, "ai-analysis-api-key"),
            "删除后读取"
        ).is_none());
    }
}
