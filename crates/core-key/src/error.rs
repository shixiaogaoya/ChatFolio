//! `core-key` 诊断错误类型定义，严禁任何错误分支回显明文密钥。

use core::fmt;

use chatfolio_core_crypto::CryptoError;

/// `core-key` 统一错误类型，附带结构化诊断码且保证不回显明文密钥。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// 只读扫描未命中可通过首页 `HMAC-SHA512` 校验的密钥。
    ScanNotFound { detail: String },
    /// 只读扫描被用户协作式请求中止。
    ScanCancelled { tested: usize },
    /// 密钥未能通过真实数据库首页 `HMAC-SHA512` 校验（仅记录脱敏指纹）。
    HmacVerifyFailed { rel_path: String, key_tag: String },
    /// 未提供或解析出任何可用数据库密钥。
    MissingKey { detail: String },
    /// 输入的十六进制密钥或密钥结构格式非法。
    InvalidKeyFormat { detail: String },
    /// 账号标识非法（禁止空值或路径穿越片段）。
    InvalidAccountId { account_id: String },
    /// 目标 `db_storage` 目录下未发现任何可校验的 `.db` 文件。
    NoDatabaseFound { db_storage_dir: String },
    /// `db_keys` 映射中指定的目标数据库在 `db_storage` 中不存在，无法执行强制验真。
    TargetDbNotFound { rel_path: String },
    /// 未发现运行中的目标微信进程。
    ProcessNotFound { process_name: String },
    /// 以最小只读权限打开目标进程失败。
    ProcessOpenFailed { pid: u32, detail: String },
    /// 目标进程中未加载预期模块（如 `Weixin.dll`）。
    ModuleNotFound { pid: u32, module_name: String },
    /// `PE` 文件结构解析或特征匹配失败。
    PeParseFailed { detail: String },
    /// `Windows DPAPI` 加密或解密失败。
    DpapiFailed {
        operation: &'static str,
        detail: String,
    },
    /// 指定账号的本地 DPAPI 保险库文件不存在。
    VaultNotFound { account_id: String },
    /// DPAPI 保险库中的密钥在复用前未能通过真实库首页校验，已自动淘汰缓存。
    VaultInvalidated { account_id: String, reason: String },
    /// 未找到指定的外部 `KeyProvider` 清单或可执行文件。
    ProviderNotFound { provider_id: String },
    /// 调用外部 `KeyProvider` 子进程前需要用户显式确认。
    ConfirmationRequired { provider_id: String },
    /// 外部 `KeyProvider` 违反安全协议（如试图通过命令行参数传参或清单非法）。
    ProviderProtocolViolation { provider_id: String, detail: String },
    /// 启动或写入外部 `KeyProvider` 子进程失败。
    ProviderSpawnFailed { provider_id: String, detail: String },
    /// 外部 `KeyProvider` 子进程执行超时并已强制终止。
    ProviderTimeout {
        provider_id: String,
        timeout_ms: u64,
    },
    /// 外部 `KeyProvider` 子进程返回非零退出码（严禁转发原始 stderr 以防泄露候选密钥）。
    ProviderNonZeroExit {
        provider_id: String,
        exit_code: Option<i32>,
    },
    /// 外部 `KeyProvider` 明确返回失败响应或非法 JSON 响应。
    ProviderRejected {
        provider_id: String,
        error_code: Option<String>,
        message: String,
    },
    /// 当前编译或运行平台不支持该功能。
    UnsupportedPlatform { feature: &'static str },
    /// 下游 `core-crypto` 返回错误。
    Crypto(CryptoError),
    /// JSON 解析或序列化错误。
    Json { context: String, detail: String },
    /// JSON 扫 Key 规则包结构非法或超出安全边界。
    InvalidRulePack { path: String, detail: String },
    /// 文件系统或进程 I/O 错误。
    Io { context: String, message: String },
}

impl KeyError {
    /// 构造带上下文的 I/O 错误。
    #[must_use]
    pub fn io(context: impl Into<String>, err: &std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }

    /// 返回稳定机器可读诊断码。
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ScanNotFound { .. } => "SCAN_NOT_FOUND",
            Self::ScanCancelled { .. } => "SCAN_CANCELLED",
            Self::HmacVerifyFailed { .. } => "HMAC_VERIFY_FAILED",
            Self::MissingKey { .. } => "MISSING_KEY",
            Self::InvalidKeyFormat { .. } => "INVALID_KEY_FORMAT",
            Self::InvalidAccountId { .. } => "INVALID_ACCOUNT_ID",
            Self::NoDatabaseFound { .. } => "NO_DATABASE_FOUND",
            Self::TargetDbNotFound { .. } => "TARGET_DB_NOT_FOUND",
            Self::ProcessNotFound { .. } => "PROCESS_NOT_FOUND",
            Self::ProcessOpenFailed { .. } => "PROCESS_OPEN_FAILED",
            Self::ModuleNotFound { .. } => "MODULE_NOT_FOUND",
            Self::PeParseFailed { .. } => "PE_PARSE_FAILED",
            Self::DpapiFailed { .. } => "DPAPI_FAILED",
            Self::VaultNotFound { .. } => "VAULT_NOT_FOUND",
            Self::VaultInvalidated { .. } => "VAULT_INVALIDATED",
            Self::ProviderNotFound { .. } => "PROVIDER_NOT_FOUND",
            Self::ConfirmationRequired { .. } => "CONFIRMATION_REQUIRED",
            Self::ProviderProtocolViolation { .. } => "PROVIDER_PROTOCOL_VIOLATION",
            Self::ProviderSpawnFailed { .. } => "PROVIDER_SPAWN_FAILED",
            Self::ProviderTimeout { .. } => "PROVIDER_TIMEOUT",
            Self::ProviderNonZeroExit { .. } => "PROVIDER_NON_ZERO_EXIT",
            Self::ProviderRejected { .. } => "PROVIDER_REJECTED",
            Self::UnsupportedPlatform { .. } => "UNSUPPORTED_PLATFORM",
            Self::Crypto(_) => "CRYPTO_ERROR",
            Self::Json { .. } => "JSON_ERROR",
            Self::InvalidRulePack { .. } => "INVALID_RULE_PACK",
            Self::Io { .. } => "IO_ERROR",
        }
    }
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScanNotFound { detail } => write!(
                f,
                "[SCAN_NOT_FOUND] 只读内存扫描未命中有效密钥（{detail}）；请确认微信已完整登录，或改用手动导入/外部 KeyProvider"
            ),
            Self::ScanCancelled { tested } => write!(
                f,
                "[SCAN_CANCELLED] 已按用户请求中止只读内存扫描（已检测 {tested} 个候选）"
            ),
            Self::HmacVerifyFailed { rel_path, key_tag } => write!(
                f,
                "[HMAC_VERIFY_FAILED] 数据库 {rel_path} 首页 HMAC-SHA512 校验未通过（密钥 {key_tag}）"
            ),
            Self::MissingKey { detail } => {
                write!(f, "[MISSING_KEY] 缺少可用的数据库密钥：{detail}")
            }
            Self::InvalidKeyFormat { detail } => {
                write!(f, "[INVALID_KEY_FORMAT] 密钥格式非法：{detail}")
            }
            Self::InvalidAccountId { account_id } => {
                write!(f, "[INVALID_ACCOUNT_ID] 账号标识非法：{account_id}")
            }
            Self::NoDatabaseFound { db_storage_dir } => write!(
                f,
                "[NO_DATABASE_FOUND] 目录 {db_storage_dir} 下未发现可校验的 .db 文件"
            ),
            Self::TargetDbNotFound { rel_path } => write!(
                f,
                "[TARGET_DB_NOT_FOUND] 找不到按库密钥映射的目标数据库 {rel_path}，无法完成首页校验"
            ),
            Self::ProcessNotFound { .. }
            | Self::ProcessOpenFailed { .. }
            | Self::ModuleNotFound { .. }
            | Self::PeParseFailed { .. }
            | Self::DpapiFailed { .. }
            | Self::VaultNotFound { .. }
            | Self::VaultInvalidated { .. } => self.fmt_platform_and_vault(f),
            Self::ProviderNotFound { .. }
            | Self::ConfirmationRequired { .. }
            | Self::ProviderProtocolViolation { .. }
            | Self::ProviderSpawnFailed { .. }
            | Self::ProviderTimeout { .. }
            | Self::ProviderNonZeroExit { .. }
            | Self::ProviderRejected { .. } => self.fmt_provider(f),
            Self::UnsupportedPlatform { feature } => {
                write!(f, "[UNSUPPORTED_PLATFORM] 当前目标平台不支持 {feature}")
            }
            Self::Crypto(err) => write!(f, "[CRYPTO_ERROR] {err}"),
            Self::Json { context, detail } => write!(f, "[JSON_ERROR] {context}：{detail}"),
            Self::InvalidRulePack { path, detail } => {
                write!(f, "[INVALID_RULE_PACK] 规则包 {path} 无效：{detail}")
            }
            Self::Io { context, message } => write!(f, "[IO_ERROR] {context}：{message}"),
        }
    }
}

impl KeyError {
    fn fmt_platform_and_vault(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProcessNotFound { process_name } => {
                write!(f, "[PROCESS_NOT_FOUND] 未检测到运行中的进程 {process_name}")
            }
            Self::ProcessOpenFailed { pid, detail } => write!(
                f,
                "[PROCESS_OPEN_FAILED] 以只读最小权限打开进程 PID {pid} 失败：{detail}"
            ),
            Self::ModuleNotFound { pid, module_name } => write!(
                f,
                "[MODULE_NOT_FOUND] 进程 PID {pid} 中未定位到模块 {module_name}"
            ),
            Self::PeParseFailed { detail } => {
                write!(f, "[PE_PARSE_FAILED] PE 模块特征解析失败：{detail}")
            }
            Self::DpapiFailed { operation, detail } => {
                write!(f, "[DPAPI_FAILED] Windows DPAPI {operation} 失败：{detail}")
            }
            Self::VaultNotFound { account_id } => write!(
                f,
                "[VAULT_NOT_FOUND] 账号 {account_id} 尚未保存本地保险库缓存"
            ),
            Self::VaultInvalidated { account_id, reason } => write!(
                f,
                "[VAULT_INVALIDATED] 账号 {account_id} 的本地保险库自检失效并已自动淘汰（{reason}），请重新获取密钥"
            ),
            _ => Ok(()),
        }
    }

    fn fmt_provider(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderNotFound { provider_id } => {
                write!(f, "[PROVIDER_NOT_FOUND] 未找到外部 KeyProvider：{provider_id}")
            }
            Self::ConfirmationRequired { provider_id } => write!(
                f,
                "[CONFIRMATION_REQUIRED] 调用外部 KeyProvider ({provider_id}) 需要用户显式确认"
            ),
            Self::ProviderProtocolViolation {
                provider_id,
                detail,
            } => write!(
                f,
                "[PROVIDER_PROTOCOL_VIOLATION] 外部 KeyProvider ({provider_id}) 违反协议：{detail}"
            ),
            Self::ProviderSpawnFailed {
                provider_id,
                detail,
            } => write!(
                f,
                "[PROVIDER_SPAWN_FAILED] 启动外部 KeyProvider ({provider_id}) 失败：{detail}"
            ),
            Self::ProviderTimeout {
                provider_id,
                timeout_ms,
            } => write!(
                f,
                "[PROVIDER_TIMEOUT] 外部 KeyProvider ({provider_id}) 执行超过 {timeout_ms}ms 并已终止"
            ),
            Self::ProviderNonZeroExit {
                provider_id,
                exit_code,
            } => write!(
                f,
                "[PROVIDER_NON_ZERO_EXIT] 外部 KeyProvider ({provider_id}) 异常退出（code={exit_code:?}）"
            ),
            Self::ProviderRejected {
                provider_id,
                error_code,
                message,
            } => write!(
                f,
                "[PROVIDER_REJECTED] 外部 KeyProvider ({provider_id}) 返回失败（code={}）：{message}",
                error_code.as_deref().unwrap_or("NONE")
            ),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for KeyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto(err) => Some(err),
            _ => None,
        }
    }
}

impl From<CryptoError> for KeyError {
    fn from(value: CryptoError) -> Self {
        Self::Crypto(value)
    }
}
