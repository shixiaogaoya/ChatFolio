//! 桌面宿主公共脱敏结构化错误契约（`AppError`）与底层模块错误映射。
//!
//! 所有返回给前端的错误码、消息与建议均经过脱敏约束，严禁输出任何密钥明文或真实个人隐私信息。

use chatfolio_core_crypto::CryptoError;
use chatfolio_core_db::DbError;
use chatfolio_core_export::ExportError;
use chatfolio_core_key::KeyError;
use chatfolio_core_media::MediaError;
use serde::Serialize;

/// 桌面宿主统一结构化脱敏错误 DTO（与引导向导及聊天浏览前端契约完全兼容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub hint: String,
}

/// 向下兼容既有引导向导错误类型别名。
pub type SetupErrorDto = AppError;

impl AppError {
    /// 构造自定义诊断码的脱敏错误。
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }

    /// 无激活账号错误（`ACCOUNT_NOT_ACTIVE`）。
    #[must_use]
    pub fn account_not_active() -> Self {
        Self::new(
            "ACCOUNT_NOT_ACTIVE",
            "当前尚未选择激活账号，无法打开只读聊天浏览会话。",
            "请先前往「引导与账号」探测或导入账号密钥，并完成首次并行只读解密或激活已有账号。",
        )
    }

    /// 当前激活账号尚无可用明文库（`DECRYPTED_DB_MISSING`）。
    #[must_use]
    pub fn decrypted_db_missing() -> Self {
        Self::new(
            "DECRYPTED_DB_MISSING",
            "当前激活账号的工作目录中尚无已解密的本地明文数据库。",
            "请前往「引导与账号」执行一次只读并行解密（原微信目录全程只读），完成后再返回聊天浏览。",
        )
    }

    /// 目标账号正在执行解密或切换（`ACCOUNT_BUSY`）。
    #[must_use]
    pub fn account_busy() -> Self {
        Self::new(
            "ACCOUNT_BUSY",
            "当前账号正在执行解密或数据库更新，暂不可并发访问。",
            "为避免 Windows 只读 SQLite 文件句柄冲突，请等待当前解密任务完成后重试。",
        )
    }

    /// 会话不存在或不属于当前账号（`SESSION_NOT_FOUND`）。
    #[must_use]
    pub fn session_not_found() -> Self {
        Self::new(
            "SESSION_NOT_FOUND",
            "未在当前激活账号的本地数据库中找到指定聊天会话。",
            "请刷新会话列表或确认当前激活账号是否正确。",
        )
    }

    /// 目标账号正在执行全文索引构建或原子重建（`FTS_INDEX_BUSY`）。
    #[must_use]
    pub fn fts_index_busy() -> Self {
        Self::new(
            "FTS_INDEX_BUSY",
            "当前账号正在构建或重建全文检索索引，暂不可重入启动新任务。",
            "请等待当前索引任务完成，或先点击「中止」后再重新触发同步。",
        )
    }

    /// 当前账号尚未建立独立全文检索索引库 `fts.db`（`FTS_NOT_READY`）。
    #[must_use]
    pub fn fts_not_ready() -> Self {
        Self::new(
            "FTS_NOT_READY",
            "当前账号尚未建立独立全文检索索引库（fts.db）。",
            "请先在「全文检索」页面点击「建立全文索引」，完成后再发起检索。",
        )
    }

    /// 本地媒体缓存或离线文件缺失（`MEDIA_NOT_FOUND`）。
    #[must_use]
    pub fn media_not_found(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("MEDIA_NOT_FOUND", message, hint)
    }

    /// 本地媒体解密或转码异常（`MEDIA_ERROR`）。
    #[must_use]
    pub fn media_error(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("MEDIA_ERROR", message, hint)
    }

    /// 请求参数校验失败（`INVALID_ARGUMENT`）。
    #[must_use]
    pub fn invalid_argument(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("INVALID_ARGUMENT", message, hint)
    }

    /// 配置文件读写或格式错误（`CONFIG_ERROR`）。
    #[must_use]
    pub fn config_error(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("CONFIG_ERROR", message, hint)
    }

    /// 后台阻塞任务异常终止（`INTERNAL_TASK_ERROR`）。
    #[must_use]
    pub fn internal_task_error(detail: impl Into<String>) -> Self {
        Self::new(
            "INTERNAL_TASK_ERROR",
            format!("后台任务执行异常终止: {}", detail.into()),
            "请重试操作；若持续出现该错误，请重启 ChatFolio 桌面端。",
        )
    }

    /// 当前已有离线导出任务正在运行（`EXPORT_IN_PROGRESS`）。
    #[must_use]
    pub fn export_in_progress() -> Self {
        Self::new(
            "EXPORT_IN_PROGRESS",
            "当前已有离线导出任务正在执行，暂不可并发启动新任务。",
            "请等待当前导出完成，或先点击「中止导出」后再重新发起。",
        )
    }

    /// 导出输出目录与工作区关键目录或微信源目录重叠（`EXPORT_CONFLICT`）。
    #[must_use]
    pub fn export_conflict(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("EXPORT_CONFLICT", message, hint)
    }

    /// 导出任务已被协作式取消（`EXPORT_CANCELLED`）。
    #[must_use]
    pub fn export_cancelled() -> Self {
        Self::new(
            "EXPORT_CANCELLED",
            "离线导出任务已按用户请求协作式中止。",
            "如需完整归档，请清理部分产物或重新执行导出。",
        )
    }

    /// 已有更新检查或下载安装任务正在运行（`UPDATER_BUSY`）。
    #[must_use]
    pub fn updater_busy() -> Self {
        Self::new(
            "UPDATER_BUSY",
            "当前已有更新检查或下载安装任务正在进行，暂不可并发启动新任务。",
            "请等待当前更新流程完成，或先点击「取消下载」后再重试。",
        )
    }

    /// 尚未配置正式发布 minisign 公钥或 HTTPS 更新端点（`UPDATER_NOT_CONFIGURED`）。
    #[must_use]
    pub fn updater_not_configured(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("UPDATER_NOT_CONFIGURED", message, hint)
    }

    /// 便携模式下禁止自动覆写本地程序（`UPDATER_PORTABLE_UNSUPPORTED`）。
    #[must_use]
    pub fn updater_portable_unsupported() -> Self {
        Self::new(
            "UPDATER_PORTABLE_UNSUPPORTED",
            "当前处于便携模式（检测到 .chatfolio-portable 标记），禁止自动下载并覆写本机程序。",
            "请前往发布页面手动下载新版压缩包或安装包并自行覆盖升级。",
        )
    }

    /// 代理地址格式不合法或协议不受支持（`UPDATER_INVALID_PROXY`）。
    #[must_use]
    pub fn updater_invalid_proxy(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("UPDATER_INVALID_PROXY", message, hint)
    }

    /// 更新包 minisign 数字签名校验失败（`UPDATER_SIGNATURE_INVALID`）。
    #[must_use]
    pub fn updater_signature_invalid(message: impl Into<String>) -> Self {
        Self::new(
            "UPDATER_SIGNATURE_INVALID",
            message,
            "已拒绝安装未通过 minisign 公钥验签或签名版本不匹配的更新包；请勿绕过签名校验，并核对网络环境或发布渠道。",
        )
    }

    /// 检查更新网络或清单解析失败（`UPDATER_CHECK_FAILED`）。
    #[must_use]
    pub fn updater_check_failed(message: impl Into<String>) -> Self {
        Self::new(
            "UPDATER_CHECK_FAILED",
            message,
            "请检查网络连接、代理设置或稍后重试；ChatFolio 仅通过 HTTPS 与官方签名清单检查更新。",
        )
    }

    /// 下载或启动安装更新失败（`UPDATER_DOWNLOAD_FAILED`）。
    #[must_use]
    pub fn updater_download_failed(message: impl Into<String>) -> Self {
        Self::new(
            "UPDATER_DOWNLOAD_FAILED",
            message,
            "请检查网络稳定性、代理设置与目标磁盘空间后重试，或前往发布页面手动下载安装。",
        )
    }

    /// 尚未检测到待安装版本或版本已变更（`UPDATER_NO_PENDING_UPDATE`）。
    #[must_use]
    pub fn updater_no_pending_update(message: impl Into<String>) -> Self {
        Self::new(
            "UPDATER_NO_PENDING_UPDATE",
            message,
            "请先点击「立即检查更新」获取最新签名更新清单后再发起下载安装。",
        )
    }
}

impl From<KeyError> for AppError {
    fn from(err: KeyError) -> Self {
        let code = err.code().to_owned();
        let message = err.to_string();
        let hint = key_error_hint(&err).to_owned();
        Self {
            code,
            message,
            hint,
        }
    }
}

impl From<CryptoError> for AppError {
    fn from(err: CryptoError) -> Self {
        let hint = crypto_error_hint(&err).to_owned();
        Self {
            code: "CRYPTO_ERROR".to_owned(),
            message: err.to_string(),
            hint,
        }
    }
}

impl From<DbError> for AppError {
    fn from(err: DbError) -> Self {
        let (code, hint) = match &err {
            DbError::InvalidSource { .. } => (
                "INVALID_SOURCE",
                "请确认指定的微信数据目录存在且包含有效账号子目录或 db_storage。",
            ),
            DbError::InvalidArgument(_) => (
                "INVALID_ARGUMENT",
                "请检查账号标识、会话标识或目录路径参数是否完整且合法。",
            ),
            DbError::SchemaMismatch { .. } => (
                "SCHEMA_MISMATCH",
                "数据库表结构与当前微信 4.x 解析基线不匹配，请确认源文件完整性。",
            ),
            DbError::Io(_) => (
                "IO_ERROR",
                "文件或目录读取失败，请检查目标路径权限与磁盘状态。",
            ),
            DbError::Json(_) => (
                "JSON_ERROR",
                "配置文件或清单元数据 JSON 格式无效，请检查相关文件。",
            ),
            DbError::Sqlite(_) | DbError::Zstd(_) => (
                "DB_ERROR",
                "数据库读取或解压缩失败，请确认目标库未损坏且已正确解密。",
            ),
        };
        Self {
            code: code.to_owned(),
            message: err.to_string(),
            hint: hint.to_owned(),
        }
    }
}

impl From<MediaError> for AppError {
    fn from(err: MediaError) -> Self {
        let (code, hint) = match &err {
            MediaError::InvalidCacheKey(_) => (
                "INVALID_ARGUMENT",
                "媒体缓存键仅允许 <64位小写hex>.<jpg|png|gif|webp|bmp|wav> 格式，禁止路径穿越或非法扩展名。",
            ),
            MediaError::InvalidCacheAccountId(_) => (
                "INVALID_ARGUMENT",
                "账号标识包含非法路径字符，请切换至合法账号后重试。",
            ),
            MediaError::CachedMediaNotFound(_) => (
                "MEDIA_NOT_FOUND",
                "当前账号媒体缓存中未找到目标文件，请重新触发按需解码。",
            ),
            MediaError::MissingV2Key(_) | MediaError::UnverifiedV2Key => (
                "MEDIA_ERROR",
                "未能获取并通过样本校验的 V2 图片密钥；请确认本机 kvcomm 目录可用，或在引导向导中导入离线 V2 媒体密钥。",
            ),
            MediaError::SampleVerificationFailed(_) | MediaError::AesDecryptFailed(_) => (
                "MEDIA_ERROR",
                "动态 V2 图片密钥样本魔数头校验未通过，已拒绝输出损坏图像；请核对 kvcomm 或离线 V2 密钥是否匹配当前账号。",
            ),
            MediaError::KvcommParseFailed(_) => (
                "MEDIA_ERROR",
                "无法从本地 kvcomm 统计目录解析 V2 派生参数；若为离线备份目录，请在引导向导中补录离线 V2 媒体密钥。",
            ),
            MediaError::InvalidV1XorHeader | MediaError::InvalidV2Container(_) => (
                "MEDIA_ERROR",
                "本地加密图片文件头格式异常或文件已损坏，无法按 V1/V2 容器解码。",
            ),
            MediaError::InvalidWxamHeader(_) => (
                "MEDIA_ERROR",
                "WxAM 容器头或内部 HEVC 码流异常，无法直接解帧。",
            ),
            MediaError::InvalidSilkHeader
            | MediaError::InvalidSilkStream(_)
            | MediaError::SilkDecodeFailed { .. }
            | MediaError::SilkEncodeFailed { .. } => (
                "MEDIA_ERROR",
                "语音数据不符合 SILK v3 格式或已损坏，无法在进程内转为 24kHz WAV。",
            ),
            MediaError::OutputTooLarge(_) | MediaError::OutputConflictsWithSource { .. } => (
                "MEDIA_ERROR",
                "媒体解码产物违反尺寸或只读源目录保护边界，已安全中止。",
            ),
            MediaError::Io { .. } => (
                "MEDIA_ERROR",
                "本地媒体文件读取或缓存写入失败，请检查工作区目录权限与磁盘剩余空间。",
            ),
        };
        Self {
            code: code.to_owned(),
            message: err.to_string(),
            hint: hint.to_owned(),
        }
    }
}

impl From<ExportError> for AppError {
    fn from(err: ExportError) -> Self {
        match err {
            ExportError::Db(db_err) => db_err.into(),
            ExportError::Media(media_err) => media_err.into(),
            ExportError::InvalidArgument(msg) => Self::invalid_argument(
                msg,
                "请检查待导出账号、会话筛选、时间区间与输出目录参数。",
            ),
            ExportError::PathOverlap { .. } => Self::export_conflict(
                err.to_string(),
                "红线拦截：导出输出目录严禁与微信源目录或工作区关键目录重叠，请选择完全独立的目录。",
            ),
            ExportError::Cancelled => Self::export_cancelled(),
            ExportError::Io { .. } => Self::new(
                "IO_ERROR",
                err.to_string(),
                "离线导出写入文件或目录失败，请检查目标磁盘空间与写入权限。",
            ),
            ExportError::Json(_) => Self::new(
                "JSON_ERROR",
                err.to_string(),
                "离线导出序列化 JSON 数据失败，请重试。",
            ),
        }
    }
}

const fn key_error_hint(err: &KeyError) -> &'static str {
    match err {
        KeyError::ScanNotFound { .. } => {
            "请确认微信 PC 4.x 已启动并完整登录目标账号；如仍未命中，可切换至手动导入或外部 KeyProvider。"
        }
        KeyError::ScanCancelled { .. } => {
            "已按你的操作中止本次只读内存扫描；可核对当前微信登录账号或切换通道 B/C 后重试。"
        }
        KeyError::HmacVerifyFailed { .. } => {
            "密钥未通过真实数据库首页 HMAC-SHA512 验真；请核对密钥是否对应当前账号，并尝试切换 auto / raw_enc_key / passphrase 模式。"
        }
        KeyError::MissingKey { .. } => {
            "请至少提供 64 位十六进制主密钥或包含 master_key / db_keys 的 KeySet JSON。"
        }
        KeyError::InvalidKeyFormat { .. } => {
            "主密钥须为 64 位十六进制字符串；离线 V2 媒体 AES 密钥须为 32 位十六进制字符串，XOR 字节为 1 字节十六进制值。"
        }
        KeyError::InvalidAccountId { .. } => {
            "account_id 不能为空，且禁止包含 `/`、`\\`、`:`、`.`、`..` 或控制字符。"
        }
        KeyError::NoDatabaseFound { .. } => {
            "请确认所选账号的 db_storage 目录存在且包含 `.db` 数据库文件。"
        }
        KeyError::TargetDbNotFound { .. } => {
            "KeySet 中指定的按库相对路径在 db_storage 下不存在，请核对路径格式或改用有效数据库映射。"
        }
        KeyError::ProcessNotFound { .. } => {
            "未检测到运行中的 Weixin.exe；请先登录微信 PC 客户端，或直接使用离线目录搭配手动导入密钥。"
        }
        KeyError::ProcessOpenFailed { .. } => {
            "仅申请最小只读权限（0x0410）无法打开微信进程；请确认微信未以管理员权限运行，或改用手动导入/外部 KeyProvider。"
        }
        KeyError::ModuleNotFound { .. } => {
            "目标进程尚未加载 Weixin.dll 模块，请等待微信完全启动并登录后重试。"
        }
        KeyError::PeParseFailed { .. } => {
            "PE 特征解析失败；当前微信版本模块结构可能已变化，建议改用手动导入或兼容的外部 KeyProvider。"
        }
        KeyError::DpapiFailed { .. } => {
            "Windows DPAPI 加解密失败；请确保在创建保险库的同一 Windows 用户会话下运行，或重新导入密钥重建保险库。"
        }
        KeyError::VaultNotFound { .. } => {
            "当前账号尚未保存 DPAPI 保险库；请先通过只读扫 Key、手动导入或外部 KeyProvider 验真并入库。"
        }
        KeyError::VaultInvalidated { .. } => {
            "本地保险库密钥复验失败并已自动清理；可能微信已更换密钥或 db_storage 路径变更，请重新获取并验真密钥。"
        }
        KeyError::ProviderNotFound { .. } => {
            "未找到指定的外部 KeyProvider 或其可执行文件；请刷新扩展列表并核对 providers/<id>/provider.json。"
        }
        KeyError::ConfirmationRequired { .. } => {
            "出于安全隔离要求，必须先显式勾选确认框知晓将拉起本地外部程序并通过 stdin/stdout 交互后才能执行。"
        }
        KeyError::ProviderProtocolViolation { .. } => {
            "外部 KeyProvider 的 provider.json 配置或调用路径不符合安全协议（禁止相对越界路径或命令行传参）。"
        }
        KeyError::ProviderSpawnFailed { .. } => {
            "无法启动或写入外部 KeyProvider 子进程，请检查扩展可执行文件是否存在、权限是否正常。"
        }
        KeyError::ProviderTimeout { .. } => {
            "外部 KeyProvider 执行超时并已被终止；请检查程序是否阻塞等待交互，或在 provider.json 调大 timeout_sec。"
        }
        KeyError::ProviderNonZeroExit { .. } => {
            "外部 KeyProvider 进程异常退出（已省略原始 stderr 以防止敏感字节泄漏），请在本地独立调试该扩展。"
        }
        KeyError::ProviderRejected { .. } => {
            "外部 KeyProvider 返回失败或输出非单行合法 JSON；请确认扩展符合 stdin/stdout JSON 协议。"
        }
        KeyError::UnsupportedPlatform { .. } => {
            "当前运行平台不支持此 Windows 专属能力，请在 Windows 10/11 环境下运行。"
        }
        KeyError::Crypto(inner) => crypto_error_hint(inner),
        KeyError::InvalidRulePack { .. } => {
            "外置扫 Key JSON 规则包格式或安全校验未通过，请确认符合 schema_version=1 且非符号链接/越界偏移。"
        }
        KeyError::Json { .. } => "JSON 数据格式非法，请检查密钥 JSON 或配置文件内容。",
        KeyError::Io { .. } => "本地文件读写失败，请检查目录访问权限、文件占用状态及磁盘空间。",
    }
}

const fn crypto_error_hint(err: &CryptoError) -> &'static str {
    match err {
        CryptoError::HmacMismatch
        | CryptoError::PageHmacMismatch { .. }
        | CryptoError::WalFrameHmacMismatch { .. } => {
            "数据库分页或 WAL 帧 HMAC-SHA512 校验未通过，请重新检查密钥是否有效或源库是否完整。"
        }
        CryptoError::SourceModifiedDuringDecrypt { .. } => {
            "解密期间检测到微信正在写入源库或 -wal 文件，已中止更新以防损坏；请稍后重试或暂时退出微信后重试。"
        }
        CryptoError::MissingKey { .. } => {
            "存在未匹配到解密密钥的数据库分片，请导入完整 KeySet（含按库 db_keys）后重试。"
        }
        CryptoError::QuickCheckFailed { .. } => {
            "解密后的明文 SQLite 未通过完整性 quick_check，旧可用副本已保留；请核对源库是否损坏。"
        }
        CryptoError::InvalidPageLayout { .. } | CryptoError::InvalidWal(_) => {
            "源库或 -wal 文件布局异常，可能文件尚未写完或已损坏。"
        }
        CryptoError::InvalidKeyLength { .. } | CryptoError::HexError(_) => {
            "密钥长度或十六进制格式非法，请重新核对输入内容。"
        }
        CryptoError::JsonError(_) => "增量清单或 KeySet JSON 解析失败，可尝试开启强制全量重解。",
        CryptoError::CipherError(_) => "AES-256-CBC 解密失败，请确认密钥与数据库页内容有效。",
        CryptoError::Io { .. } => "本地磁盘读写失败，请检查目标工作区权限与磁盘剩余空间。",
        CryptoError::Sqlite(_) => "明文数据库校验打开失败，请确认工作区目录可读写且未被其他程序锁定。",
    }
}
