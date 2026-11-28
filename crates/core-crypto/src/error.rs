//! `core-crypto` 错误类型定义。

use core::fmt;

/// 加解密与数据库增量解密引擎错误类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// 文件尺寸小于单页最小要求或非页对齐。
    InvalidPageLayout { actual_bytes: usize },
    /// 首页 `HMAC-SHA512` 校验失败，说明密钥不匹配或文件已损坏。
    HmacMismatch,
    /// 指定页 `HMAC-SHA512` 校验失败。
    PageHmacMismatch { page_no: u32 },
    /// `-wal` 已提交帧 `HMAC-SHA512` 校验失败。
    WalFrameHmacMismatch { frame_no: u32, page_no: u32 },
    /// `-wal` 文件头或结构非法。
    InvalidWal(String),
    /// 输入密钥格式或长度非法。
    InvalidKeyLength { expected: usize, actual: usize },
    /// 十六进制字符串解码失败。
    HexError(String),
    /// `KeySet` 或 `manifest.json` 序列化/反序列化失败。
    JsonError(String),
    /// 未能为目标数据库解析到可用密钥。
    MissingKey { rel_path: String },
    /// 对称加解密原语执行失败。
    CipherError(String),
    /// 本地文件系统只读读取或原子落盘 I/O 失败。
    Io { context: String, message: String },
    /// `SQLite` 只读打开或执行失败。
    Sqlite(String),
    /// 明文库 `PRAGMA quick_check` 冒烟校验未通过。
    QuickCheckFailed { rel_path: String, detail: String },
    /// 解密过程中检测到源数据库或同名 `-wal` 发生变更，已中止刷新并保留既有副本。
    SourceModifiedDuringDecrypt { rel_path: String },
}

impl CryptoError {
    /// 构造带上下文的 I/O 错误。
    #[must_use]
    pub fn io(context: impl Into<String>, err: &std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPageLayout { actual_bytes } => {
                write!(f, "数据库页布局非法，实际字节数：{actual_bytes}")
            }
            Self::HmacMismatch => write!(f, "数据库首页 HMAC 校验失败，密钥不匹配"),
            Self::PageHmacMismatch { page_no } => {
                write!(f, "数据库第 {page_no} 页 HMAC-SHA512 校验失败")
            }
            Self::WalFrameHmacMismatch { frame_no, page_no } => {
                write!(
                    f,
                    "WAL 已提交第 {frame_no} 帧（页号 {page_no}）HMAC-SHA512 校验失败"
                )
            }
            Self::InvalidWal(detail) => write!(f, "WAL 文件格式非法：{detail}"),
            Self::InvalidKeyLength { expected, actual } => {
                write!(f, "密钥长度非法：期望 {expected} 字节，实际 {actual} 字节")
            }
            Self::HexError(detail) => write!(f, "十六进制密钥格式错误：{detail}"),
            Self::JsonError(detail) => write!(f, "JSON 解析或序列化失败：{detail}"),
            Self::MissingKey { rel_path } => {
                write!(f, "未找到数据库 {rel_path} 对应的解密密钥")
            }
            Self::CipherError(detail) => write!(f, "AES-256-CBC 加解密失败：{detail}"),
            Self::Io { context, message } => write!(f, "I/O 操作失败（{context}）：{message}"),
            Self::Sqlite(detail) => write!(f, "SQLite 校验失败：{detail}"),
            Self::QuickCheckFailed { rel_path, detail } => {
                write!(f, "明文库 {rel_path} quick_check 失败：{detail}")
            }
            Self::SourceModifiedDuringDecrypt { rel_path } => {
                write!(
                    f,
                    "源库或同名 -wal ({rel_path}) 在解密过程中发生变更，已中止本次刷新并保留既有明文副本"
                )
            }
        }
    }
}

impl std::error::Error for CryptoError {}
