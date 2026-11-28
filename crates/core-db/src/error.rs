//! `core-db` 错误定义与转换。

use std::fmt;
use std::path::PathBuf;

/// 数据库探测、只读连接与消息解析错误。
#[derive(Debug)]
pub enum DbError {
    /// 文件系统 I/O 错误。
    Io(std::io::Error),
    /// `SQLite` 打开或查询错误。
    Sqlite(rusqlite::Error),
    /// `JSON` 序列化或配置解析错误。
    Json(serde_json::Error),
    /// `Zstd` 解压失败或超过安全字节上限。
    Zstd(String),
    /// 源目录或账号目录无效。
    InvalidSource {
        /// 相关路径。
        path: PathBuf,
        /// 失败原因。
        reason: String,
    },
    /// 数据库表结构不兼容或缺少关键列。
    SchemaMismatch {
        /// 数据库文件名或角色。
        db: String,
        /// 缺失或异常说明。
        detail: String,
    },
    /// 调用参数不合法。
    InvalidArgument(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O 错误: {err}"),
            Self::Sqlite(err) => write!(f, "SQLite 错误: {err}"),
            Self::Json(err) => write!(f, "JSON 解析错误: {err}"),
            Self::Zstd(msg) => write!(f, "Zstd 解压错误: {msg}"),
            Self::InvalidSource { path, reason } => {
                write!(f, "无效数据源 {}: {reason}", path.display())
            }
            Self::SchemaMismatch { db, detail } => {
                write!(f, "数据库 {db} 结构不兼容: {detail}")
            }
            Self::InvalidArgument(msg) => write!(f, "参数错误: {msg}"),
        }
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Sqlite(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Zstd(_)
            | Self::InvalidSource { .. }
            | Self::SchemaMismatch { .. }
            | Self::InvalidArgument(_) => None,
        }
    }
}

impl From<std::io::Error> for DbError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<rusqlite::Error> for DbError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<serde_json::Error> for DbError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}
