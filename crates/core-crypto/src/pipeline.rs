//! 单库原子解密、`rayon` 多库并行调度与 `manifest.json` 双元数据增量跳过引擎。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::cipher::{DerivedDbKeys, decrypt_page_into};
use crate::error::CryptoError;
use crate::key::{KeyHex, KeySet, normalize_rel_path};
use crate::wal::merge_wal_into_decrypted_file;
use crate::{SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC, validate_first_page_len};

/// 单库解密执行统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptDbStats {
    /// 主库已解密页数。
    pub page_count: u64,
    /// 已解密合并的 `-wal` 提交帧数。
    pub wal_frames_applied: usize,
}

/// 账号级并行解密配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptAccountOptions {
    /// 源微信 `db_storage` 目录（严格只读，绝不修改或加锁）。
    pub source_db_storage: PathBuf,
    /// 目标账号隔离目录（`accounts/<account_id>`），其下写入 `db/` 与 `manifest.json`。
    pub account_dir: PathBuf,
    /// 是否强制全量重解（忽略增量跳过）。
    pub force_full: bool,
}

impl DecryptAccountOptions {
    /// 基于统一工作目录与 `account_id` 构建账号隔离目录布局 `accounts/<account_id>`。
    #[must_use]
    pub fn for_workspace(
        source_db_storage: impl Into<PathBuf>,
        workspace_dir: impl AsRef<Path>,
        account_id: &str,
    ) -> Self {
        Self {
            source_db_storage: source_db_storage.into(),
            account_dir: workspace_dir.as_ref().join("accounts").join(account_id),
            force_full: false,
        }
    }

    /// 返回解密明文库落盘根目录 `accounts/<account_id>/db`。
    #[must_use]
    pub fn target_db_dir(&self) -> PathBuf {
        self.account_dir.join("db")
    }

    /// 返回增量清单路径 `accounts/<account_id>/manifest.json`。
    #[must_use]
    pub fn manifest_path(&self) -> PathBuf {
        self.account_dir.join("manifest.json")
    }
}

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 单个数据库的增量清单记录，同时追踪源 `.db` 与同名 `-wal` 大小及修改时间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// 相对于 `db_storage` 的归一化路径（使用 `/`）。
    pub relative_path: String,
    /// 源 `.db` 文件字节数。
    pub db_byte_len: u64,
    /// 源 `.db` 最后修改时间戳（秒）。
    pub db_modified_secs: u64,
    /// 源 `.db` 最后修改时间纳秒偏移（辅助同秒内高精度增量比对）。
    #[serde(default)]
    pub db_modified_nanos: u32,
    /// 源 `-wal` 文件字节数（不存在时为 `0`）。
    pub wal_byte_len: u64,
    /// 源 `-wal` 最后修改时间戳（秒，不存在时为 `0`）。
    pub wal_modified_secs: u64,
    /// 源 `-wal` 最后修改时间纳秒偏移。
    #[serde(default)]
    pub wal_modified_nanos: u32,
    /// 最近一次解密后的主库页数。
    pub page_count: u64,
    /// 最近一次合并的 `-wal` 已提交帧数。
    pub wal_frames_applied: usize,
}

impl ManifestEntry {
    fn matches_metadata(&self, current: &SourceMetadataSnapshot) -> bool {
        self.db_byte_len == current.db_byte_len
            && self.db_modified_secs == current.db_modified_secs
            && self.db_modified_nanos == current.db_modified_nanos
            && self.wal_byte_len == current.wal_byte_len
            && self.wal_modified_secs == current.wal_modified_secs
            && self.wal_modified_nanos == current.wal_modified_nanos
    }
}

/// `accounts/<account_id>/manifest.json` 持久化结构。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecryptManifest {
    /// 清单格式版本。
    pub schema_version: u32,
    /// 最近一次全量/增量解密成功落盘的 Unix 秒级时间戳。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_unix: Option<u64>,
    /// 按归一化相对路径索引的源库元数据条目。
    pub entries: BTreeMap<String, ManifestEntry>,
}

impl DecryptManifest {
    /// 创建空清单。
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema_version: 1,
            last_synced_unix: None,
            entries: BTreeMap::new(),
        }
    }

    /// 从磁盘读取 `manifest.json`；不存在时返回空清单。
    pub fn load_or_default(path: &Path) -> Result<Self, CryptoError> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let text = fs::read_to_string(path)
            .map_err(|err| CryptoError::io(format!("读取 manifest 失败: {}", path.display()), &err))?;
        serde_json::from_str(&text).map_err(|err| CryptoError::JsonError(err.to_string()))
    }

    /// 以排他临时文件 + 原子重命名方式保存 `manifest.json`。
    pub fn save_atomic(&self, path: &Path) -> Result<(), CryptoError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| CryptoError::io(format!("创建目录失败: {}", parent.display()), &err))?;
        }
        let (tmp_path, mut tmp_file) = create_exclusive_temp_file(path, "manifest")?;
        let serialized = match serde_json::to_string_pretty(self) {
            Ok(text) => text,
            Err(err) => {
                drop(tmp_file);
                let _ = fs::remove_file(&tmp_path);
                return Err(CryptoError::JsonError(err.to_string()));
            }
        };
        if let Err(err) = tmp_file
            .write_all(serialized.as_bytes())
            .and_then(|()| tmp_file.flush())
            .and_then(|()| tmp_file.sync_all())
        {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(CryptoError::io(
                format!("写入临时 manifest 失败: {}", tmp_path.display()),
                &err,
            ));
        }
        drop(tmp_file);
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CryptoError::io(
                format!("原子替换 manifest 失败: {}", path.display()),
                &err,
            ));
        }
        Ok(())
    }
}

/// 单个数据库在一次调度中的处理状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbDecryptOutcome {
    /// 相对于 `db_storage` 的归一化路径。
    pub relative_path: String,
    /// 目标明文数据库路径。
    pub target_path: PathBuf,
    /// 是否命中双元数据增量跳过。
    pub skipped: bool,
    /// 若未跳过，则为本次解密页数。
    pub page_count: u64,
    /// 若未跳过，则为本次合并的 `-wal` 帧数。
    pub wal_frames_applied: usize,
}

/// 账号级并行增量解密汇总结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptSummary {
    /// 扫描发现的 `.db` 文件总数。
    pub total_found: usize,
    /// 本次实际解密（或含 `-wal` 重合）的数据库数量。
    pub decrypted: usize,
    /// 命中双元数据增量跳过且目标库校验有效的数量。
    pub skipped: usize,
    /// 各数据库处理详情（按相对路径有序）。
    pub entries: Vec<DbDecryptOutcome>,
}

/// 增量同步预检中单个源数据库的变更原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDbChangeReason {
    /// 清单中尚无记录的新数据库。
    NewDb,
    /// 清单有记录但目标明文库缺失或 `SQLite` 文件头无效。
    TargetMissing,
    /// 仅源 `.db` 文件大小或修改时间发生变化。
    DbModified,
    /// 仅同名 `-wal` 文件大小或修改时间发生变化。
    WalModified,
    /// 源 `.db` 与同名 `-wal` 均发生变化。
    DbAndWalModified,
}

/// 增量同步预检中单个待更新数据库条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDbDiffItem {
    /// 相对于 `db_storage` 的归一化路径（使用 `/`）。
    pub relative_path: String,
    /// 判定需要重新解密/合并的原因。
    pub reason: SyncDbChangeReason,
    /// 当前源 `.db` 字节数。
    pub source_db_bytes: u64,
    /// 当前同名 `-wal` 字节数（不存在时为 `0`）。
    pub source_wal_bytes: u64,
}

/// 纯只读账号增量同步差异预检结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncDiffPreview {
    /// 源 `db_storage` 下扫描发现的 `.db` 总数。
    pub total_source_dbs: usize,
    /// 与清单元数据完全一致且目标明文库有效的数量。
    pub unchanged_dbs: usize,
    /// 需要增量解密或重解的数据库列表（按相对路径升序）。
    pub changed_dbs: Vec<SyncDbDiffItem>,
    /// 待变更库中包含 `-wal` 变更或非空 `-wal` 待合并的数量。
    pub pending_wal_dbs: usize,
    /// `manifest.json` 是否已存在。
    pub manifest_exists: bool,
    /// `manifest.json` 中记录的最近一次成功同步 Unix 秒级时间戳。
    pub last_synced_unix: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceMetadataSnapshot {
    db_byte_len: u64,
    db_modified_secs: u64,
    db_modified_nanos: u32,
    wal_exists: bool,
    wal_byte_len: u64,
    wal_modified_secs: u64,
    wal_modified_nanos: u32,
}

struct DiscoveredDbTask {
    rel_path: String,
    source_db: PathBuf,
    target_db: PathBuf,
    snapshot: SourceMetadataSnapshot,
}

/// 推导源数据库同名 `-wal` 路径（`<db_path>-wal`）。
#[must_use]
pub fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push("-wal");
    PathBuf::from(os)
}

/// 解密单个 `SQLCipher` 4 数据库（并自动合并同名非空 `-wal` 已提交帧），
/// 经 `SQLite` 文件头与只读 `PRAGMA quick_check` 验证后原子写入 `target_db`。
pub fn decrypt_database(
    source_db: &Path,
    target_db: &Path,
    key: &KeyHex,
) -> Result<DecryptDbStats, CryptoError> {
    let rel_display = source_db
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown.db");
    let (stats, _) = decrypt_database_with_label(source_db, target_db, key, rel_display)?;
    Ok(stats)
}

fn decrypt_database_with_label(
    source_db: &Path,
    target_db: &Path,
    key: &KeyHex,
    rel_label: &str,
) -> Result<(DecryptDbStats, SourceMetadataSnapshot), CryptoError> {
    let before_snapshot = capture_source_snapshot(source_db)?;
    let src_file = File::open(source_db)
        .map_err(|err| CryptoError::io(format!("只读打开源库失败: {}", source_db.display()), &err))?;
    let src_len_u64 = src_file
        .metadata()
        .map_err(|err| CryptoError::io(format!("读取源库元数据失败: {}", source_db.display()), &err))?
        .len();
    let src_len = usize::try_from(src_len_u64).unwrap_or(usize::MAX);
    validate_first_page_len(src_len)?;
    if !src_len_u64.is_multiple_of(u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096)) {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: src_len,
        });
    }

    if let Some(parent) = target_db.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CryptoError::io(format!("创建目标目录失败: {}", parent.display()), &err))?;
    }

    let (tmp_path, tmp_file) = create_exclusive_temp_file(target_db, "db")?;
    let result = decrypt_to_temp_and_verify(
        src_file,
        source_db,
        tmp_file,
        &tmp_path,
        key,
        rel_label,
    );
    let stats = match result {
        Ok(stats) => stats,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    let after_snapshot = match capture_source_snapshot(source_db) {
        Ok(snap) => snap,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };
    if after_snapshot != before_snapshot {
        let _ = fs::remove_file(&tmp_path);
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    }

    if let Err(err) = fs::rename(&tmp_path, target_db) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CryptoError::io(
            format!("原子重命名替换目标库失败: {}", target_db.display()),
            &err,
        ));
    }

    Ok((stats, before_snapshot))
}

fn decrypt_to_temp_and_verify(
    src_file: File,
    source_db: &Path,
    tmp_file: File,
    tmp_path: &Path,
    key: &KeyHex,
    rel_label: &str,
) -> Result<DecryptDbStats, CryptoError> {
    let mut reader = BufReader::new(src_file);
    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    read_exact_page(&mut reader, &mut page_buf, source_db)?;

    let (derived, _) = DerivedDbKeys::resolve_for_first_page(key, &page_buf)?;

    let mut writer = BufWriter::new(tmp_file);
    let mut plain_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];

    decrypt_page_into(&derived, &page_buf, 1, &mut plain_buf)?;
    writer
        .write_all(&plain_buf)
        .map_err(|err| CryptoError::io("写入第 1 明文页失败", &err))?;

    let mut page_count: u64 = 1;
    loop {
        let n = read_up_to(&mut reader, &mut page_buf, source_db)?;
        if n == 0 {
            break;
        }
        if n < SQLCIPHER4_PAGE_SIZE {
            return Err(CryptoError::InvalidPageLayout { actual_bytes: n });
        }
        page_count += 1;
        let pgno = u32::try_from(page_count).map_err(|_| CryptoError::InvalidPageLayout {
            actual_bytes: usize::MAX,
        })?;
        decrypt_page_into(&derived, &page_buf, pgno, &mut plain_buf)?;
        writer
            .write_all(&plain_buf)
            .map_err(|err| CryptoError::io("写入明文页失败", &err))?;
    }

    let mut tmp_file = writer
        .into_inner()
        .map_err(|err| CryptoError::io("刷新临时明文库缓冲失败", err.error()))?;

    let wal_path = wal_path_for(source_db);
    let wal_frames_applied = if wal_path.exists() {
        merge_wal_into_decrypted_file(&wal_path, &derived, &mut tmp_file)?
    } else {
        0
    };

    tmp_file
        .sync_all()
        .map_err(|err| CryptoError::io("落盘同步临时明文库失败", &err))?;
    drop(tmp_file);

    verify_decrypted_sqlite_smoke(tmp_path, rel_label)?;
    Ok(DecryptDbStats {
        page_count,
        wal_frames_applied,
    })
}

/// 递归扫描 `db_storage` 下全部 `.db` 文件，使用 `rayon` 并行执行增量解密并原子更新 `manifest.json`。
pub fn decrypt_account(
    options: &DecryptAccountOptions,
    key_set: &KeySet,
) -> Result<DecryptSummary, CryptoError> {
    if !options.source_db_storage.is_dir() {
        return Err(CryptoError::Io {
            context: format!("源 db_storage 目录不存在: {}", options.source_db_storage.display()),
            message: "not a directory".to_owned(),
        });
    }

    let target_db_dir = options.target_db_dir();
    let manifest_path = options.manifest_path();
    fs::create_dir_all(&target_db_dir)
        .map_err(|err| CryptoError::io(format!("创建目标 db 目录失败: {}", target_db_dir.display()), &err))?;

    let mut manifest = if options.force_full {
        DecryptManifest::new()
    } else {
        DecryptManifest::load_or_default(&manifest_path)?
    };

    let tasks = scan_db_storage(&options.source_db_storage, &target_db_dir)?;
    let total_found = tasks.len();

    let mut to_decrypt = Vec::new();
    let mut outcomes = Vec::with_capacity(total_found);

    for task in tasks {
        let can_skip = !options.force_full
            && manifest
                .entries
                .get(&task.rel_path)
                .is_some_and(|entry| entry.matches_metadata(&task.snapshot))
            && is_target_sqlite_header_valid(&task.target_db);

        if can_skip {
            let existing = manifest.entries.get(&task.rel_path);
            outcomes.push(DbDecryptOutcome {
                relative_path: task.rel_path,
                target_path: task.target_db,
                skipped: true,
                page_count: existing.map_or(0, |e| e.page_count),
                wal_frames_applied: existing.map_or(0, |e| e.wal_frames_applied),
            });
        } else {
            let Some(key) = key_set.resolve_for_db(&task.rel_path) else {
                return Err(CryptoError::MissingKey {
                    rel_path: task.rel_path,
                });
            };
            to_decrypt.push((task, key));
        }
    }

    let parallel_results = execute_parallel_decrypt_tasks(to_decrypt);
    let mut decrypted_count = 0_usize;
    let mut first_err: Option<CryptoError> = None;

    for res in parallel_results {
        match res {
            Ok((entry, outcome)) => {
                manifest.entries.insert(entry.relative_path.clone(), entry);
                outcomes.push(outcome);
                decrypted_count += 1;
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    if first_err.is_none() {
        manifest.last_synced_unix = Some(current_unix_secs());
    }

    // 即使某库失败，也持久化已成功解密的库清单，避免重复劳动；同时保留原有损坏库的旧副本。
    manifest.save_atomic(&manifest_path)?;

    if let Some(err) = first_err {
        return Err(err);
    }

    outcomes.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    let skipped_count = total_found.saturating_sub(decrypted_count);

    Ok(DecryptSummary {
        total_found,
        decrypted: decrypted_count,
        skipped: skipped_count,
        entries: outcomes,
    })
}

/// 纯只读扫描源 `db_storage` 下 `.db` 与 `-wal` 元数据，对照 `manifest.json` 与目标明文库
/// 输出增量同步差异预检结果。不创建目录、不写入磁盘、不加锁且不需要任何密钥。
pub fn inspect_account_sync_diff(
    options: &DecryptAccountOptions,
) -> Result<SyncDiffPreview, CryptoError> {
    if !options.source_db_storage.is_dir() {
        return Err(CryptoError::Io {
            context: format!(
                "源 db_storage 目录不存在: {}",
                options.source_db_storage.display()
            ),
            message: "not a directory".to_owned(),
        });
    }

    let target_db_dir = options.target_db_dir();
    let manifest_path = options.manifest_path();
    let manifest_exists = manifest_path.is_file();
    let manifest = if manifest_exists {
        DecryptManifest::load_or_default(&manifest_path)?
    } else {
        DecryptManifest::new()
    };

    let tasks = scan_db_storage(&options.source_db_storage, &target_db_dir)?;
    let total_source_dbs = tasks.len();
    let mut unchanged_dbs = 0_usize;
    let mut changed_dbs = Vec::new();
    let mut pending_wal_dbs = 0_usize;

    for task in tasks {
        let target_valid = is_target_sqlite_header_valid(&task.target_db);
        let reason = match manifest.entries.get(&task.rel_path) {
            None => Some(SyncDbChangeReason::NewDb),
            Some(_) if !target_valid => Some(SyncDbChangeReason::TargetMissing),
            Some(entry) => {
                let db_changed = entry.db_byte_len != task.snapshot.db_byte_len
                    || entry.db_modified_secs != task.snapshot.db_modified_secs
                    || entry.db_modified_nanos != task.snapshot.db_modified_nanos;
                let wal_changed = entry.wal_byte_len != task.snapshot.wal_byte_len
                    || entry.wal_modified_secs != task.snapshot.wal_modified_secs
                    || entry.wal_modified_nanos != task.snapshot.wal_modified_nanos;
                match (db_changed, wal_changed) {
                    (false, false) => None,
                    (true, false) => Some(SyncDbChangeReason::DbModified),
                    (false, true) => Some(SyncDbChangeReason::WalModified),
                    (true, true) => Some(SyncDbChangeReason::DbAndWalModified),
                }
            }
        };

        if let Some(reason) = reason {
            let source_wal_bytes = task.snapshot.wal_byte_len;
            if matches!(
                reason,
                SyncDbChangeReason::WalModified | SyncDbChangeReason::DbAndWalModified
            ) || source_wal_bytes > 0
            {
                pending_wal_dbs += 1;
            }
            changed_dbs.push(SyncDbDiffItem {
                relative_path: task.rel_path,
                reason,
                source_db_bytes: task.snapshot.db_byte_len,
                source_wal_bytes,
            });
        } else {
            unchanged_dbs += 1;
        }
    }

    Ok(SyncDiffPreview {
        total_source_dbs,
        unchanged_dbs,
        changed_dbs,
        pending_wal_dbs,
        manifest_exists,
        last_synced_unix: manifest.last_synced_unix,
    })
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn execute_parallel_decrypt_tasks(
    tasks: Vec<(DiscoveredDbTask, &KeyHex)>,
) -> Vec<Result<(ManifestEntry, DbDecryptOutcome), CryptoError>> {
    tasks
        .into_par_iter()
        .map(|(task, key)| {
            let (stats, verified_snapshot) = decrypt_database_with_label(
                &task.source_db,
                &task.target_db,
                key,
                &task.rel_path,
            )?;
            let entry = ManifestEntry {
                relative_path: task.rel_path.clone(),
                db_byte_len: verified_snapshot.db_byte_len,
                db_modified_secs: verified_snapshot.db_modified_secs,
                db_modified_nanos: verified_snapshot.db_modified_nanos,
                wal_byte_len: verified_snapshot.wal_byte_len,
                wal_modified_secs: verified_snapshot.wal_modified_secs,
                wal_modified_nanos: verified_snapshot.wal_modified_nanos,
                page_count: stats.page_count,
                wal_frames_applied: stats.wal_frames_applied,
            };
            let outcome = DbDecryptOutcome {
                relative_path: task.rel_path,
                target_path: task.target_db,
                skipped: false,
                page_count: stats.page_count,
                wal_frames_applied: stats.wal_frames_applied,
            };
            Ok((entry, outcome))
        })
        .collect()
}

fn scan_db_storage(
    source_db_storage: &Path,
    target_db_dir: &Path,
) -> Result<Vec<DiscoveredDbTask>, CryptoError> {
    let mut tasks = Vec::new();
    for entry in WalkDir::new(source_db_storage).follow_links(false) {
        let entry = entry.map_err(|err| CryptoError::Io {
            context: format!("扫描目录失败: {}", source_db_storage.display()),
            message: err.to_string(),
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_db = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("db"));
        if !is_db {
            continue;
        }

        let rel = path.strip_prefix(source_db_storage).map_err(|err| CryptoError::Io {
            context: format!("计算相对路径失败: {}", path.display()),
            message: err.to_string(),
        })?;
        let rel_str = rel.to_string_lossy();
        let rel_norm = normalize_rel_path(&rel_str);
        let target_db = target_db_dir.join(rel);
        let snapshot = capture_source_snapshot(path)?;

        tasks.push(DiscoveredDbTask {
            rel_path: rel_norm,
            source_db: path.to_path_buf(),
            target_db,
            snapshot,
        });
    }
    tasks.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(tasks)
}

fn capture_source_snapshot(source_db: &Path) -> Result<SourceMetadataSnapshot, CryptoError> {
    let db_meta = fs::metadata(source_db)
        .map_err(|err| CryptoError::io(format!("读取源库元数据失败: {}", source_db.display()), &err))?;
    let (db_secs, db_nanos) = modified_timestamp(&db_meta);

    let wal_path = wal_path_for(source_db);
    let (wal_exists, wal_byte_len, wal_secs, wal_nanos) =
        if let Ok(wal_meta) = fs::metadata(&wal_path) {
            let (secs, nanos) = modified_timestamp(&wal_meta);
            (true, wal_meta.len(), secs, nanos)
        } else {
            (false, 0, 0, 0)
        };

    Ok(SourceMetadataSnapshot {
        db_byte_len: db_meta.len(),
        db_modified_secs: db_secs,
        db_modified_nanos: db_nanos,
        wal_exists,
        wal_byte_len,
        wal_modified_secs: wal_secs,
        wal_modified_nanos: wal_nanos,
    })
}

fn modified_timestamp(meta: &Metadata) -> (u64, u32) {
    let Ok(modified) = meta.modified() else {
        return (0, 0);
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return (0, 0);
    };
    (duration.as_secs(), duration.subsec_nanos())
}

fn is_target_sqlite_header_valid(target_db: &Path) -> bool {
    let Ok(mut file) = File::open(target_db) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if meta.len() < u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096) {
        return false;
    }
    let mut header = [0_u8; 16];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    &header == SQLITE_HEADER_MAGIC
}

/// 校验明文临时文件头 16 字节与只读 `PRAGMA quick_check` / `sqlite_master` 冒烟查询。
///
/// 若数据库包含依赖第三方私有分词器/扩展的虚表（如微信 `MMFtsTokenizer` 触发
/// `no such tokenizer`），则在工作目录内创建一个独占临时副本（占用约等于源明文库大小的临时磁盘空间，
/// 验证结束或出错时由 RAII 守卫立即删除），仅剥离 `sqlite_master` 中 `rootpage = 0` 的虚表定义行后
/// 对副本执行全库 `PRAGMA quick_check;`，保留孤立页、共享页与 freelist 等整库结构完整性检查，绝不触碰源目录。
pub fn verify_decrypted_sqlite_smoke(db_path: &Path, rel_label: &str) -> Result<(), CryptoError> {
    if !is_target_sqlite_header_valid(db_path) {
        return Err(CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: "文件头缺失 SQLite format 3\\0 魔数或文件长度不足单页".to_owned(),
        });
    }

    let need_vtable_fallback = {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;

        match run_pragma_quick_check(&conn, "PRAGMA quick_check;", rel_label) {
            Ok(()) => {
                let _table_count: i64 = conn
                    .query_row("SELECT count(*) FROM sqlite_master;", [], |row| row.get(0))
                    .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
                false
            }
            Err(err) if is_missing_vtable_extension_error(&err) => true,
            Err(err) => return Err(err),
        }
    };

    if need_vtable_fallback {
        verify_global_quick_check_without_vtables(db_path, rel_label)?;
    }

    Ok(())
}

fn run_pragma_quick_check(
    conn: &Connection,
    pragma_sql: &str,
    rel_label: &str,
) -> Result<(), CryptoError> {
    let mut stmt = conn
        .prepare(pragma_sql)
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;

    let mut check_results = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?
    {
        let val: String = row
            .get(0)
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        check_results.push(val);
    }

    if check_results.len() != 1 || !check_results[0].eq_ignore_ascii_case("ok") {
        return Err(CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: check_results.join("; "),
        });
    }
    Ok(())
}

fn is_missing_vtable_extension_error(err: &CryptoError) -> bool {
    let CryptoError::Sqlite(msg) = err else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("no such tokenizer:")
        || lower.contains("no such module:")
        || lower.contains("vtable constructor failed:")
}

struct ScratchDbGuard {
    path: PathBuf,
}

impl Drop for ScratchDbGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sidecar = OsString::from(self.path.as_os_str());
            sidecar.push(suffix);
            let _ = fs::remove_file(PathBuf::from(sidecar));
        }
    }
}

fn copy_db_to_scratch_with_rollback_header(
    db_path: &Path,
    scratch_path: &Path,
    mut scratch_file: File,
) -> Result<(), CryptoError> {
    let mut src_file = OpenOptions::new().read(true).open(db_path).map_err(|err| {
        CryptoError::io(format!("打开明文临时库失败: {}", db_path.display()), &err)
    })?;
    std::io::copy(&mut src_file, &mut scratch_file).map_err(|err| {
        CryptoError::io(
            format!("复制冒烟检测副本失败: {}", scratch_path.display()),
            &err,
        )
    })?;

    scratch_file
        .seek(SeekFrom::Start(18))
        .map_err(|err| CryptoError::io("定位副本页头 WAL 标志位失败", &err))?;
    let mut mode_bytes = [0_u8; 2];
    scratch_file
        .read_exact(&mut mode_bytes)
        .map_err(|err| CryptoError::io("读取副本页头 WAL 标志位失败", &err))?;
    if mode_bytes[0] == 2 || mode_bytes[1] == 2 {
        scratch_file
            .seek(SeekFrom::Start(18))
            .map_err(|err| CryptoError::io("回退定位副本页头 WAL 标志位失败", &err))?;
        scratch_file
            .write_all(&[1_u8, 1_u8])
            .map_err(|err| CryptoError::io("改写副本页头为回滚日志模式失败", &err))?;
    }
    scratch_file
        .flush()
        .map_err(|err| CryptoError::io("刷新冒烟检测副本失败", &err))?;
    Ok(())
}

fn verify_global_quick_check_without_vtables(
    db_path: &Path,
    rel_label: &str,
) -> Result<(), CryptoError> {
    let (scratch_path, scratch_file) = create_exclusive_temp_file(db_path, "smoke")?;
    let guard = ScratchDbGuard { path: scratch_path };
    copy_db_to_scratch_with_rollback_header(db_path, &guard.path, scratch_file)?;

    {
        let rw_conn = Connection::open_with_flags(
            &guard.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        let _journal_mode: String = rw_conn
            .query_row("PRAGMA journal_mode = OFF;", [], |row| row.get(0))
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        rw_conn
            .execute_batch(
                "PRAGMA writable_schema = ON;
                 DELETE FROM sqlite_master
                  WHERE type = 'table'
                    AND rootpage = 0
                    AND lower(ltrim(sql)) LIKE 'create virtual table%';
                 PRAGMA writable_schema = OFF;",
            )
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
    }

    {
        let ro_conn = Connection::open_with_flags(
            &guard.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        run_pragma_quick_check(&ro_conn, "PRAGMA quick_check;", rel_label)?;
        let _table_count: i64 = ro_conn
            .query_row("SELECT count(*) FROM sqlite_master;", [], |row| row.get(0))
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
    }

    Ok(())
}

fn create_exclusive_temp_file(target: &Path, label: &str) -> Result<(PathBuf, File), CryptoError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("chatfolio");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    for _ in 0..64_u8 {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{label}.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(CryptoError::io(
                    format!("排他创建临时文件失败: {}", candidate.display()),
                    &err,
                ));
            }
        }
    }

    Err(CryptoError::Io {
        context: format!("排他创建临时文件失败: {}", target.display()),
        message: "重试分配唯一临时文件名次数耗尽".to_owned(),
    })
}

fn read_exact_page(
    reader: &mut BufReader<File>,
    buf: &mut [u8; SQLCIPHER4_PAGE_SIZE],
    path: &Path,
) -> Result<(), CryptoError> {
    let n = read_up_to(reader, buf, path)?;
    if n < SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout { actual_bytes: n });
    }
    Ok(())
}

fn read_up_to(
    reader: &mut BufReader<File>,
    buf: &mut [u8],
    path: &Path,
) -> Result<usize, CryptoError> {
    let mut total = 0_usize;
    while total < buf.len() {
        let n = reader
            .read(&mut buf[total..])
            .map_err(|err| CryptoError::io(format!("读取源库失败: {}", path.display()), &err))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}
