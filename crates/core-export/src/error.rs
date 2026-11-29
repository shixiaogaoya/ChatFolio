//! 离线导出领域错误定义（绝不泄露任何密钥明文）。

use core::fmt;
use std::path::PathBuf;

use memotrace_core_db::DbError;
use memotrace_core_media::MediaError;

/// 离线导出过程中可能返回的错误。
#[derive(Debug)]
pub enum ExportError {
    /// 文件系统或原子落盘 I/O 错误。
    Io { context: String, message: String },
    /// 只读数据库读取或解析错误。
    Db(DbError),
    /// 媒体解密或转码错误。
    Media(MediaError),
    /// 调用参数不合法。
    InvalidArgument(String),
    /// 输出目录与受保护的微信源目录或工作区数据库目录存在重叠或包含关系。
    PathOverlap {
        output_dir: PathBuf,
        protected_dir: PathBuf,
        reason: String,
    },
    /// 导出任务已被协作式取消。
    Cancelled,
    /// JSON 序列化错误。
    Json(String),
}

impl ExportError {
    /// 构造带上下文描述的 I/O 错误。
    #[must_use]
    pub fn io(context: impl Into<String>, err: &std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            message: err.to_string(),
        }
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, message } => write!(f, "导出 I/O 错误（{context}）：{message}"),
            Self::Db(err) => write!(f, "导出读取数据库失败：{err}"),
            Self::Media(err) => write!(f, "导出媒体处理失败：{err}"),
            Self::InvalidArgument(msg) => write!(f, "导出参数无效：{msg}"),
            Self::PathOverlap {
                output_dir,
                protected_dir,
                reason,
            } => write!(
                f,
                "导出目录 `{}` 与受保护目录 `{}` 冲突：{reason}",
                output_dir.display(),
                protected_dir.display()
            ),
            Self::Cancelled => write!(f, "导出任务已取消"),
            Self::Json(msg) => write!(f, "导出 JSON 序列化失败：{msg}"),
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Db(err) => Some(err),
            Self::Media(err) => Some(err),
            Self::Io { .. }
            | Self::InvalidArgument(_)
            | Self::PathOverlap { .. }
            | Self::Cancelled
            | Self::Json(_) => None,
        }
    }
}

impl From<DbError> for ExportError {
    fn from(value: DbError) -> Self {
        Self::Db(value)
    }
}

impl From<MediaError> for ExportError {
    fn from(value: MediaError) -> Self {
        Self::Media(value)
    }
}

impl From<serde_json::Error> for ExportError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value.to_string())
    }
}

impl From<std::io::Error> for ExportError {
    fn from(value: std::io::Error) -> Self {
        Self::io("文件系统操作", &value)
    }
}
