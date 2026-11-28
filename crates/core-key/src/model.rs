//! `core-key` 统一密钥获取契约、只读权限常量与请求/响应模型。

use std::path::Path;

use memotrace_core_crypto::{KeyHex, KeySet};
use serde::{Deserialize, Serialize};

use crate::error::KeyError;

/// 只读内存扫描允许申请的 Windows 进程访问掩码：
/// `PROCESS_QUERY_INFORMATION (0x0400) | PROCESS_VM_READ (0x0010)`。
pub const MIN_PROCESS_READ_ACCESS: u32 = 0x0400 | 0x0010;

/// 外部 `KeyProvider` `stdin`/`stdout` JSON 协议默认版本号。
pub const KEY_REQUEST_SCHEMA_VERSION: u32 = 1;

/// 外部 `KeyProvider` 默认执行超时秒数。
pub const DEFAULT_PROVIDER_TIMEOUT_SEC: u64 = 15;

const fn default_schema_version() -> u32 {
    KEY_REQUEST_SCHEMA_VERSION
}

const fn default_timeout_sec() -> u64 {
    DEFAULT_PROVIDER_TIMEOUT_SEC
}

/// 外部 `providers/` 扩展清单结构（对应 `providers/*/provider.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderManifest {
    /// 协议版本号（当前为 `1`）。
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// 扩展唯一标识符（仅允许安全字符）。
    pub id: String,
    /// 扩展展示名称。
    pub name: String,
    /// 相对于 `provider.json` 所在目录的可执行文件路径。
    pub executable: String,
    /// 是否需要管理员权限运行。
    #[serde(default)]
    pub requires_admin: bool,
    /// 执行超时秒数（至少 1 秒）。
    #[serde(default = "default_timeout_sec")]
    pub timeout_sec: u64,
}

/// 传给密钥获取通道及外部 `KeyProvider` 标准输入的请求上下文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRequest {
    /// 协议版本号（默认 `1`）。
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// 工作区内的账号隔离标识（如 `wxid_xxx` 或离线导入别名）。
    #[serde(default)]
    pub account_id: String,
    /// 微信账号 `wxid`（离线目录未知时可为空）。
    #[serde(default)]
    pub wxid: String,
    /// 账号根目录或旧版兼容目录字段（如 `xwechat_files/<wxid>`）。
    #[serde(default)]
    pub account_dir: String,
    /// 目标账号 `db_storage` 目录路径（强制验真闸门与外部扩展均以此为主）。
    #[serde(default)]
    pub db_storage_dir: String,
    /// 可选优先样本数据库相对路径（如 `contact/contact.db` 或 `contact.db`）。
    #[serde(default)]
    pub sample_db: String,
    /// 需要解析或核验的目标数据库相对路径列表。
    #[serde(default)]
    pub target_dbs: Vec<String>,
    /// 可选客户端版本提示（如 `4.1.11`）。
    #[serde(default)]
    pub wechat_version: String,
}

impl KeyRequest {
    /// 为指定账号与 `db_storage` 目录构造标准 `KeyRequest`。
    #[must_use]
    pub fn new(
        account_id: impl Into<String>,
        wxid: impl Into<String>,
        db_storage_dir: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: KEY_REQUEST_SCHEMA_VERSION,
            account_id: account_id.into(),
            wxid: wxid.into(),
            account_dir: String::new(),
            db_storage_dir: db_storage_dir.into(),
            sample_db: String::new(),
            target_dbs: Vec::new(),
            wechat_version: String::new(),
        }
    }

    /// 设置优先作为锚点校验的样本数据库相对路径。
    #[must_use]
    pub fn with_sample_db(mut self, sample_db: impl Into<String>) -> Self {
        self.sample_db = sample_db.into();
        self
    }

    /// 设置账号根目录或离线 `xwechat_files` 目录路径。
    #[must_use]
    pub fn with_account_dir(mut self, account_dir: impl Into<String>) -> Self {
        self.account_dir = account_dir.into();
        self
    }

    /// 设置目标数据库相对路径列表。
    #[must_use]
    pub fn with_target_dbs(mut self, target_dbs: Vec<String>) -> Self {
        self.target_dbs = target_dbs;
        self
    }

    /// 设置客户端版本号提示。
    #[must_use]
    pub fn with_wechat_version(mut self, wechat_version: impl Into<String>) -> Self {
        self.wechat_version = wechat_version.into();
        self
    }

    /// 解析实际用于首页校验的 `db_storage` 目录（优先 `db_storage_dir`，其次回退 `account_dir`）。
    #[must_use]
    pub fn effective_db_storage_dir(&self) -> &Path {
        let trimmed = self.db_storage_dir.trim();
        if !trimmed.is_empty() {
            return Path::new(trimmed);
        }
        Path::new(self.account_dir.trim())
    }

    /// 返回可选优先样本库相对路径（非空时）。
    #[must_use]
    pub fn preferred_sample_db(&self) -> Option<&str> {
        let trimmed = self.sample_db.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
}

/// 外部 `KeyProvider` 标准输出响应模型（严格脱敏）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyResponse {
    /// 外部提供器是否报告成功。
    pub ok: bool,
    /// 兼容旧版单主密钥字段。
    pub key: Option<KeyHex>,
    /// 统一 `KeySet` 响应（含 `master_key` / `db_keys` / `v2_media_key`）。
    pub key_set: Option<KeySet>,
    /// 失败时的诊断码。
    pub error_code: Option<String>,
    /// 脱敏状态说明。
    pub message: String,
}

impl KeyResponse {
    /// 将响应合并提取为统一 `KeySet`（优先 `key_set`，缺省 `master_key` 时补入 `key`）。
    #[must_use]
    pub fn into_key_set(self) -> Option<KeySet> {
        match (self.key_set, self.key) {
            (Some(mut set), Some(single)) => {
                if set.master_key.is_none() {
                    set.master_key = Some(single);
                }
                Some(set)
            }
            (Some(set), None) => Some(set),
            (None, Some(single)) => Some(KeySet::with_master_key(single)),
            (None, None) => None,
        }
    }
}

/// 统一密钥提供器抽象（只读扫描 / 手动导入 / 外部 CLI 协议）。
pub trait KeyProvider {
    /// 返回提供器标识。
    fn provider_id(&self) -> &str;

    /// 获取并完成真实数据库首页逐库 `HMAC-SHA512` 校验后的统一 `KeySet`。
    fn acquire_verified_keyset(&self, request: &KeyRequest) -> Result<KeySet, KeyError>;

    /// 兼容单主密钥调用入口：获取并校验单一密钥。
    fn acquire_verified_key(&self, request: &KeyRequest) -> Result<KeyHex, KeyError> {
        let key_set = self.acquire_verified_keyset(request)?;
        if let Some(master) = key_set.master_key {
            return Ok(master);
        }
        if let Some(sample_db) = request.preferred_sample_db()
            && let Some(matched) = key_set.resolve_for_db(sample_db)
        {
            return Ok(matched.clone());
        }
        key_set
            .db_keys
            .values()
            .next()
            .cloned()
            .ok_or_else(|| KeyError::MissingKey {
                detail: "KeySet 中不包含可用的主密钥或按库密钥".to_owned(),
            })
    }
}
