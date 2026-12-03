//! 单库原子解密、`rayon` 多库并行调度与 `manifest.json` 双元数据增量跳过引擎。

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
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

use crate::cipher::{DerivedDbKeyCache, DerivedDbKeys, decrypt_page_into};
use crate::error::CryptoError;
use crate::key::{KeyHex, KeySet, ResolvedKeyMode, normalize_rel_path};
use crate::patch::{
    apply_wal_fast_patch, cfpatch_path_for, read_sqlite_file_state, recover_pending_wal_patches,
};
use crate::wal::{
    WAL_HEADER_SIZE, WalDeltaPlan, WalDeltaResult, WalMergeStats,
    merge_wal_into_decrypted_file_with_state, parse_wal_delta_frames, read_wal_header_salts,
};
use crate::{
    SALT_SIZE, SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC, validate_first_page_len,
};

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
    /// 最近一次同步时 `-wal` 文件头的 `salt1`（大端 `u32`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wal_salt1: Option<u32>,
    /// 最近一次同步时 `-wal` 文件头的 `salt2`（大端 `u32`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wal_salt2: Option<u32>,
    /// 最近一次同步累计计入的 `-wal` 已提交帧数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wal_committed_frames: Option<u32>,
    /// 最近一次同步末尾已提交帧的 WAL 累加校验和 `(csum1, csum2)`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wal_last_csum: Option<(u32, u32)>,
    /// 最近一次落盘的目标明文 `.db` 文件总字节数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_byte_len: Option<u64>,
    /// 最近一次落盘的目标明文 `.db` 文件头偏移 `24..28` 的 `SQLite` `change_counter`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_change_counter: Option<u32>,
}

impl ManifestEntry {
    fn matches_metadata(&self, current: &SourceMetadataSnapshot) -> bool {
        self.matches_db_metadata(current)
            && self.wal_byte_len == current.wal_byte_len
            && self.wal_modified_secs == current.wal_modified_secs
            && self.wal_modified_nanos == current.wal_modified_nanos
    }

    const fn matches_db_metadata(&self, current: &SourceMetadataSnapshot) -> bool {
        self.db_byte_len == current.db_byte_len
            && self.db_modified_secs == current.db_modified_secs
            && self.db_modified_nanos == current.db_modified_nanos
    }

    const fn matches_target_state(&self, state: (u64, u32)) -> bool {
        matches!(
            (self.target_byte_len, self.target_change_counter),
            (Some(len), Some(cc)) if len == state.0 && cc == state.1
        )
    }

    const fn wal_baseline(&self) -> Option<(u32, u32, u32, (u32, u32))> {
        match (
            self.wal_salt1,
            self.wal_salt2,
            self.wal_committed_frames,
            self.wal_last_csum,
        ) {
            (Some(s1), Some(s2), Some(frames), Some(csum)) => Some((s1, s2, frames, csum)),
            _ => None,
        }
    }

    fn has_complete_baseline(
        &self,
        current: &SourceMetadataSnapshot,
        target_state: (u64, u32),
    ) -> bool {
        if !self.matches_target_state(target_state) {
            return false;
        }
        let wal_hdr_bytes = u64::try_from(WAL_HEADER_SIZE).unwrap_or(32);
        !(current.wal_byte_len >= wal_hdr_bytes && self.wal_baseline().is_none())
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
    /// 本次实际解密（或含 `-wal` 快路径/重合）的数据库数量。
    pub decrypted: usize,
    /// 命中双元数据增量跳过且目标库校验有效的数量。
    pub skipped: usize,
    /// 本次命中 WAL-only 增量快路径原地修补的数据库数量（已计入 `decrypted`）。
    pub wal_fast_patched: usize,
    /// 各数据库处理详情（按相对路径有序）。
    pub entries: Vec<DbDecryptOutcome>,
}

/// 两阶段增量同步准备阶段配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPrepareOptions {
    /// 可选仅处理的相对路径集合（内部自动归一化；为 `None` 时处理全部源库，指定子集时未选中的清单条目原样保留）。
    pub filter_rel_paths: Option<BTreeSet<String>>,
    /// 是否允许部分库缺少密钥：为 `true` 时将缺密钥分片记入 `missing_key_dbs` 并跳过，不阻塞已知分片更新。
    pub allow_missing_keys: bool,
}

#[derive(Debug)]
struct TempDbFileGuard(Option<PathBuf>);

impl TempDbFileGuard {
    const fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }

    fn commit_rename(&mut self, target_db: &Path) -> Result<(), CryptoError> {
        let Some(tmp_path) = self.0.take() else {
            return Err(CryptoError::Io {
                context: format!("原子替换目标库失败: {}", target_db.display()),
                message: "临时文件路径已被消费".to_owned(),
            });
        };
        if let Some(parent) = target_db.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(CryptoError::io(
                format!("创建目标目录失败: {}", parent.display()),
                &err,
            ));
        }
        if let Err(err) = fs::rename(&tmp_path, target_db) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CryptoError::io(
                format!("原子重命名替换目标库失败: {}", target_db.display()),
                &err,
            ));
        }
        Ok(())
    }
}

impl Drop for TempDbFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

enum PreparedDbAction {
    Skipped {
        outcome: DbDecryptOutcome,
    },
    WalFastPatch {
        rel_path: String,
        source_db: PathBuf,
        target_db: PathBuf,
        before_snapshot: SourceMetadataSnapshot,
        expected_prev_entry: ManifestEntry,
        expected_target_state: (u64, u32),
        wal_salt1: u32,
        wal_salt2: u32,
        total_committed_frames: u32,
        last_csum: (u32, u32),
        final_db_size_pages: u32,
        new_committed_frame_count: usize,
        decrypted_pages: Vec<(u32, [u8; SQLCIPHER4_PAGE_SIZE])>,
    },
    FullTempSwap {
        rel_path: String,
        source_db: PathBuf,
        target_db: PathBuf,
        tmp_guard: TempDbFileGuard,
        before_snapshot: SourceMetadataSnapshot,
        expected_prev_entry: Option<ManifestEntry>,
        page_count: u64,
        wal_state: WalMergeStats,
    },
}

/// 锁外准备阶段产出的账号增量同步上下文。
///
/// 内部持有已校验的 `.tmp` 临时产物或预解密 WAL 增量页；若未调用 `commit_prepared_account_sync`
/// 即离开作用域，`Drop` 将自动清理全部未提交 `.tmp` 文件。
pub struct PreparedAccountSync {
    target_db_dir: PathBuf,
    manifest_path: PathBuf,
    force_full: bool,
    preserve_unselected_manifest: bool,
    total_found: usize,
    /// `allow_missing_keys = true` 时因缺少密钥而被跳过的相对路径列表（按升序排列）。
    pub missing_key_dbs: Vec<String>,
    actions: Vec<PreparedDbAction>,
}

impl PreparedAccountSync {
    /// 返回扫描/过滤范围内的目标数据库总数。
    #[must_use]
    pub const fn total_found(&self) -> usize {
        self.total_found
    }

    /// 返回准备期内判定需要执行 WAL 快路径或整库替换的数据库数量。
    #[must_use]
    pub fn has_pending_changes(&self) -> bool {
        self.actions
            .iter()
            .any(|action| !matches!(action, PreparedDbAction::Skipped { .. }))
    }

    /// 返回已准备就绪的 WAL 快路径修补任务数。
    #[must_use]
    pub fn wal_fast_patch_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|action| matches!(action, PreparedDbAction::WalFastPatch { .. }))
            .count()
    }

    /// 返回已准备就绪的整库临时文件原子替换任务数。
    #[must_use]
    pub fn full_swap_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|action| matches!(action, PreparedDbAction::FullTempSwap { .. }))
            .count()
    }

    /// 返回命中增量跳过的数据库数量。
    #[must_use]
    pub fn skipped_count(&self) -> usize {
        self.actions
            .iter()
            .filter(|action| matches!(action, PreparedDbAction::Skipped { .. }))
            .count()
    }

    /// 返回因缺失密钥被跳过的数据库相对路径切片。
    #[must_use]
    pub fn missing_key_dbs(&self) -> &[String] {
        &self.missing_key_dbs
    }
}

impl Drop for PreparedAccountSync {
    fn drop(&mut self) {
        self.actions.clear();
    }
}

impl fmt::Debug for PreparedAccountSync {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedAccountSync")
            .field("total_found", &self.total_found)
            .field("wal_fast_patches", &self.wal_fast_patch_count())
            .field("full_swaps", &self.full_swap_count())
            .field("skipped", &self.skipped_count())
            .field("missing_key_dbs", &self.missing_key_dbs.len())
            .finish_non_exhaustive()
    }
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
    let before_wal_salts = read_wal_header_salts(&wal_path_for(source_db))?;
    let (src_file, first_page) = open_and_validate_source_db(source_db)?;
    let (derived, _) = DerivedDbKeys::resolve_for_first_page(key, &first_page)?;

    if let Some(parent) = target_db.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CryptoError::io(format!("创建目标目录失败: {}", parent.display()), &err))?;
    }

    let (tmp_path, tmp_file) = create_exclusive_temp_file(target_db, "db")?;
    let mut tmp_guard = TempDbFileGuard::new(tmp_path.clone());
    let (page_count, wal_state) = decrypt_remaining_to_temp_and_verify(
        src_file,
        source_db,
        tmp_file,
        &tmp_path,
        &derived,
        &first_page,
        rel_label,
    )?;

    if before_wal_salts != wal_state.wal_salts() {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    }
    verify_source_concurrency_compatible(
        source_db,
        &before_snapshot,
        wal_state.wal_salts(),
        rel_label,
    )?;

    tmp_guard.commit_rename(target_db)?;
    Ok((
        DecryptDbStats {
            page_count,
            wal_frames_applied: wal_state.frames_applied,
        },
        before_snapshot,
    ))
}

fn open_and_validate_source_db(
    source_db: &Path,
) -> Result<(File, [u8; SQLCIPHER4_PAGE_SIZE]), CryptoError> {
    let mut src_file = File::open(source_db)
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
    let mut first_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
    src_file
        .read_exact(&mut first_page)
        .map_err(|err| CryptoError::io(format!("读取源库首页失败: {}", source_db.display()), &err))?;
    Ok((src_file, first_page))
}

fn decrypt_remaining_to_temp_and_verify(
    src_file: File,
    source_db: &Path,
    tmp_file: File,
    tmp_path: &Path,
    derived: &DerivedDbKeys,
    first_page: &[u8; SQLCIPHER4_PAGE_SIZE],
    rel_label: &str,
) -> Result<(u64, WalMergeStats), CryptoError> {
    let mut writer = BufWriter::new(tmp_file);
    let mut plain_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];

    decrypt_page_into(derived, first_page, 1, &mut plain_buf)?;
    writer
        .write_all(&plain_buf)
        .map_err(|err| CryptoError::io("写入第 1 明文页失败", &err))?;

    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut reader = BufReader::new(src_file);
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
        decrypt_page_into(derived, &page_buf, pgno, &mut plain_buf)?;
        writer
            .write_all(&plain_buf)
            .map_err(|err| CryptoError::io("写入明文页失败", &err))?;
    }

    let mut tmp_file = writer
        .into_inner()
        .map_err(|err| CryptoError::io("刷新临时明文库缓冲失败", err.error()))?;

    let wal_path = wal_path_for(source_db);
    let wal_state = if wal_path.exists() {
        merge_wal_into_decrypted_file_with_state(&wal_path, derived, &mut tmp_file)?
    } else {
        WalMergeStats::default()
    };

    tmp_file
        .sync_all()
        .map_err(|err| CryptoError::io("落盘同步临时明文库失败", &err))?;
    drop(tmp_file);

    verify_decrypted_sqlite_smoke(tmp_path, rel_label)?;
    Ok((page_count, wal_state))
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

    recover_pending_wal_patches(&options.target_db_dir())?;
    let prepared = prepare_account_sync(options, key_set, &SyncPrepareOptions::default(), None)?;
    commit_prepared_account_sync(prepared)
}

struct PendingPrepareTask<'a> {
    task: DiscoveredDbTask,
    key: &'a KeyHex,
    first_page: [u8; SQLCIPHER4_PAGE_SIZE],
    salt: [u8; SALT_SIZE],
    pre_resolved: Option<(DerivedDbKeys, ResolvedKeyMode)>,
    expected_prev_entry: Option<ManifestEntry>,
    kind: PendingTaskKind,
}

struct WalFastPatchPrep {
    prev_entry: ManifestEntry,
    target_state: (u64, u32),
    before_snapshot: SourceMetadataSnapshot,
    plan: WalDeltaPlan,
}

enum PendingTaskKind {
    WalFastPatch(Box<WalFastPatchPrep>),
    FullTempSwap,
}

struct PreparedParallelOutput {
    action: PreparedDbAction,
    newly_derived: Option<(String, [u8; SALT_SIZE], ResolvedKeyMode, DerivedDbKeys)>,
}

/// 阶段 1（无写锁只读准备）：扫描源库、比对 `manifest.json` 与目标库基线，
/// 在写锁外并行完成 `WalFastPatch` 增量页预解密或 `FullTempSwap` `.tmp` 整库解密与校验。
///
/// 对既有 `accounts/<account_id>/db/*.db` 全程只读不修改；若返回的 [`PreparedAccountSync`]
/// 未传入 `commit_prepared_account_sync` 而被丢弃，其关联的未提交 `.tmp` 文件将在 `Drop` 时自动删除。
pub fn prepare_account_sync(
    options: &DecryptAccountOptions,
    key_set: &KeySet,
    prepare_opts: &SyncPrepareOptions,
    key_cache: Option<&mut DerivedDbKeyCache>,
) -> Result<PreparedAccountSync, CryptoError> {
    if !options.source_db_storage.is_dir() {
        return Err(CryptoError::Io {
            context: format!("源 db_storage 目录不存在: {}", options.source_db_storage.display()),
            message: "not a directory".to_owned(),
        });
    }

    let target_db_dir = options.target_db_dir();
    let manifest_path = options.manifest_path();
    let disk_manifest = DecryptManifest::load_or_default(&manifest_path)?;

    let normalized_filter: Option<BTreeSet<String>> = prepare_opts.filter_rel_paths.as_ref().map(|set| {
        set.iter()
            .map(|p| normalize_rel_path(p))
            .filter(|p| !p.is_empty())
            .collect()
    });
    let preserve_unselected_manifest = normalized_filter.is_some();

    let mut tasks = scan_db_storage(&options.source_db_storage, &target_db_dir)?;
    if let Some(ref filter) = normalized_filter {
        tasks.retain(|task| filter.contains(&task.rel_path));
    }

    let total_found = tasks.len();
    let key_cache_ro = key_cache.as_deref();
    let collected = collect_prepare_tasks(
        tasks,
        options.force_full,
        prepare_opts.allow_missing_keys,
        &disk_manifest,
        key_set,
        key_cache_ro,
    )?;
    let mut actions = collected.actions;
    let mut missing_key_dbs = collected.missing_key_dbs;
    let pending_tasks = collected.pending_tasks;

    let parallel_results: Vec<Result<PreparedParallelOutput, CryptoError>> = pending_tasks
        .into_par_iter()
        .map(execute_single_prepare_task)
        .collect();

    let mut prepared_outputs = Vec::with_capacity(parallel_results.len());
    let mut first_err: Option<CryptoError> = None;
    for res in parallel_results {
        match res {
            Ok(output) => prepared_outputs.push(output),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    if let Some(err) = first_err {
        drop(prepared_outputs);
        return Err(err);
    }

    if let Some(cache) = key_cache {
        for output in &prepared_outputs {
            if let Some((rel_path, salt, resolved_mode, derived)) = &output.newly_derived
                && let Some(key) = key_set.resolve_for_db(rel_path)
            {
                cache.insert_resolved(rel_path, *salt, key, *resolved_mode, derived.clone());
            }
        }
    }

    for output in prepared_outputs {
        actions.push(output.action);
    }

    actions.sort_by(|a, b| action_rel_path(a).cmp(action_rel_path(b)));
    missing_key_dbs.sort();

    Ok(PreparedAccountSync {
        target_db_dir,
        manifest_path,
        force_full: options.force_full,
        preserve_unselected_manifest,
        total_found,
        missing_key_dbs,
        actions,
    })
}

struct CollectedPrepareTasks<'a> {
    actions: Vec<PreparedDbAction>,
    missing_key_dbs: Vec<String>,
    pending_tasks: Vec<PendingPrepareTask<'a>>,
}

fn collect_prepare_tasks<'a>(
    tasks: Vec<DiscoveredDbTask>,
    force_full: bool,
    allow_missing_keys: bool,
    disk_manifest: &DecryptManifest,
    key_set: &'a KeySet,
    key_cache: Option<&DerivedDbKeyCache>,
) -> Result<CollectedPrepareTasks<'a>, CryptoError> {
    let mut actions = Vec::with_capacity(tasks.len());
    let mut missing_key_dbs = Vec::new();
    let mut pending_tasks = Vec::new();

    for task in tasks {
        let existing_entry = disk_manifest.entries.get(&task.rel_path);
        let has_pending_patch = cfpatch_path_for(&task.target_db).exists();
        let target_state = read_sqlite_file_state(&task.target_db);

        if let (false, false, Some(t_state), Some(entry)) =
            (force_full, has_pending_patch, target_state, existing_entry)
            && entry.matches_metadata(&task.snapshot)
            && entry.has_complete_baseline(&task.snapshot, t_state)
        {
            actions.push(PreparedDbAction::Skipped {
                outcome: DbDecryptOutcome {
                    relative_path: task.rel_path,
                    target_path: task.target_db,
                    skipped: true,
                    page_count: entry.page_count,
                    wal_frames_applied: entry.wal_frames_applied,
                },
            });
            continue;
        }

        let wal_plan_outcome = try_classify_wal_delta(
            force_full,
            has_pending_patch,
            target_state,
            existing_entry,
            &task,
        )?;

        let pending_kind = match wal_plan_outcome {
            WalClassifyOutcome::NoNewCommittedFrames(entry) => {
                actions.push(PreparedDbAction::Skipped {
                    outcome: DbDecryptOutcome {
                        relative_path: task.rel_path,
                        target_path: task.target_db,
                        skipped: true,
                        page_count: entry.page_count,
                        wal_frames_applied: entry.wal_frames_applied,
                    },
                });
                continue;
            }
            WalClassifyOutcome::WalFastPatch {
                prev_entry,
                target_state,
                before_snapshot,
                plan,
            } => PendingTaskKind::WalFastPatch(Box::new(WalFastPatchPrep {
                prev_entry,
                target_state,
                before_snapshot,
                plan,
            })),
            WalClassifyOutcome::FullTempSwap => PendingTaskKind::FullTempSwap,
        };

        let Some(key) = key_set.resolve_for_db(&task.rel_path) else {
            if allow_missing_keys {
                missing_key_dbs.push(task.rel_path);
                continue;
            }
            return Err(CryptoError::MissingKey {
                rel_path: task.rel_path,
            });
        };

        let (first_page, salt) = read_source_first_page_and_salt(&task.source_db)?;
        let pre_resolved = match key_cache {
            Some(cache) => cache.get_cached(&task.rel_path, key, &first_page)?,
            None => None,
        };

        pending_tasks.push(PendingPrepareTask {
            expected_prev_entry: existing_entry.cloned(),
            task,
            key,
            first_page,
            salt,
            pre_resolved,
            kind: pending_kind,
        });
    }

    Ok(CollectedPrepareTasks {
        actions,
        missing_key_dbs,
        pending_tasks,
    })
}

enum WalClassifyOutcome {
    WalFastPatch {
        prev_entry: ManifestEntry,
        target_state: (u64, u32),
        before_snapshot: SourceMetadataSnapshot,
        plan: WalDeltaPlan,
    },
    NoNewCommittedFrames(ManifestEntry),
    FullTempSwap,
}

fn try_classify_wal_delta(
    force_full: bool,
    has_pending_patch: bool,
    target_state: Option<(u64, u32)>,
    existing_entry: Option<&ManifestEntry>,
    task: &DiscoveredDbTask,
) -> Result<WalClassifyOutcome, CryptoError> {
    if force_full || has_pending_patch {
        return Ok(WalClassifyOutcome::FullTempSwap);
    }
    let (Some(t_state), Some(entry)) = (target_state, existing_entry) else {
        return Ok(WalClassifyOutcome::FullTempSwap);
    };
    if !entry.matches_db_metadata(&task.snapshot) || !entry.matches_target_state(t_state) {
        return Ok(WalClassifyOutcome::FullTempSwap);
    }
    let Some((prev_salt1, prev_salt2, prev_committed, prev_csum)) = entry.wal_baseline() else {
        return Ok(WalClassifyOutcome::FullTempSwap);
    };

    let wal_hdr_bytes = u64::try_from(WAL_HEADER_SIZE).unwrap_or(32);
    if !task.snapshot.wal_exists || task.snapshot.wal_byte_len < wal_hdr_bytes {
        return Ok(WalClassifyOutcome::FullTempSwap);
    }

    let before_snapshot = capture_source_snapshot(&task.source_db)?;
    if !entry.matches_db_metadata(&before_snapshot) {
        return Ok(WalClassifyOutcome::FullTempSwap);
    }

    let wal_path = wal_path_for(&task.source_db);
    match parse_wal_delta_frames(
        &wal_path,
        prev_salt1,
        prev_salt2,
        prev_committed,
        prev_csum,
    )? {
        WalDeltaResult::Delta(plan) => Ok(WalClassifyOutcome::WalFastPatch {
            prev_entry: entry.clone(),
            target_state: t_state,
            before_snapshot,
            plan,
        }),
        WalDeltaResult::NoNewCommittedFrames => {
            Ok(WalClassifyOutcome::NoNewCommittedFrames(entry.clone()))
        }
        WalDeltaResult::ResetNeeded => Ok(WalClassifyOutcome::FullTempSwap),
    }
}

fn read_source_first_page_and_salt(
    source_db: &Path,
) -> Result<([u8; SQLCIPHER4_PAGE_SIZE], [u8; SALT_SIZE]), CryptoError> {
    let mut file = File::open(source_db)
        .map_err(|err| CryptoError::io(format!("只读打开源库失败: {}", source_db.display()), &err))?;
    let mut first_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut read_total = 0_usize;
    while read_total < SQLCIPHER4_PAGE_SIZE {
        let n = file
            .read(&mut first_page[read_total..])
            .map_err(|err| CryptoError::io(format!("读取源库首页失败: {}", source_db.display()), &err))?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    validate_first_page_len(read_total)?;
    let salt: [u8; SALT_SIZE] =
        first_page[..SALT_SIZE]
            .try_into()
            .map_err(|_| CryptoError::InvalidPageLayout {
                actual_bytes: read_total,
            })?;
    Ok((first_page, salt))
}

fn execute_single_prepare_task(
    item: PendingPrepareTask<'_>,
) -> Result<PreparedParallelOutput, CryptoError> {
    let ((derived, _resolved_mode), newly_derived) = if let Some(cached) = item.pre_resolved {
        (cached, None)
    } else {
        let (derived, resolved_mode) =
            DerivedDbKeys::resolve_for_first_page(item.key, &item.first_page)?;
        let cache_rec = (
            item.task.rel_path.clone(),
            item.salt,
            resolved_mode,
            derived.clone(),
        );
        ((derived, resolved_mode), Some(cache_rec))
    };

    let action = match item.kind {
        PendingTaskKind::WalFastPatch(prep) => {
            prepare_wal_fast_patch_action(item.task, &derived, *prep)?
        }
        PendingTaskKind::FullTempSwap => {
            prepare_full_temp_swap_action(item.task, &derived, item.expected_prev_entry)?
        }
    };

    Ok(PreparedParallelOutput {
        action,
        newly_derived,
    })
}

fn prepare_wal_fast_patch_action(
    task: DiscoveredDbTask,
    derived: &DerivedDbKeys,
    prep: WalFastPatchPrep,
) -> Result<PreparedDbAction, CryptoError> {
    let mut decrypted_pages = Vec::with_capacity(prep.plan.delta_frames.len());
    for frame in &prep.plan.delta_frames {
        let mut plain_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
        decrypt_page_into(derived, &frame.raw_page, frame.pgno, &mut plain_page).map_err(
            |err| match err {
                CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. } => {
                    CryptoError::WalFrameHmacMismatch {
                        frame_no: frame.frame_no,
                        page_no: frame.pgno,
                    }
                }
                other => other,
            },
        )?;
        decrypted_pages.push((frame.pgno, plain_page));
    }

    verify_source_concurrency_compatible(
        &task.source_db,
        &prep.before_snapshot,
        Some((prep.plan.wal_salt1, prep.plan.wal_salt2)),
        &task.rel_path,
    )?;

    Ok(PreparedDbAction::WalFastPatch {
        rel_path: task.rel_path,
        source_db: task.source_db,
        target_db: task.target_db,
        before_snapshot: prep.before_snapshot,
        expected_prev_entry: prep.prev_entry,
        expected_target_state: prep.target_state,
        wal_salt1: prep.plan.wal_salt1,
        wal_salt2: prep.plan.wal_salt2,
        total_committed_frames: prep.plan.total_committed_frames,
        last_csum: prep.plan.last_csum,
        final_db_size_pages: prep.plan.final_db_size_pages,
        new_committed_frame_count: prep.plan.new_committed_frame_count,
        decrypted_pages,
    })
}

fn prepare_full_temp_swap_action(
    task: DiscoveredDbTask,
    derived: &DerivedDbKeys,
    expected_prev_entry: Option<ManifestEntry>,
) -> Result<PreparedDbAction, CryptoError> {
    let before_snapshot = capture_source_snapshot(&task.source_db)?;
    let before_wal_salts = read_wal_header_salts(&wal_path_for(&task.source_db))?;
    let (src_file, first_page) = open_and_validate_source_db(&task.source_db)?;

    if let Some(parent) = task.target_db.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CryptoError::io(format!("创建目标目录失败: {}", parent.display()), &err))?;
    }
    let (tmp_path, tmp_file) = create_exclusive_temp_file(&task.target_db, "db")?;
    let tmp_guard = TempDbFileGuard::new(tmp_path);
    let tmp_path_ref = tmp_guard.path().ok_or_else(|| CryptoError::Io {
        context: "读取临时路径失败".to_owned(),
        message: "missing temp path".to_owned(),
    })?;

    let (page_count, wal_state) = decrypt_remaining_to_temp_and_verify(
        src_file,
        &task.source_db,
        tmp_file,
        tmp_path_ref,
        derived,
        &first_page,
        &task.rel_path,
    )?;

    if before_wal_salts != wal_state.wal_salts() {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: task.rel_path,
        });
    }
    verify_source_concurrency_compatible(
        &task.source_db,
        &before_snapshot,
        wal_state.wal_salts(),
        &task.rel_path,
    )?;

    Ok(PreparedDbAction::FullTempSwap {
        rel_path: task.rel_path,
        source_db: task.source_db,
        target_db: task.target_db,
        tmp_guard,
        before_snapshot,
        expected_prev_entry,
        page_count,
        wal_state,
    })
}

/// 阶段 2（排他写锁窗口内极速提交）：恢复残留 `.cfpatch`、复核并发一致性与清单基线，
/// 执行 `.cfpatch` 原地快补或 `.tmp` 原子重命名替换，并原子落盘 `manifest.json`。
pub fn commit_prepared_account_sync(
    mut prepared: PreparedAccountSync,
) -> Result<DecryptSummary, CryptoError> {
    fs::create_dir_all(&prepared.target_db_dir).map_err(|err| {
        CryptoError::io(
            format!("创建目标 db 目录失败: {}", prepared.target_db_dir.display()),
            &err,
        )
    })?;
    recover_pending_wal_patches(&prepared.target_db_dir)?;

    let disk_manifest = DecryptManifest::load_or_default(&prepared.manifest_path)?;
    preflight_validate_prepared_actions(&prepared.actions, &disk_manifest)?;

    let mut next_manifest = if prepared.force_full && !prepared.preserve_unselected_manifest {
        DecryptManifest::new()
    } else {
        disk_manifest
    };

    let actions = std::mem::take(&mut prepared.actions);
    let mut outcomes = Vec::with_capacity(actions.len());
    let mut decrypted_count = 0_usize;
    let mut skipped_count = 0_usize;
    let mut wal_fast_patched = 0_usize;

    for action in actions {
        match commit_single_action(action, &mut next_manifest) {
            Ok((outcome, was_skipped, was_fast_patch)) => {
                outcomes.push(outcome);
                if was_skipped {
                    skipped_count += 1;
                } else {
                    decrypted_count += 1;
                    if was_fast_patch {
                        wal_fast_patched += 1;
                    }
                }
            }
            Err(err) => {
                let _ = next_manifest.save_atomic(&prepared.manifest_path);
                return Err(err);
            }
        }
    }

    next_manifest.last_synced_unix = Some(current_unix_secs());
    next_manifest.save_atomic(&prepared.manifest_path)?;

    outcomes.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(DecryptSummary {
        total_found: prepared.total_found,
        decrypted: decrypted_count,
        skipped: skipped_count,
        wal_fast_patched,
        entries: outcomes,
    })
}

fn commit_single_action(
    action: PreparedDbAction,
    next_manifest: &mut DecryptManifest,
) -> Result<(DbDecryptOutcome, bool, bool), CryptoError> {
    match action {
        PreparedDbAction::Skipped { outcome } => Ok((outcome, true, false)),
        PreparedDbAction::WalFastPatch {
            rel_path,
            source_db: _,
            target_db,
            before_snapshot,
            expected_prev_entry: _,
            expected_target_state: _,
            wal_salt1,
            wal_salt2,
            total_committed_frames,
            last_csum,
            final_db_size_pages,
            new_committed_frame_count,
            decrypted_pages,
        } => {
            apply_wal_fast_patch(&target_db, &rel_path, &decrypted_pages, final_db_size_pages)?;
            let wal_state = WalMergeStats {
                frames_applied: new_committed_frame_count,
                wal_salt1: Some(wal_salt1),
                wal_salt2: Some(wal_salt2),
                wal_committed_frames: Some(total_committed_frames),
                wal_last_csum: Some(last_csum),
            };
            let outcome = record_committed_entry(
                next_manifest,
                rel_path,
                target_db,
                before_snapshot,
                u64::from(final_db_size_pages),
                wal_state,
            )?;
            Ok((outcome, false, true))
        }
        PreparedDbAction::FullTempSwap {
            rel_path,
            source_db: _,
            target_db,
            mut tmp_guard,
            before_snapshot,
            expected_prev_entry: _,
            page_count,
            wal_state,
        } => {
            tmp_guard.commit_rename(&target_db)?;
            let outcome = record_committed_entry(
                next_manifest,
                rel_path,
                target_db,
                before_snapshot,
                page_count,
                wal_state,
            )?;
            Ok((outcome, false, false))
        }
    }
}

fn record_committed_entry(
    next_manifest: &mut DecryptManifest,
    rel_path: String,
    target_db: PathBuf,
    before_snapshot: SourceMetadataSnapshot,
    page_count: u64,
    wal_state: WalMergeStats,
) -> Result<DbDecryptOutcome, CryptoError> {
    let Some((target_byte_len, target_change_counter)) = read_sqlite_file_state(&target_db) else {
        return Err(CryptoError::QuickCheckFailed {
            rel_path,
            detail: "提交后读取目标库文件头状态失败".to_owned(),
        });
    };
    let entry = ManifestEntry {
        relative_path: rel_path.clone(),
        db_byte_len: before_snapshot.db_byte_len,
        db_modified_secs: before_snapshot.db_modified_secs,
        db_modified_nanos: before_snapshot.db_modified_nanos,
        wal_byte_len: before_snapshot.wal_byte_len,
        wal_modified_secs: before_snapshot.wal_modified_secs,
        wal_modified_nanos: before_snapshot.wal_modified_nanos,
        page_count,
        wal_frames_applied: wal_state.frames_applied,
        wal_salt1: wal_state.wal_salt1,
        wal_salt2: wal_state.wal_salt2,
        wal_committed_frames: wal_state.wal_committed_frames,
        wal_last_csum: wal_state.wal_last_csum,
        target_byte_len: Some(target_byte_len),
        target_change_counter: Some(target_change_counter),
    };
    next_manifest.entries.insert(rel_path.clone(), entry);
    Ok(DbDecryptOutcome {
        relative_path: rel_path,
        target_path: target_db,
        skipped: false,
        page_count,
        wal_frames_applied: wal_state.frames_applied,
    })
}

fn preflight_validate_prepared_actions(
    actions: &[PreparedDbAction],
    disk_manifest: &DecryptManifest,
) -> Result<(), CryptoError> {
    for action in actions {
        match action {
            PreparedDbAction::Skipped { .. } => {}
            PreparedDbAction::WalFastPatch {
                rel_path,
                source_db,
                target_db,
                before_snapshot,
                expected_prev_entry,
                expected_target_state,
                wal_salt1,
                wal_salt2,
                ..
            } => {
                if disk_manifest.entries.get(rel_path) != Some(expected_prev_entry) {
                    return Err(CryptoError::SourceModifiedDuringDecrypt {
                        rel_path: rel_path.clone(),
                    });
                }
                if read_sqlite_file_state(target_db) != Some(*expected_target_state) {
                    return Err(CryptoError::SourceModifiedDuringDecrypt {
                        rel_path: rel_path.clone(),
                    });
                }
                verify_source_concurrency_compatible(
                    source_db,
                    before_snapshot,
                    Some((*wal_salt1, *wal_salt2)),
                    rel_path,
                )?;
            }
            PreparedDbAction::FullTempSwap {
                rel_path,
                source_db,
                before_snapshot,
                expected_prev_entry,
                wal_state,
                ..
            } => {
                if disk_manifest.entries.get(rel_path) != expected_prev_entry.as_ref() {
                    return Err(CryptoError::SourceModifiedDuringDecrypt {
                        rel_path: rel_path.clone(),
                    });
                }
                verify_source_concurrency_compatible(
                    source_db,
                    before_snapshot,
                    wal_state.wal_salts(),
                    rel_path,
                )?;
            }
        }
    }
    Ok(())
}

/// 并发写入容忍校验：
/// - 源 `.db` 大小与修改时间必须完全不变；
/// - 若 `-wal` 无变化直接放行；若发生纯 `-wal` 追加写入，仅在存在合法基准 `(salt1, salt2)`、
///   当前 `-wal` 头部 `(salt1, salt2)` 未变且 `after_wal_len >= before_wal_len` 时允许提交；
/// - 若源 `.db` 修改、`-wal` 缩小/换盐或新出现未纳管 `-wal`，则中止并返回 `SourceModifiedDuringDecrypt`。
fn verify_source_concurrency_compatible(
    source_db: &Path,
    before: &SourceMetadataSnapshot,
    before_wal_salts: Option<(u32, u32)>,
    rel_label: &str,
) -> Result<(), CryptoError> {
    let after = capture_source_snapshot(source_db)?;
    if after.db_byte_len != before.db_byte_len
        || after.db_modified_secs != before.db_modified_secs
        || after.db_modified_nanos != before.db_modified_nanos
    {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    }

    if after == *before {
        return Ok(());
    }

    let Some((expected_s1, expected_s2)) = before_wal_salts else {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    };

    if !after.wal_exists || after.wal_byte_len < before.wal_byte_len {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    }

    let after_salts = read_wal_header_salts(&wal_path_for(source_db)).map_err(|_| {
        CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        }
    })?;
    if after_salts != Some((expected_s1, expected_s2)) {
        return Err(CryptoError::SourceModifiedDuringDecrypt {
            rel_path: rel_label.to_owned(),
        });
    }

    Ok(())
}

fn action_rel_path(action: &PreparedDbAction) -> &str {
    match action {
        PreparedDbAction::Skipped { outcome } => &outcome.relative_path,
        PreparedDbAction::WalFastPatch { rel_path, .. }
        | PreparedDbAction::FullTempSwap { rel_path, .. } => rel_path,
    }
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
