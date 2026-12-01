//! 已解密明文 `SQLite` 目录直导校验、原子流式复制与工作区元数据读写。

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::error::DbError;
use crate::fts::validate_account_id;
use crate::schema::{inspect_table_schemas, open_readonly_sqlite};

/// 账号目录内记录明文直导来源的元数据文件名。
pub const PLAINTEXT_IMPORT_FILENAME: &str = "plaintext_import.json";

/// `plaintext_import.json` 模式版本号。
pub const PLAINTEXT_IMPORT_SCHEMA_VERSION: u32 = 1;

/// 未加密 `SQLite 3` 文件头魔数。
pub const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// 已解密明文 `SQLite` 目录直导落盘元数据（`accounts/<account_id>/plaintext_import.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaintextImportMetadata {
    pub schema_version: u32,
    pub account_id: String,
    pub wxid: String,
    pub imported_at_unix: u64,
    pub imported_db_count: usize,
    pub source_label: String,
    #[serde(default)]
    pub source_account_dir: Option<String>,
}

/// 明文数据库目录直导调用参数。
#[derive(Debug, Clone)]
pub struct PlaintextImportOptions<'a> {
    pub workspace_dir: &'a Path,
    pub account_id: &'a str,
    pub wxid: &'a str,
    pub source_db_dir: &'a Path,
    pub source_account_dir: Option<&'a Path>,
    pub force_overwrite: bool,
}

/// 明文数据库目录直导执行结果汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlaintextImportReport {
    pub account_id: String,
    pub wxid: String,
    pub target_db_dir: PathBuf,
    pub metadata_path: PathBuf,
    pub imported_db_count: usize,
    pub imported_files: Vec<String>,
    pub imported_at_unix: u64,
}

/// 返回指定账号 `plaintext_import.json` 路径（不验证文件是否存在）。
#[must_use]
pub fn plaintext_import_metadata_path(workspace_dir: &Path, account_id: &str) -> PathBuf {
    workspace_dir
        .join("accounts")
        .join(account_id)
        .join(PLAINTEXT_IMPORT_FILENAME)
}

/// 若账号存在合法 `plaintext_import.json` 则读取解析，不存在返回 `Ok(None)`。
pub fn read_plaintext_import_metadata(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<Option<PlaintextImportMetadata>, DbError> {
    validate_account_id(account_id)?;
    let path = plaintext_import_metadata_path(workspace_dir, account_id);
    if !path.exists() {
        return Ok(None);
    }
    let sym_meta = fs::symlink_metadata(&path)?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
        return Err(DbError::InvalidSource {
            path,
            reason: "plaintext_import.json 不是普通文件或为符号链接".to_owned(),
        });
    }
    let raw = fs::read_to_string(&path)?;
    let parsed: PlaintextImportMetadata = serde_json::from_str(&raw)?;
    if parsed.schema_version != PLAINTEXT_IMPORT_SCHEMA_VERSION {
        return Err(DbError::InvalidSource {
            path,
            reason: format!(
                "不支持的 plaintext_import.json 版本: {}",
                parsed.schema_version
            ),
        });
    }
    Ok(Some(parsed))
}

/// 将外部已解密微信 `SQLite` 目录以只读校验 + `64 KiB` 流式原子复制到 `accounts/<account_id>/db/`。
pub fn import_plaintext_db_dir(
    opts: &PlaintextImportOptions<'_>,
) -> Result<PlaintextImportReport, DbError> {
    validate_account_id(opts.account_id)?;
    let wxid = opts.wxid.trim();
    if wxid.is_empty() {
        return Err(DbError::InvalidArgument(
            "wxid 不能为空".to_owned(),
        ));
    }

    ensure_dir_not_symlink(opts.source_db_dir, "源明文数据库目录")?;
    ensure_no_overlap(opts.workspace_dir, opts.source_db_dir)?;

    if let Some(src_account) = opts.source_account_dir {
        ensure_dir_not_symlink(src_account, "关联媒体源账号目录")?;
        ensure_no_overlap(opts.workspace_dir, src_account)?;
    }

    let db_entries = collect_and_verify_plaintext_dbs(opts.source_db_dir)?;
    let target_db_dir = opts
        .workspace_dir
        .join("accounts")
        .join(opts.account_id)
        .join("db");

    if !opts.force_overwrite && dir_has_any_db_file(&target_db_dir) {
        return Err(DbError::InvalidArgument(
            "[PLAINTEXT_DB_EXISTS] 目标账号 db/ 目录已存在数据库文件；如需覆盖请开启覆盖选项或传入 --force"
                .to_owned(),
        ));
    }

    fs::create_dir_all(&target_db_dir)?;

    let mut imported_files = Vec::with_capacity(db_entries.len());
    for (rel_str, src_file) in &db_entries {
        let dest_file = target_db_dir.join(rel_str);
        stream_copy_atomic_64k(src_file, &dest_file)?;
        imported_files.push(rel_str.clone());
    }

    let imported_at_unix = current_unix_secs();
    let metadata = PlaintextImportMetadata {
        schema_version: PLAINTEXT_IMPORT_SCHEMA_VERSION,
        account_id: opts.account_id.to_owned(),
        wxid: wxid.to_owned(),
        imported_at_unix,
        imported_db_count: imported_files.len(),
        source_label: "plaintext_sqlite_dir".to_owned(),
        source_account_dir: opts
            .source_account_dir
            .map(|p| p.to_string_lossy().into_owned()),
    };
    let metadata_path = plaintext_import_metadata_path(opts.workspace_dir, opts.account_id);
    write_json_atomic(&metadata_path, &metadata)?;

    Ok(PlaintextImportReport {
        account_id: opts.account_id.to_owned(),
        wxid: wxid.to_owned(),
        target_db_dir,
        metadata_path,
        imported_db_count: imported_files.len(),
        imported_files,
        imported_at_unix,
    })
}

fn ensure_dir_not_symlink(dir: &Path, label: &str) -> Result<(), DbError> {
    let meta = fs::symlink_metadata(dir).map_err(|err| DbError::InvalidSource {
        path: dir.to_path_buf(),
        reason: format!("{label}不可访问: {err}"),
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(DbError::InvalidSource {
            path: dir.to_path_buf(),
            reason: format!("{label}必须是普通目录且禁止为符号链接"),
        });
    }
    Ok(())
}

fn ensure_no_overlap(workspace_dir: &Path, external_dir: &Path) -> Result<(), DbError> {
    let ws_norm = normalize_compare_path(workspace_dir);
    let ext_norm = normalize_compare_path(external_dir);
    if ws_norm == ext_norm || ext_norm.starts_with(&ws_norm) || ws_norm.starts_with(&ext_norm) {
        return Err(DbError::InvalidArgument(
            "[WORKSPACE_OVERLAP] 导入源目录不能与工作目录相同或互为包含目录".to_owned(),
        ));
    }
    Ok(())
}

fn normalize_compare_path(path: &Path) -> PathBuf {
    let mut probe = Some(path);
    let mut missing_rev = Vec::new();
    let base = loop {
        match probe {
            Some(cur) if cur.exists() => {
                break cur.canonicalize().unwrap_or_else(|_| cur.to_path_buf());
            }
            Some(cur) => {
                if let Some(name) = cur.file_name() {
                    missing_rev.push(name.to_os_string());
                } else {
                    break cur.to_path_buf();
                }
                probe = cur.parent();
            }
            None => break path.to_path_buf(),
        }
    };
    let mut combined = base;
    for part in missing_rev.into_iter().rev() {
        combined.push(part);
    }
    let raw = combined.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    PathBuf::from(stripped.to_ascii_lowercase())
}

fn collect_and_verify_plaintext_dbs(source_db_dir: &Path) -> Result<Vec<(String, PathBuf)>, DbError> {
    let mut entries = Vec::new();
    for item in WalkDir::new(source_db_dir)
        .max_depth(3)
        .follow_links(false)
    {
        let entry = item.map_err(|err| DbError::InvalidSource {
            path: source_db_dir.to_path_buf(),
            reason: format!("扫描源目录失败: {err}"),
        })?;
        let path = entry.path();
        if path == source_db_dir {
            continue;
        }
        let sym_meta = fs::symlink_metadata(path)?;
        if sym_meta.file_type().is_symlink() {
            return Err(DbError::InvalidSource {
                path: path.to_path_buf(),
                reason: "安全拦截：禁止导入符号链接目录或文件".to_owned(),
            });
        }
        if !sym_meta.is_file() {
            continue;
        }
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
        {
            continue;
        }

        let rel_path = path.strip_prefix(source_db_dir).map_err(|err| DbError::InvalidSource {
            path: path.to_path_buf(),
            reason: format!("提取相对路径失败: {err}"),
        })?;
        let rel_str = validate_rel_db_path(rel_path)?;
        verify_single_plaintext_db(path, &rel_str)?;
        entries.push((rel_str, path.to_path_buf()));
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.is_empty() {
        return Err(DbError::InvalidSource {
            path: source_db_dir.to_path_buf(),
            reason: "[INVALID_PLAINTEXT_DB] 源目录内未发现任何 .db 明文数据库文件".to_owned(),
        });
    }

    let mut has_core_table = false;
    for (rel_str, file_path) in &entries {
        let lower_name = Path::new(rel_str)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_core_file = lower_name == "contact.db"
            || lower_name == "session.db"
            || lower_name.starts_with("message")
            || lower_name.starts_with("biz_message");
        if is_core_file {
            let conn = open_readonly_sqlite(file_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            if !schemas.is_empty() {
                has_core_table = true;
                break;
            }
        }
    }

    if !has_core_table {
        return Err(DbError::InvalidSource {
            path: source_db_dir.to_path_buf(),
            reason: "[INVALID_PLAINTEXT_DB] 至少需要 1 个包含有效微信核心表的数据库（contact.db / session.db / message*.db / biz_message*.db）".to_owned(),
        });
    }

    Ok(entries)
}

fn validate_rel_db_path(rel_path: &Path) -> Result<String, DbError> {
    let mut parts = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => {
                let text = seg.to_string_lossy();
                if text.is_empty() {
                    return Err(DbError::InvalidArgument("路径包含空段".to_owned()));
                }
                parts.push(text.into_owned());
            }
            _ => {
                return Err(DbError::InvalidSource {
                    path: rel_path.to_path_buf(),
                    reason: "安全拦截：禁止导入含非法相对跳转或根路径的文件".to_owned(),
                });
            }
        }
    }
    if parts.is_empty() {
        return Err(DbError::InvalidArgument("数据库相对路径为空".to_owned()));
    }
    Ok(parts.join("/"))
}

fn verify_single_plaintext_db(path: &Path, rel_str: &str) -> Result<(), DbError> {
    let mut file = File::open(path)?;
    let mut header = [0_u8; 16];
    let n = file.read(&mut header)?;
    if n < 16 || &header != SQLITE_HEADER_MAGIC {
        return Err(DbError::InvalidSource {
            path: path.to_path_buf(),
            reason: format!(
                "[ENCRYPTED_DB_NOT_PLAINTEXT] {rel_str} 不具备明文 SQLite 3 文件头（疑似未解密 SQLCipher 4 库），请先在步骤 2 完成密钥获取与解密"
            ),
        });
    }

    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    match fs::symlink_metadata(&wal_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || meta.is_dir() || meta.len() > 0 {
                return Err(DbError::InvalidSource {
                    path: wal_path,
                    reason: format!(
                        "[UNCHECKPOINTED_WAL] {rel_str} 存在未合并的 WAL 日志（{} 字节），直接导入可能丢失近期消息，请先在原工具执行 WAL checkpoint（如 PRAGMA wal_checkpoint(TRUNCATE)）后重试",
                        meta.len()
                    ),
                });
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }

    let conn = open_readonly_sqlite(path).map_err(|err| DbError::InvalidSource {
        path: path.to_path_buf(),
        reason: format!("[ENCRYPTED_DB_NOT_PLAINTEXT] 只读打开 {rel_str} 失败: {err}"),
    })?;
    inspect_table_schemas(&conn).map_err(|err| DbError::InvalidSource {
        path: path.to_path_buf(),
        reason: format!("[ENCRYPTED_DB_NOT_PLAINTEXT] 解析 {rel_str} 表结构失败: {err}"),
    })?;
    Ok(())
}

fn dir_has_any_db_file(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    WalkDir::new(dir)
        .max_depth(3)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .any(|entry| {
            entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
        })
}

static IMPORT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn create_unique_import_temp_file(dest: &Path) -> Result<(PathBuf, File), DbError> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| DbError::InvalidArgument("目标落盘路径缺少有效父目录".to_owned()))?;
    fs::create_dir_all(parent)?;
    let leaf = dest
        .file_name()
        .and_then(|s| s.to_str())
        .map_or("import", |s| s.trim_start_matches('.'));
    let pid = std::process::id();
    for _ in 0..32_u8 {
        let seq = IMPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{leaf}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    Err(DbError::InvalidArgument(
        "创建唯一临时导入文件失败：临时文件名重试耗尽".to_owned(),
    ))
}

fn stream_copy_atomic_64k(src: &Path, dest: &Path) -> Result<(), DbError> {
    let (tmp_path, mut writer) = create_unique_import_temp_file(dest)?;
    let copy_result = (|| -> Result<(), DbError> {
        let mut reader = File::open(src)?;
        let mut buf = vec![0_u8; STREAM_CHUNK_BYTES];
        loop {
            let read_len = reader.read(&mut buf)?;
            if read_len == 0 {
                break;
            }
            writer.write_all(&buf[..read_len])?;
        }
        writer.sync_all()?;
        Ok(())
    })();

    drop(writer);
    if let Err(err) = copy_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn write_json_atomic<T: Serialize>(dest: &Path, value: &T) -> Result<(), DbError> {
    let json = serde_json::to_string_pretty(value)?;
    let (tmp_path, mut writer) = create_unique_import_temp_file(dest)?;
    let write_res = (|| -> Result<(), DbError> {
        writer.write_all(json.as_bytes())?;
        writer.sync_all()?;
        Ok(())
    })();
    drop(writer);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_secs())
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use tempfile::tempdir;

    use super::*;

    fn write_min_contact_db(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| panic!("mkdir failed: {e}"));
        }
        let conn = Connection::open(path).unwrap_or_else(|e| panic!("open db failed: {e}"));
        conn.execute_batch("CREATE TABLE contact(username TEXT PRIMARY KEY, nick_name TEXT);")
            .unwrap_or_else(|e| panic!("create table failed: {e}"));
    }

    #[test]
    fn import_plaintext_db_dir_copies_and_rejects_bad_inputs() {
        let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
        let ws = dir.path().join("workspace");
        let src_ok = dir.path().join("plain_src");
        write_min_contact_db(&src_ok.join("contact/contact.db"));

        let report = import_plaintext_db_dir(&PlaintextImportOptions {
            workspace_dir: &ws,
            account_id: "plain_acc_01",
            wxid: "wxid_plain_01",
            source_db_dir: &src_ok,
            source_account_dir: None,
            force_overwrite: false,
        })
        .unwrap_or_else(|e| panic!("import_plaintext_db_dir failed: {e}"));
        assert_eq!(report.imported_db_count, 1);
        assert!(ws.join("accounts/plain_acc_01/db/contact/contact.db").is_file());

        let meta = read_plaintext_import_metadata(&ws, "plain_acc_01")
            .unwrap_or_else(|e| panic!("read meta failed: {e}"))
            .unwrap_or_else(|| panic!("expected plaintext_import.json"));
        assert_eq!(meta.wxid, "wxid_plain_01");

        // 不带 force_overwrite 时重复导入必须拒绝
        let dup_err = import_plaintext_db_dir(&PlaintextImportOptions {
            workspace_dir: &ws,
            account_id: "plain_acc_01",
            wxid: "wxid_plain_01",
            source_db_dir: &src_ok,
            source_account_dir: None,
            force_overwrite: false,
        })
        .err()
        .unwrap_or_else(|| panic!("duplicate without force must fail"));
        assert!(dup_err.to_string().contains("PLAINTEXT_DB_EXISTS"));

        // 工作区重叠必须拦截
        let overlap_dir = ws.join("accounts/plain_acc_01/db");
        let overlap_err = import_plaintext_db_dir(&PlaintextImportOptions {
            workspace_dir: &ws,
            account_id: "plain_acc_02",
            wxid: "wxid_plain_02",
            source_db_dir: &overlap_dir,
            source_account_dir: None,
            force_overwrite: false,
        })
        .err()
        .unwrap_or_else(|| panic!("overlap dir must fail"));
        assert!(overlap_err.to_string().contains("WORKSPACE_OVERLAP"));

        // 加密/伪字节必须按 ENCRYPTED_DB_NOT_PLAINTEXT 拦截
        let enc_src = dir.path().join("enc_src");
        fs::create_dir_all(&enc_src).unwrap_or_else(|e| panic!("mkdir enc failed: {e}"));
        fs::write(enc_src.join("contact.db"), [0xaa_u8; 4096])
            .unwrap_or_else(|e| panic!("write enc db failed: {e}"));
        let enc_err = import_plaintext_db_dir(&PlaintextImportOptions {
            workspace_dir: &ws,
            account_id: "plain_acc_03",
            wxid: "wxid_plain_03",
            source_db_dir: &enc_src,
            source_account_dir: None,
            force_overwrite: false,
        })
        .err()
        .unwrap_or_else(|| panic!("encrypted db dir must fail"));
        assert!(enc_err.to_string().contains("ENCRYPTED_DB_NOT_PLAINTEXT"));

        // 存在非空未合并 -wal 文件必须拒绝直接导入
        let wal_src = dir.path().join("wal_src");
        write_min_contact_db(&wal_src.join("contact.db"));
        fs::write(wal_src.join("contact.db-wal"), [1_u8; 32])
            .unwrap_or_else(|e| panic!("write wal failed: {e}"));
        let wal_err = import_plaintext_db_dir(&PlaintextImportOptions {
            workspace_dir: &ws,
            account_id: "plain_acc_04",
            wxid: "wxid_plain_04",
            source_db_dir: &wal_src,
            source_account_dir: None,
            force_overwrite: false,
        })
        .err()
        .unwrap_or_else(|| panic!("non-empty -wal must fail"));
        assert!(wal_err.to_string().contains("UNCHECKPOINTED_WAL"));
    }
}
