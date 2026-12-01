//! 只读 `SQLite` 连接与 `sqlite_master` / `PRAGMA table_info` 表结构兼容探测。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::DbError;

/// 单张表探测出的精确表名与列名集合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    /// `sqlite_master` 中的原始表名。
    pub name: String,
    /// 小写列名 -> 原始列名。
    pub columns: BTreeMap<String, String>,
}

impl TableSchema {
    /// 按忽略大小写方式匹配候选列名，返回 `SQLite` 中的原始列名。
    #[must_use]
    pub fn find_column(&self, candidates: &[&str]) -> Option<&str> {
        for candidate in candidates {
            let lower = candidate.to_ascii_lowercase();
            if let Some(exact) = self.columns.get(&lower) {
                return Some(exact.as_str());
            }
        }
        None
    }
}

/// 单个账号工作目录 `accounts/<account_id>/db/` 下的数据库清单与结构探测结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDbInventory {
    pub db_dir: PathBuf,
    pub contact_db: Option<PathBuf>,
    pub session_db: Option<PathBuf>,
    pub message_shards: Vec<(String, PathBuf)>,
    pub media_shards: Vec<(String, PathBuf)>,
    pub head_image_db: Option<PathBuf>,
    pub hardlink_db: Option<PathBuf>,
    pub emoticon_db: Option<PathBuf>,
    pub missing_auxiliary: Vec<String>,
    pub msg_table_count: usize,
    pub name2id_shard_count: usize,
    pub voice_table_count: usize,
}

/// 严格以只读模式打开解密后的 `SQLite` 数据库文件。
pub fn open_readonly_sqlite(path: &Path) -> Result<Connection, DbError> {
    if !path.is_file() {
        return Err(DbError::InvalidSource {
            path: path.to_path_buf(),
            reason: "SQLite 数据库文件不存在".to_owned(),
        });
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// 将 `SQLite` 标识符安全包裹在双引号内。
#[must_use]
pub(crate) fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// 探测数据库中全部非系统表及列定义（key 为小写表名）。
pub fn inspect_table_schemas(conn: &Connection) -> Result<BTreeMap<String, TableSchema>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let table_names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut tables = BTreeMap::new();
    for table_name in table_names {
        let pragma_sql = format!("PRAGMA table_info({})", quote_ident(&table_name));
        let mut col_stmt = conn.prepare(&pragma_sql)?;
        let col_rows = col_stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut columns = BTreeMap::new();
        for col_res in col_rows {
            let col_name = col_res?;
            columns.insert(col_name.to_ascii_lowercase(), col_name);
        }
        tables.insert(
            table_name.to_ascii_lowercase(),
            TableSchema {
                name: table_name,
                columns,
            },
        );
    }

    Ok(tables)
}

/// 账号 `db/` 目录下不打开 `SQLite` 文件即可确定的分片路径清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShardPaths {
    pub contact_db: Option<PathBuf>,
    pub session_db: Option<PathBuf>,
    pub message_shards: Vec<(String, PathBuf)>,
    pub media_shards: Vec<(String, PathBuf)>,
    pub head_image_db: Option<PathBuf>,
    pub hardlink_db: Option<PathBuf>,
    pub emoticon_db: Option<PathBuf>,
}

impl ShardPaths {
    pub(crate) fn from_inventory(inventory: &AccountDbInventory) -> Self {
        Self {
            contact_db: inventory.contact_db.clone(),
            session_db: inventory.session_db.clone(),
            message_shards: inventory.message_shards.clone(),
            media_shards: inventory.media_shards.clone(),
            head_image_db: inventory.head_image_db.clone(),
            hardlink_db: inventory.hardlink_db.clone(),
            emoticon_db: inventory.emoticon_db.clone(),
        }
    }

    #[must_use]
    pub(crate) fn contains_path(&self, path: &Path) -> bool {
        self.contact_db.as_deref() == Some(path)
            || self.session_db.as_deref() == Some(path)
            || self.head_image_db.as_deref() == Some(path)
            || self.hardlink_db.as_deref() == Some(path)
            || self.emoticon_db.as_deref() == Some(path)
            || self.message_shards.iter().any(|(_, p)| p == path)
            || self.media_shards.iter().any(|(_, p)| p == path)
    }
}

/// 轻量扫描账号 `db/` 目录的分片文件清单（不打开 `SQLite` 文件）。
pub(crate) fn scan_shard_paths(db_dir: &Path) -> Result<ShardPaths, DbError> {
    if !db_dir.is_dir() {
        return Err(DbError::InvalidSource {
            path: db_dir.to_path_buf(),
            reason: "解密数据库目录不存在".to_owned(),
        });
    }

    let mut db_files: Vec<PathBuf> = WalkDir::new(db_dir)
        .max_depth(3)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
        })
        .collect();
    db_files.sort();

    let mut contact_db: Option<PathBuf> = None;
    let mut session_db: Option<PathBuf> = None;
    let mut message_shards: Vec<(String, PathBuf)> = Vec::new();
    let mut media_shards: Vec<(String, PathBuf)> = Vec::new();
    let mut head_image_db: Option<PathBuf> = None;
    let mut hardlink_db: Option<PathBuf> = None;
    let mut emoticon_db: Option<PathBuf> = None;
    let mut seen_paths = BTreeSet::new();

    for path in db_files {
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = file_name.to_ascii_lowercase();
        if !seen_paths.insert(path.clone()) {
            continue;
        }
        if lower == "contact.db" {
            contact_db = Some(path);
        } else if lower == "session.db" {
            session_db = Some(path);
        } else if is_numbered_shard_filename(&lower, "message")
            || is_numbered_shard_filename(&lower, "biz_message")
        {
            message_shards.push((file_name.to_owned(), path));
        } else if is_numbered_shard_filename(&lower, "media")
            || is_numbered_shard_filename(&lower, "biz_media")
        {
            media_shards.push((file_name.to_owned(), path));
        } else if lower == "head_image.db" {
            head_image_db = Some(path);
        } else if lower == "hardlink.db" {
            hardlink_db = Some(path);
        } else if lower == "emoticon.db" {
            emoticon_db = Some(path);
        }
    }

    message_shards.sort_by(|a, b| shard_entry_cmp(&a.0, &b.0, "message"));
    media_shards.sort_by(|a, b| shard_entry_cmp(&a.0, &b.0, "media"));

    Ok(ShardPaths {
        contact_db,
        session_db,
        message_shards,
        media_shards,
        head_image_db,
        hardlink_db,
        emoticon_db,
    })
}

/// 扫描并探测账号 `db/` 目录下的全部明文数据库及表结构兼容性。
pub fn scan_account_db_dir(db_dir: &Path) -> Result<AccountDbInventory, DbError> {
    let paths = scan_shard_paths(db_dir)?;

    let (msg_table_count, name2id_shard_count) = count_message_tables(&paths.message_shards)?;
    let voice_table_count = count_voice_tables(&paths.media_shards)?;
    let missing_auxiliary = collect_missing_auxiliary(
        paths.contact_db.is_some(),
        paths.session_db.is_some(),
        !paths.message_shards.is_empty(),
        !paths.media_shards.is_empty(),
        paths.head_image_db.is_some(),
        paths.hardlink_db.is_some(),
    );

    Ok(AccountDbInventory {
        db_dir: db_dir.to_path_buf(),
        contact_db: paths.contact_db,
        session_db: paths.session_db,
        message_shards: paths.message_shards,
        media_shards: paths.media_shards,
        head_image_db: paths.head_image_db,
        hardlink_db: paths.hardlink_db,
        emoticon_db: paths.emoticon_db,
        missing_auxiliary,
        msg_table_count,
        name2id_shard_count,
        voice_table_count,
    })
}

fn count_message_tables(shards: &[(String, PathBuf)]) -> Result<(usize, usize), DbError> {
    let mut msg_table_count = 0usize;
    let mut name2id_shard_count = 0usize;
    for (_, shard_path) in shards {
        let conn = open_readonly_sqlite(shard_path)?;
        let schemas = inspect_table_schemas(&conn)?;
        msg_table_count += schemas.keys().filter(|name| name.starts_with("msg_")).count();
        if schemas.contains_key("name2id") {
            name2id_shard_count += 1;
        }
    }
    Ok((msg_table_count, name2id_shard_count))
}

fn count_voice_tables(shards: &[(String, PathBuf)]) -> Result<usize, DbError> {
    let mut voice_table_count = 0usize;
    for (_, media_path) in shards {
        let conn = open_readonly_sqlite(media_path)?;
        let schemas = inspect_table_schemas(&conn)?;
        if schemas.contains_key("voiceinfo")
            || schemas
                .keys()
                .any(|name| name.contains("voice") || name.contains("media"))
        {
            voice_table_count += 1;
        }
    }
    Ok(voice_table_count)
}

#[allow(clippy::fn_params_excessive_bools)]
fn collect_missing_auxiliary(
    has_contact: bool,
    has_session: bool,
    has_message: bool,
    has_media: bool,
    has_head_image: bool,
    has_hardlink: bool,
) -> Vec<String> {
    let mut missing = Vec::new();
    if !has_contact {
        missing.push("contact.db".to_owned());
    }
    if !has_session {
        missing.push("session.db".to_owned());
    }
    if !has_message {
        missing.push("message_*.db".to_owned());
    }
    if !has_media {
        missing.push("media_*.db".to_owned());
    }
    if !has_head_image {
        missing.push("head_image.db".to_owned());
    }
    if !has_hardlink {
        missing.push("hardlink.db".to_owned());
    }
    missing
}

/// 仅匹配 `<prefix>.db` 或 `<prefix>_<纯十进制数字>.db`（排除 `message_fts.db`、`message_resource.db` 等辅助库）。
#[must_use]
pub(crate) fn is_numbered_shard_filename(file_name: &str, prefix: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".db") else {
        return false;
    };
    if stem == prefix {
        return true;
    }
    let Some(rest) = stem.strip_prefix(prefix) else {
        return false;
    };
    let Some(digits) = rest.strip_prefix('_') else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn shard_entry_cmp(a: &str, b: &str, primary_prefix: &str) -> std::cmp::Ordering {
    let a_primary = is_numbered_shard_filename(a, primary_prefix);
    let b_primary = is_numbered_shard_filename(b, primary_prefix);
    b_primary
        .cmp(&a_primary)
        .then_with(|| natural_shard_cmp(a, b))
}

fn natural_shard_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (extract_shard_index(a), extract_shard_index(b)) {
        (Some(na), Some(nb)) => na.cmp(&nb).then_with(|| a.cmp(b)),
        _ => a.cmp(b),
    }
}

fn extract_shard_index(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".db").unwrap_or(name);
    let (_, suffix) = stem.rsplit_once('_')?;
    suffix.parse::<u64>().ok()
}
