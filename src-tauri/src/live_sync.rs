//! `add-live-sync` 桌面宿主被动只读实时监听、防抖单飞、非侵入切库与延迟 FTS 追平调度引擎。
//!
//! 严格遵守红线约束：
//! - `notify` 仅存在于 `src-tauri` 层，`crates/core-*` 保持零监听与零网络依赖；
//! - 对微信 `xwechat_files` / `db_storage` 目录全程严格只读、不加写锁、不注入进程；
//! - `LiveSyncSessionCache` 仅缓存带 `ZeroizeOnDrop` 的 `DerivedDbKeyCache`，绝不常驻明文密钥，
//!   并在暂停、切号、切换工作区或应用退出时立即 `clear()` 擦除。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chatfolio_core_crypto::{
    CryptoError, DecryptAccountOptions, DerivedDbKeyCache, SyncPrepareOptions,
    commit_prepared_account_sync, inspect_account_sync_diff, normalize_rel_path,
    prepare_account_sync,
};
use chatfolio_core_key::{
    AccountSourceKind, KeyError, load_and_verify_vault, read_vault_metadata_and_v2_key,
    validate_account_id, vault_file_path,
};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::config::{self, ConfigPaths};
use crate::error::AppError;
use crate::fts::{self, FtsState, FtsSyncSummaryDto, SyncFtsIndexInput};
use crate::setup;
use crate::sync::{self, IncrementalSyncReportDto};
use crate::viewer::{self, ViewerState};

/// 实时同步状态事件名（载荷 [`LiveSyncStatusDto`]）。
pub const LIVE_SYNC_STATUS_EVENT: &str = "sync:live-status";

/// 实时同步落盘增量事件名（载荷 [`LiveSyncUpdatedEventDto`]）。
pub const LIVE_SYNC_UPDATED_EVENT: &str = "sync:live-updated";

const DEFAULT_DEBOUNCE_MS: u64 = 800;
const DEFAULT_MAX_DEBOUNCE_WAIT_MS: u64 = 2_500;
const DEFAULT_FALLBACK_POLL_MS: u64 = 4_000;
const DEFAULT_FTS_QUIET_WINDOW_MS: u64 = 15_000;
const DEFAULT_FTS_COOLDOWN_MS: u64 = 15_000;
const DEFAULT_FTS_BUSY_RETRY_MS: u64 = 5_000;
const DEFAULT_BUSY_YIELD_MS: u64 = 500;
const DEFAULT_TRIGGER_WAIT_TIMEOUT_SECS: u64 = 15;
const CORE_SCAN_MAX_DEPTH: usize = 4;

type StatusCallback = Arc<dyn Fn(LiveSyncStatusDto) + Send + Sync>;
type UpdatedCallback = Arc<dyn Fn(LiveSyncUpdatedEventDto) + Send + Sync>;

static LIVE_SYNC_GEN_LOG_SEQ: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// 1. 1:1 锁定前端 IPC 契约 DTO 与状态枚举
// ---------------------------------------------------------------------------

/// 实时同步引擎状态枚举（与前端 `LiveSyncStateKind` 1:1 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveSyncStateKind {
    Watching,
    Syncing,
    Paused,
    UnsupportedSource,
    SourceUnavailable,
    NeedsRescan,
    Error,
}

/// 实时同步状态快照 DTO（与前端 `LiveSyncStatusDto` 1:1 对齐，绝不含任何密钥明文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveSyncStatusDto {
    pub enabled: bool,
    pub account_id: Option<String>,
    pub state: LiveSyncStateKind,
    pub status_message: String,
    pub last_synced_unix: Option<u64>,
    pub last_change_detected_unix: Option<u64>,
    pub last_fast_patched_count: usize,
    pub last_full_decrypted_count: usize,
    pub missing_key_dbs: Vec<String>,
    pub fts_pending: bool,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
}

impl LiveSyncStatusDto {
    fn paused(account_id: Option<String>, last_synced_unix: Option<u64>) -> Self {
        let status_message = if account_id.is_some() {
            "实时自动同步已暂停".to_owned()
        } else {
            "实时自动同步已暂停（尚未选择激活账号）".to_owned()
        };
        Self {
            enabled: false,
            account_id,
            state: LiveSyncStateKind::Paused,
            status_message,
            last_synced_unix,
            last_change_detected_unix: None,
            last_fast_patched_count: 0,
            last_full_decrypted_count: 0,
            missing_key_dbs: Vec::new(),
            fts_pending: false,
            last_error_code: None,
            last_error_message: None,
        }
    }
}

/// 实时同步提交增量更新事件 DTO（事件名 `"sync:live-updated"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct LiveSyncUpdatedEventDto {
    pub account_id: String,
    pub synced_at_unix: u64,
    pub changed_dbs: Vec<String>,
    pub fast_patched_count: usize,
    pub full_decrypted_count: usize,
    pub wal_frames_applied: usize,
    pub contact_changed: bool,
    pub session_changed: bool,
    pub message_changed: bool,
    pub missing_key_dbs: Vec<String>,
    pub fts_scheduled: bool,
}

// ---------------------------------------------------------------------------
// 2. 账号资格判定与核心数据库路径过滤
// ---------------------------------------------------------------------------

/// 实时同步账号适用性判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveSyncEligibility {
    Eligible {
        account_id: String,
        wxid: String,
        workspace_dir: PathBuf,
        db_storage_dir: PathBuf,
        source_kind: AccountSourceKind,
    },
    Ineligible {
        enabled: bool,
        account_id: Option<String>,
        workspace_dir: Option<PathBuf>,
        state: LiveSyncStateKind,
        status_message: String,
        last_error_code: Option<String>,
        last_error_message: Option<String>,
    },
}

/// 评估当前激活账号是否符合被动实时监听条件：
/// 1. `GlobalConfig.live_sync_enabled == false` -> `Paused`；
/// 2. 无激活账号 -> `SourceUnavailable`；
/// 3. 缺失 `vault.dpapi`（含 `plaintext_import`）或 `OfflineDirectory` -> `UnsupportedSource`；
/// 4. 源 `db_storage` 不存在/不可读或未通过 `ensure_no_workspace_overlap` -> `SourceUnavailable`；
/// 5. 其余本机关联账号（`LocalProcess` / `ManualImport` / `ExternalProvider`）-> `Eligible`。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn evaluate_live_sync_eligibility(paths: &ConfigPaths) -> LiveSyncEligibility {
    let cfg = match config::load_global_config_with_paths(paths) {
        Ok(cfg) => cfg,
        Err(msg) => {
            return LiveSyncEligibility::Ineligible {
                enabled: true,
                account_id: None,
                workspace_dir: None,
                state: LiveSyncStateKind::Error,
                status_message: "读取全局配置失败，无法评估实时同步状态".to_owned(),
                last_error_code: Some("CONFIG_ERROR".to_owned()),
                last_error_message: Some(msg),
            };
        }
    };

    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let active_account_id = cfg
        .active_account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if !cfg.live_sync_enabled {
        return LiveSyncEligibility::Ineligible {
            enabled: false,
            account_id: active_account_id,
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::Paused,
            status_message: "实时自动同步已暂停".to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    }

    let Some(account_id) = active_account_id else {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: None,
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::SourceUnavailable,
            status_message: "尚未选择激活账号，暂未启动实时监听".to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    };

    if let Err(err) = validate_account_id(&account_id) {
        let app_err = AppError::from(err);
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::Error,
            status_message: "当前激活账号标识无效".to_owned(),
            last_error_code: Some(app_err.code),
            last_error_message: Some(app_err.message),
        };
    }

    let vault_path = match vault_file_path(&workspace_dir, &account_id) {
        Ok(p) => p,
        Err(err) => {
            let app_err = AppError::from(err);
            return LiveSyncEligibility::Ineligible {
                enabled: true,
                account_id: Some(account_id),
                workspace_dir: Some(workspace_dir),
                state: LiveSyncStateKind::Error,
                status_message: "无法解析账号保险库路径".to_owned(),
                last_error_code: Some(app_err.code),
                last_error_message: Some(app_err.message),
            };
        }
    };

    if !vault_path.is_file() {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::UnsupportedSource,
            status_message: "当前账号未配置加密保险库（或为明文直导账号），不支持实时自动同步"
                .to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    }

    let meta = match read_vault_metadata_and_v2_key(&workspace_dir, &account_id) {
        Ok((meta, opt_v2)) => {
            drop(opt_v2);
            meta
        }
        Err(KeyError::VaultNotFound { .. }) => {
            return LiveSyncEligibility::Ineligible {
                enabled: true,
                account_id: Some(account_id),
                workspace_dir: Some(workspace_dir),
                state: LiveSyncStateKind::UnsupportedSource,
                status_message:
                    "当前账号未配置加密保险库（或为明文直导账号），不支持实时自动同步".to_owned(),
                last_error_code: None,
                last_error_message: None,
            };
        }
        Err(err) => {
            let app_err = AppError::from(err);
            return LiveSyncEligibility::Ineligible {
                enabled: true,
                account_id: Some(account_id),
                workspace_dir: Some(workspace_dir),
                state: LiveSyncStateKind::Error,
                status_message: "读取 DPAPI 保险库元数据失败，请检查或重新导入密钥".to_owned(),
                last_error_code: Some(app_err.code),
                last_error_message: Some(app_err.message),
            };
        }
    };

    if meta.source_kind == AccountSourceKind::OfflineDirectory {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::UnsupportedSource,
            status_message: "离线备份目录账号不支持实时监听，如需更新请点击「立即全库同步」"
                .to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    }

    let db_storage_raw = meta.db_storage_dir.trim();
    if db_storage_raw.is_empty() || db_storage_raw.contains('\0') {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::SourceUnavailable,
            status_message: "当前账号未记录有效的微信源 db_storage 路径，无法启动实时监听"
                .to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    }

    let db_storage_path = PathBuf::from(db_storage_raw);
    if !db_storage_path.is_dir() || fs::read_dir(&db_storage_path).is_err() {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::SourceUnavailable,
            status_message: "微信源 db_storage 目录当前不可访问，已暂缓实时监听".to_owned(),
            last_error_code: None,
            last_error_message: None,
        };
    }

    if let Err(err) = setup::ensure_no_workspace_overlap(&workspace_dir, &db_storage_path) {
        return LiveSyncEligibility::Ineligible {
            enabled: true,
            account_id: Some(account_id),
            workspace_dir: Some(workspace_dir),
            state: LiveSyncStateKind::SourceUnavailable,
            status_message: "工作目录与微信源 db_storage 目录重叠风险拦截，已拒绝实时监听"
                .to_owned(),
            last_error_code: Some(err.code),
            last_error_message: Some(err.message),
        };
    }

    let wxid = if meta.wxid.trim().is_empty() {
        setup::extract_wxid_from_account_id(&account_id)
    } else {
        meta.wxid.trim().to_owned()
    };

    LiveSyncEligibility::Eligible {
        account_id,
        wxid,
        workspace_dir,
        db_storage_dir: db_storage_path,
        source_kind: meta.source_kind,
    }
}

/// 匹配 `<prefix>.db` 或 `<prefix>_<纯十进制数字>.db`（排除 `message_fts.db` / `message_resource.db` 等辅助库）。
fn is_numbered_shard_filename(file_name: &str, prefix: &str) -> bool {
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

/// 判断归一化相对路径是否属于实时同步关注的核心聊天库：
/// `session.db`、`contact.db`、`hardlink.db`、`message[_N].db`、`media[_N].db`。
#[must_use]
pub fn is_core_live_sync_db_rel_path(rel_path: &str) -> bool {
    let norm = normalize_rel_path(rel_path);
    let Some(file_name) = norm.rsplit('/').next() else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();
    lower == "contact.db"
        || lower == "session.db"
        || lower == "hardlink.db"
        || is_numbered_shard_filename(&lower, "message")
        || is_numbered_shard_filename(&lower, "media")
}

fn is_contact_db_rel_path(rel_path: &str) -> bool {
    normalize_rel_path(rel_path)
        .rsplit('/')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("contact.db"))
}

fn is_session_db_rel_path(rel_path: &str) -> bool {
    normalize_rel_path(rel_path)
        .rsplit('/')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("session.db"))
}

fn is_message_db_rel_path(rel_path: &str) -> bool {
    normalize_rel_path(rel_path)
        .rsplit('/')
        .next()
        .is_some_and(|name| is_numbered_shard_filename(name, "message"))
}

fn normalize_path_for_prefix_strip(path: &Path) -> String {
    let raw_cow = path.to_string_lossy();
    let stripped = if let Some(unc_rest) = raw_cow.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc_rest}")
    } else if let Some(rest) = raw_cow.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw_cow.into_owned()
    };
    let mut slashes = stripped.replace('\\', "/");
    while slashes.ends_with('/') && slashes.len() > 1 {
        slashes.pop();
    }
    if cfg!(windows) {
        slashes.make_ascii_lowercase();
    }
    slashes
}

fn strip_db_storage_relative(roots: &[String], candidate: &Path) -> Option<String> {
    let cand_norm = normalize_path_for_prefix_strip(candidate);
    for root in roots {
        if let Some(rest) = cand_norm.strip_prefix(root.as_str()) {
            let rel = rest.trim_start_matches('/');
            if !rel.is_empty() {
                return Some(rel.to_owned());
            }
        }
    }
    None
}

/// 判断 `notify` 回调路径是否命中 `db_storage` 下核心库 `.db` 或同名 `-wal` 文件。
#[must_use]
pub fn is_watched_db_storage_event_path(db_storage_roots: &[String], event_path: &Path) -> bool {
    let Some(rel) = strip_db_storage_relative(db_storage_roots, event_path) else {
        return false;
    };
    let lower = rel.to_ascii_lowercase();
    let base_rel = lower.strip_suffix("-wal").unwrap_or(&lower);
    is_core_live_sync_db_rel_path(base_rel)
}

fn build_watch_roots(db_storage_dir: &Path) -> Vec<String> {
    let mut roots = Vec::with_capacity(2);
    let primary = normalize_path_for_prefix_strip(db_storage_dir);
    if !primary.is_empty() {
        roots.push(primary);
    }
    if let Ok(canon) = fs::canonicalize(db_storage_dir) {
        let canon_norm = normalize_path_for_prefix_strip(&canon);
        if !canon_norm.is_empty() && !roots.contains(&canon_norm) {
            roots.push(canon_norm);
        }
    }
    roots
}

fn collect_core_rel_paths(db_storage_dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    collect_core_rel_paths_recursive(db_storage_dir, db_storage_dir, 0, &mut out);
    out
}

fn collect_core_rel_paths_recursive(
    root: &Path,
    current: &Path,
    depth: usize,
    out: &mut BTreeSet<String>,
) {
    if depth > CORE_SCAN_MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_core_rel_paths_recursive(root, &path, depth + 1, out);
        } else if file_type.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let norm = normalize_rel_path(&rel.to_string_lossy());
            if is_core_live_sync_db_rel_path(&norm) {
                out.insert(norm);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. 内存派生密钥会话缓存（严禁常驻 KeySet 明文密钥，暂停/切号/退出即擦除）
// ---------------------------------------------------------------------------

/// 仅持有已派生密钥缓存（`DerivedDbKeyCache`，含 `ZeroizeOnDrop`）的实时同步会话缓存。
///
/// 绝不存储 `KeySet`、`KeyHex` 或原始 32 字节数据库密码/口令。
#[derive(Default)]
pub struct LiveSyncSessionCache {
    account_id: Option<String>,
    workspace_dir: Option<PathBuf>,
    db_storage_dir: Option<PathBuf>,
    derived_keys: DerivedDbKeyCache,
}

impl core::fmt::Debug for LiveSyncSessionCache {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LiveSyncSessionCache")
            .field("has_account", &self.account_id.is_some())
            .field("derived_keys", &self.derived_keys)
            .finish_non_exhaustive()
    }
}

impl LiveSyncSessionCache {
    /// 立即清零并丢弃全部派生密钥缓存与目标路径元数据。
    pub fn clear(&mut self) {
        self.derived_keys.clear();
        self.account_id = None;
        self.workspace_dir = None;
        self.db_storage_dir = None;
    }

    fn matches_target(&self, account_id: &str, workspace_dir: &Path, db_storage_dir: &Path) -> bool {
        self.account_id.as_deref() == Some(account_id)
            && self.workspace_dir.as_deref() == Some(workspace_dir)
            && self.db_storage_dir.as_deref() == Some(db_storage_dir)
    }

    fn take_for_target(
        &mut self,
        account_id: &str,
        workspace_dir: &Path,
        db_storage_dir: &Path,
    ) -> DerivedDbKeyCache {
        if !self.matches_target(account_id, workspace_dir, db_storage_dir) {
            self.clear();
            self.account_id = Some(account_id.to_owned());
            self.workspace_dir = Some(workspace_dir.to_path_buf());
            self.db_storage_dir = Some(db_storage_dir.to_path_buf());
        }
        std::mem::take(&mut self.derived_keys)
    }

    fn restore_if_matching(
        &mut self,
        account_id: &str,
        workspace_dir: &Path,
        db_storage_dir: &Path,
        mut cache: DerivedDbKeyCache,
    ) {
        if self.matches_target(account_id, workspace_dir, db_storage_dir) {
            self.derived_keys = cache;
        } else {
            cache.clear();
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.derived_keys.len()
    }
}

impl Drop for LiveSyncSessionCache {
    fn drop(&mut self) {
        self.clear();
    }
}

// ---------------------------------------------------------------------------
// 4. 调度时序配置与 LiveSyncManager 状态机
// ---------------------------------------------------------------------------

/// 实时同步防抖、退避重试、兜底轮询与延迟 FTS 窗口配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSyncTimingConfig {
    pub debounce: Duration,
    pub max_debounce_wait: Duration,
    pub fallback_poll_interval: Duration,
    pub fts_quiet_window: Duration,
    pub fts_cooldown: Duration,
    pub fts_busy_retry_delay: Duration,
    pub busy_yield_delay: Duration,
    pub retry_backoffs: Vec<Duration>,
}

impl Default for LiveSyncTimingConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(DEFAULT_DEBOUNCE_MS),
            max_debounce_wait: Duration::from_millis(DEFAULT_MAX_DEBOUNCE_WAIT_MS),
            fallback_poll_interval: Duration::from_millis(DEFAULT_FALLBACK_POLL_MS),
            fts_quiet_window: Duration::from_millis(DEFAULT_FTS_QUIET_WINDOW_MS),
            fts_cooldown: Duration::from_millis(DEFAULT_FTS_COOLDOWN_MS),
            fts_busy_retry_delay: Duration::from_millis(DEFAULT_FTS_BUSY_RETRY_MS),
            busy_yield_delay: Duration::from_millis(DEFAULT_BUSY_YIELD_MS),
            retry_backoffs: vec![
                Duration::from_millis(400),
                Duration::from_millis(800),
                Duration::from_millis(1_600),
                Duration::from_millis(3_000),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WatchedTarget {
    account_id: String,
    wxid: String,
    workspace_dir: PathBuf,
    db_storage_dir: PathBuf,
    source_kind: AccountSourceKind,
}

#[allow(clippy::struct_excessive_bools)]
struct LiveSyncRuntime {
    paths_override: Option<ConfigPaths>,
    viewer: Option<ViewerState>,
    fts: Option<FtsState>,
    status_emitter: Option<StatusCallback>,
    updated_emitter: Option<UpdatedCallback>,
    timing: LiveSyncTimingConfig,
    generation: u64,
    started: bool,
    shutdown: bool,
    status: LiveSyncStatusDto,
    active_target: Option<WatchedTarget>,
    watcher: Option<RecommendedWatcher>,
    pending_first_event_at: Option<Instant>,
    pending_last_event_at: Option<Instant>,
    force_immediate_sync: bool,
    dirty_during_sync: bool,
    sync_in_flight: bool,
    retry_at: Option<Instant>,
    busy_yield_at: Option<Instant>,
    consecutive_conflict_retries: usize,
    requested_sync_seq: u64,
    completed_sync_seq: u64,
    completed_cycles: u64,
    known_missing_key_dbs: BTreeSet<String>,
    last_fallback_poll_at: Instant,
    fts_dirty_generation: u64,
    fts_due_at: Option<Instant>,
    fts_last_completed_at: Option<Instant>,
    fts_in_flight: bool,
    fts_in_flight_account: Option<String>,
}

impl LiveSyncRuntime {
    fn new(timing: LiveSyncTimingConfig) -> Self {
        Self {
            paths_override: None,
            viewer: None,
            fts: None,
            status_emitter: None,
            updated_emitter: None,
            timing,
            generation: 0,
            started: false,
            shutdown: false,
            status: LiveSyncStatusDto::paused(None, None),
            active_target: None,
            watcher: None,
            pending_first_event_at: None,
            pending_last_event_at: None,
            force_immediate_sync: false,
            dirty_during_sync: false,
            sync_in_flight: false,
            retry_at: None,
            busy_yield_at: None,
            consecutive_conflict_retries: 0,
            requested_sync_seq: 0,
            completed_sync_seq: 0,
            completed_cycles: 0,
            known_missing_key_dbs: BTreeSet::new(),
            last_fallback_poll_at: Instant::now(),
            fts_dirty_generation: 0,
            fts_due_at: None,
            fts_last_completed_at: None,
            fts_in_flight: false,
            fts_in_flight_account: None,
        }
    }

    fn reset_scheduling_for_reconfigure(&mut self) {
        self.pending_first_event_at = None;
        self.pending_last_event_at = None;
        self.force_immediate_sync = false;
        self.dirty_during_sync = false;
        self.retry_at = None;
        self.busy_yield_at = None;
        self.consecutive_conflict_retries = 0;
        self.known_missing_key_dbs.clear();
        self.fts_due_at = None;
        self.fts_dirty_generation = self.fts_dirty_generation.wrapping_add(1);
    }

    fn record_fs_change_signal(&mut self, now: Instant) {
        self.status.last_change_detected_unix = Some(current_unix_secs());
        if self.sync_in_flight {
            self.dirty_during_sync = true;
        }
        if self.pending_first_event_at.is_none() {
            self.pending_first_event_at = Some(now);
        }
        self.pending_last_event_at = Some(now);
    }

    fn compute_sync_due_at(&self, now: Instant) -> Option<Instant> {
        if !self.status.enabled || self.active_target.is_none() || self.sync_in_flight {
            return None;
        }
        if self.force_immediate_sync {
            return Some(now);
        }
        if let Some(yield_at) = self.busy_yield_at {
            return Some(yield_at);
        }
        if let Some(retry_at) = self.retry_at {
            return Some(retry_at);
        }
        if let (Some(first), Some(last)) = (self.pending_first_event_at, self.pending_last_event_at)
        {
            let debounced = last + self.timing.debounce;
            let capped = first + self.timing.max_debounce_wait;
            return Some(debounced.min(capped));
        }
        None
    }

    fn compute_fts_due_at(&self) -> Option<Instant> {
        if !self.status.enabled
            || self.active_target.is_none()
            || self.fts_in_flight
            || !self.status.fts_pending
        {
            return None;
        }
        let due = self.fts_due_at?;
        match self.fts_last_completed_at {
            Some(last_done) => Some(due.max(last_done + self.timing.fts_cooldown)),
            None => Some(due),
        }
    }
}

struct LiveSyncShared {
    runtime: Mutex<LiveSyncRuntime>,
    cv: Condvar,
    session_cache: Mutex<LiveSyncSessionCache>,
    worker_handle: Mutex<Option<JoinHandle<()>>>,
    fts_handle: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for LiveSyncShared {
    fn drop(&mut self) {
        let mut cache = self
            .session_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.clear();
    }
}

/// 托管于 Tauri 桌面宿主的被动只读实时同步调度管理器。
#[derive(Clone)]
pub struct LiveSyncManager {
    shared: Arc<LiveSyncShared>,
}

impl Default for LiveSyncManager {
    fn default() -> Self {
        Self::with_timing(LiveSyncTimingConfig::default())
    }
}

impl LiveSyncManager {
    /// 按指定时序参数构造实时同步管理器。
    #[must_use]
    pub fn with_timing(timing: LiveSyncTimingConfig) -> Self {
        Self {
            shared: Arc::new(LiveSyncShared {
                runtime: Mutex::new(LiveSyncRuntime::new(timing)),
                cv: Condvar::new(),
                session_cache: Mutex::new(LiveSyncSessionCache::default()),
                worker_handle: Mutex::new(None),
                fts_handle: Mutex::new(None),
            }),
        }
    }

    /// 在 Tauri `.setup` 阶段绑定 `AppHandle`、`ViewerState` 与 `FtsState`，立即评估初始状态并启动后台监听调度。
    pub fn start_with_app(&self, app_handle: AppHandle, viewer: ViewerState, fts: FtsState) {
        let status_handle = app_handle.clone();
        let status_cb: StatusCallback = Arc::new(move |dto: LiveSyncStatusDto| {
            let _ = status_handle.emit(LIVE_SYNC_STATUS_EVENT, &dto);
        });
        let updated_cb: UpdatedCallback = Arc::new(move |dto: LiveSyncUpdatedEventDto| {
            let _ = app_handle.emit(LIVE_SYNC_UPDATED_EVENT, &dto);
        });
        self.start_inner(None, viewer, fts, Some(status_cb), Some(updated_cb));
    }

    #[cfg(test)]
    pub(crate) fn start_with_paths_and_callbacks(
        &self,
        paths: ConfigPaths,
        viewer: ViewerState,
        fts: FtsState,
        status_cb: Option<StatusCallback>,
        updated_cb: Option<UpdatedCallback>,
    ) {
        self.start_inner(Some(paths), viewer, fts, status_cb, updated_cb);
    }

    fn start_inner(
        &self,
        paths_override: Option<ConfigPaths>,
        viewer: ViewerState,
        fts: FtsState,
        status_cb: Option<StatusCallback>,
        updated_cb: Option<UpdatedCallback>,
    ) {
        let should_spawn = {
            let mut rt = self.lock_runtime();
            if rt.started && !rt.shutdown {
                return;
            }
            rt.paths_override = paths_override;
            rt.viewer = Some(viewer);
            rt.fts = Some(fts);
            rt.status_emitter = status_cb;
            rt.updated_emitter = updated_cb;
            rt.started = true;
            rt.shutdown = false;
            true
        };

        if should_spawn {
            let _ = self.reconfigure_inner(true);
            let shared_bg = Arc::clone(&self.shared);
            let spawn_res = thread::Builder::new()
                .name("chatfolio-live-sync".to_owned())
                .spawn(move || worker_loop(&shared_bg));
            if let Ok(handle) = spawn_res {
                let mut slot = self
                    .shared
                    .worker_handle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *slot = Some(handle);
            }
        }
    }

    /// 只读返回当前实时同步状态快照。
    #[must_use]
    pub fn get_status(&self) -> LiveSyncStatusDto {
        self.lock_runtime().status.clone()
    }

    /// 切换全局 `live_sync_enabled` 持久化开关，并立即联动启用/暂停监听与擦除内存密钥缓存。
    pub fn set_enabled(&self, enabled: bool) -> Result<LiveSyncStatusDto, AppError> {
        let paths = self.resolve_paths()?;
        config::update_live_sync_enabled_with_paths(&paths, enabled).map_err(|msg| {
            AppError::config_error(
                msg,
                "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可写。",
            )
        })?;
        let status = self.reconfigure_inner(enabled);
        Ok(status)
    }

    /// 立即触发一次实时同步检查与追平，并等待本轮调度完成后返回最新状态快照。
    pub fn trigger_now(&self) -> Result<LiveSyncStatusDto, AppError> {
        let _ = self.resolve_paths()?;
        let initial_status = self.reconfigure_inner(true);
        if !initial_status.enabled {
            return Ok(initial_status);
        }

        let target_seq_opt = {
            let mut rt = self.lock_runtime();
            if !rt.started || rt.shutdown || rt.active_target.is_none() || !rt.status.enabled {
                None
            } else {
                rt.known_missing_key_dbs.clear();
                rt.retry_at = None;
                rt.busy_yield_at = None;
                rt.force_immediate_sync = true;
                rt.requested_sync_seq = rt.requested_sync_seq.saturating_add(1);
                let seq = rt.requested_sync_seq;
                self.shared.cv.notify_all();
                Some(seq)
            }
        };

        let Some(target_seq) = target_seq_opt else {
            return Ok(initial_status);
        };

        let deadline = Instant::now() + Duration::from_secs(DEFAULT_TRIGGER_WAIT_TIMEOUT_SECS);
        let mut rt = self.lock_runtime();
        while !rt.shutdown
            && rt.status.enabled
            && rt.active_target.is_some()
            && rt.completed_sync_seq < target_seq
        {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (next_rt, _) = self
                .shared
                .cv
                .wait_timeout(rt, deadline.saturating_duration_since(now))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rt = next_rt;
        }
        Ok(rt.status.clone())
    }

    /// 重新读取配置与账号资格并联动重建或停止监听（配置保存、切号、首次解密与扫 Key 后调用）。
    pub fn reconfigure(&self) {
        let _ = self.reconfigure_inner(true);
    }

    /// 手动增量/全量同步完成后同步更新实时同步时间戳、清除陈旧缺失分片标记并同步 FTS 待追平状态。
    pub fn on_manual_sync_completed(&self, report: &IncrementalSyncReportDto) {
        let (status_to_emit, emitter_opt) = {
            let mut rt = self.lock_runtime();
            if rt.status.account_id.as_deref() == Some(report.account_id.as_str()) {
                if report.last_synced_unix.is_some() {
                    rt.status.last_synced_unix = report.last_synced_unix;
                }
                rt.known_missing_key_dbs.clear();
                rt.status.missing_key_dbs.clear();
                rt.status.last_error_code = None;
                rt.status.last_error_message = None;
                rt.consecutive_conflict_retries = 0;
                if let Some(ref fts_rep) = report.fts_report
                    && !fts_rep.cancelled
                {
                    rt.fts_due_at = None;
                    rt.status.fts_pending = false;
                    rt.fts_last_completed_at = Some(Instant::now());
                }
                if rt.status.enabled && rt.active_target.is_some() {
                    rt.status.state = LiveSyncStateKind::Watching;
                    "实时同步已就绪，已完成全库手动同步"
                        .clone_into(&mut rt.status.status_message);
                }
                (Some(rt.status.clone()), rt.status_emitter.clone())
            } else {
                (None, None)
            }
        };

        if let (Some(status), Some(cb)) = (status_to_emit, emitter_opt) {
            cb(status);
        }
        let _ = self.reconfigure_inner(false);
    }

    /// 手动 `sync_fts_index` 完成后同步清除等待中的延迟 FTS 标记。
    pub fn on_manual_fts_completed(&self, summary: &FtsSyncSummaryDto) {
        if summary.cancelled {
            return;
        }
        let (status_to_emit, emitter_opt) = {
            let mut rt = self.lock_runtime();
            if rt.status.account_id.as_deref() == Some(summary.account_id.as_str()) {
                rt.fts_due_at = None;
                rt.status.fts_pending = false;
                rt.fts_last_completed_at = Some(Instant::now());
                (Some(rt.status.clone()), rt.status_emitter.clone())
            } else {
                (None, None)
            }
        };
        if let (Some(status), Some(cb)) = (status_to_emit, emitter_opt) {
            cb(status);
        }
    }

    /// 优雅停机（`RunEvent::Exit` 调用）：停止文件监听、取消后台延迟 FTS、立即擦除内存密钥缓存并回收后台线程。
    pub fn shutdown(&self) {
        let (old_watcher, fts_cancel_info) = {
            let mut rt = self.lock_runtime();
            rt.shutdown = true;
            rt.generation = rt.generation.wrapping_add(1);
            rt.reset_scheduling_for_reconfigure();
            let old_w = rt.watcher.take();
            let fts_info = if rt.fts_in_flight {
                rt.fts_in_flight_account
                    .clone()
                    .and_then(|acc| rt.fts.clone().map(|f| (f, acc)))
            } else {
                None
            };
            self.shared.cv.notify_all();
            (old_w, fts_info)
        };
        drop(old_watcher);

        {
            let mut cache = self
                .shared
                .session_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.clear();
        }

        if let Some((fts, acc)) = fts_cancel_info {
            let _ = fts.cancel_indexing(&acc);
        }

        let worker_join = self
            .shared
            .worker_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = worker_join {
            let _ = handle.join();
        }

        let fts_join = self
            .shared
            .fts_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = fts_join {
            let _ = handle.join();
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_derived_key_count(&self) -> usize {
        self.shared
            .session_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    #[cfg(test)]
    pub(crate) fn completed_cycle_count(&self) -> u64 {
        self.lock_runtime().completed_cycles
    }

    fn lock_runtime(&self) -> std::sync::MutexGuard<'_, LiveSyncRuntime> {
        self.shared
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn resolve_paths(&self) -> Result<ConfigPaths, AppError> {
        let override_opt = self.lock_runtime().paths_override.clone();
        match override_opt {
            Some(paths) => Ok(paths),
            None => viewer::resolve_paths_or_err(),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn reconfigure_inner(&self, trigger_initial_check: bool) -> LiveSyncStatusDto {
        let paths = match self.resolve_paths() {
            Ok(paths) => paths,
            Err(err) => {
                let (status, emitter) = {
                    let mut rt = self.lock_runtime();
                    rt.generation = rt.generation.wrapping_add(1);
                    rt.active_target = None;
                    rt.reset_scheduling_for_reconfigure();
                    rt.status = LiveSyncStatusDto {
                        enabled: true,
                        account_id: None,
                        state: LiveSyncStateKind::Error,
                        status_message: "无法解析配置路径".to_owned(),
                        last_synced_unix: None,
                        last_change_detected_unix: None,
                        last_fast_patched_count: 0,
                        last_full_decrypted_count: 0,
                        missing_key_dbs: Vec::new(),
                        fts_pending: false,
                        last_error_code: Some(err.code),
                        last_error_message: Some(err.message),
                    };
                    let old_watcher = rt.watcher.take();
                    self.shared.cv.notify_all();
                    drop(rt);
                    drop(old_watcher);
                    self.shared
                        .session_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                    let rt_ro = self.lock_runtime();
                    (rt_ro.status.clone(), rt_ro.status_emitter.clone())
                };
                if let Some(cb) = emitter {
                    cb(status.clone());
                }
                return status;
            }
        };

        let eligibility = evaluate_live_sync_eligibility(&paths);
        match eligibility {
            LiveSyncEligibility::Ineligible {
                enabled,
                account_id,
                workspace_dir,
                state,
                status_message,
                last_error_code,
                last_error_message,
            } => {
                let last_synced = match (&workspace_dir, &account_id) {
                    (Some(ws), Some(acc)) => {
                        sync::read_manifest_last_synced_unix(&ws.join("accounts").join(acc).join("manifest.json"))
                    }
                    _ => None,
                };

                let (old_watcher, fts_cancel_info, status_snapshot, emitter_opt) = {
                    let mut rt = self.lock_runtime();
                    rt.generation = rt.generation.wrapping_add(1);
                    rt.active_target = None;
                    rt.reset_scheduling_for_reconfigure();
                    let old_watcher = rt.watcher.take();
                    let fts_info = if rt.fts_in_flight {
                        rt.fts_in_flight_account
                            .clone()
                            .and_then(|acc| rt.fts.clone().map(|f| (f, acc)))
                    } else {
                        None
                    };
                    let account_changed = rt.status.account_id != account_id;
                    rt.status = LiveSyncStatusDto {
                        enabled,
                        account_id,
                        state,
                        status_message,
                        last_synced_unix: if account_changed {
                            last_synced
                        } else {
                            last_synced.or(rt.status.last_synced_unix)
                        },
                        last_change_detected_unix: if account_changed {
                            None
                        } else {
                            rt.status.last_change_detected_unix
                        },
                        last_fast_patched_count: if account_changed {
                            0
                        } else {
                            rt.status.last_fast_patched_count
                        },
                        last_full_decrypted_count: if account_changed {
                            0
                        } else {
                            rt.status.last_full_decrypted_count
                        },
                        missing_key_dbs: Vec::new(),
                        fts_pending: false,
                        last_error_code,
                        last_error_message,
                    };
                    self.shared.cv.notify_all();
                    (
                        old_watcher,
                        fts_info,
                        rt.status.clone(),
                        rt.status_emitter.clone(),
                    )
                };

                drop(old_watcher);
                {
                    let mut cache = self
                        .shared
                        .session_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    cache.clear();
                }
                if let Some((fts, acc)) = fts_cancel_info {
                    let _ = fts.cancel_indexing(&acc);
                }
                if let Some(cb) = emitter_opt {
                    cb(status_snapshot.clone());
                }
                status_snapshot
            }
            LiveSyncEligibility::Eligible {
                account_id,
                wxid,
                workspace_dir,
                db_storage_dir,
                source_kind,
            } => {
                let next_target = WatchedTarget {
                    account_id: account_id.clone(),
                    wxid,
                    workspace_dir: workspace_dir.clone(),
                    db_storage_dir: db_storage_dir.clone(),
                    source_kind,
                };
                let manifest_synced = sync::read_manifest_last_synced_unix(
                    &workspace_dir
                        .join("accounts")
                        .join(&account_id)
                        .join("manifest.json"),
                );

                let (need_new_watcher, old_watcher, target_gen) = {
                    let mut rt = self.lock_runtime();
                    let target_changed = rt.active_target.as_ref() != Some(&next_target);
                    let was_disabled = !rt.status.enabled;
                    let missing_watcher = rt.watcher.is_none();

                    if target_changed || was_disabled {
                        rt.generation = rt.generation.wrapping_add(1);
                        rt.reset_scheduling_for_reconfigure();
                        let old_w = rt.watcher.take();
                        rt.active_target = Some(next_target.clone());
                        rt.status = LiveSyncStatusDto {
                            enabled: true,
                            account_id: Some(account_id.clone()),
                            state: LiveSyncStateKind::Watching,
                            status_message: "正在实时监听微信消息变更".to_owned(),
                            last_synced_unix: manifest_synced,
                            last_change_detected_unix: None,
                            last_fast_patched_count: 0,
                            last_full_decrypted_count: 0,
                            missing_key_dbs: Vec::new(),
                            fts_pending: false,
                            last_error_code: None,
                            last_error_message: None,
                        };
                        (true, old_w, rt.generation)
                    } else {
                        if let Some(ms) = manifest_synced {
                            rt.status.last_synced_unix = Some(
                                rt.status
                                    .last_synced_unix
                                    .map_or(ms, |prev| prev.max(ms)),
                            );
                        }
                        if trigger_initial_check {
                            rt.known_missing_key_dbs.clear();
                            rt.force_immediate_sync = true;
                            if rt.status.state == LiveSyncStateKind::Error {
                                rt.status.state = LiveSyncStateKind::Watching;
                                "正在实时监听微信消息变更"
                                    .clone_into(&mut rt.status.status_message);
                                rt.status.last_error_code = None;
                                rt.status.last_error_message = None;
                            }
                        }
                        (missing_watcher, None, rt.generation)
                    }
                };

                if let Some(old_w) = old_watcher {
                    drop(old_w);
                    let mut cache = self
                        .shared
                        .session_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    cache.clear();
                }

                let mut watcher_error: Option<String> = None;
                let created_watcher = if need_new_watcher {
                    match build_db_storage_watcher(&self.shared, target_gen, &db_storage_dir) {
                        Ok(w) => Some(w),
                        Err(err) => {
                            watcher_error = Some(err.to_string());
                            None
                        }
                    }
                } else {
                    None
                };

                let (extra_drop_watcher, status_snapshot, emitter_opt) = {
                    let mut rt = self.lock_runtime();
                    let mut extra_drop = None;
                    if let Some(w) = created_watcher {
                        if rt.generation == target_gen && !rt.shutdown && rt.status.enabled {
                            extra_drop = rt.watcher.replace(w);
                            if trigger_initial_check {
                                rt.force_immediate_sync = true;
                            }
                        } else {
                            extra_drop = Some(w);
                        }
                    } else if let Some(_watch_err) = watcher_error
                        && rt.generation == target_gen
                    {
                        rt.generation = rt.generation.wrapping_add(1);
                        rt.active_target = None;
                        rt.reset_scheduling_for_reconfigure();
                        rt.status.state = LiveSyncStateKind::SourceUnavailable;
                        "微信源 db_storage 目录监听挂载失败，已转入源不可用等待恢复"
                            .clone_into(&mut rt.status.status_message);
                    } else if trigger_initial_check && rt.generation == target_gen {
                        rt.force_immediate_sync = true;
                    }
                    self.shared.cv.notify_all();
                    (extra_drop, rt.status.clone(), rt.status_emitter.clone())
                };
                drop(extra_drop_watcher);

                if let Some(cb) = emitter_opt {
                    cb(status_snapshot.clone());
                }
                status_snapshot
            }
        }
    }
}

fn build_db_storage_watcher(
    shared: &Arc<LiveSyncShared>,
    expected_gen: u64,
    db_storage_dir: &Path,
) -> notify::Result<RecommendedWatcher> {
    let watch_roots = build_watch_roots(db_storage_dir);
    let shared_cb = Arc::clone(shared);
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else {
            return;
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        let matched = event.need_rescan()
            || event
                .paths
                .iter()
                .any(|p| is_watched_db_storage_event_path(&watch_roots, p));
        if !matched {
            return;
        }

        let mut rt = shared_cb
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rt.shutdown || !rt.status.enabled || rt.generation != expected_gen {
            return;
        }
        rt.record_fs_change_signal(Instant::now());
        shared_cb.cv.notify_all();
    })?;
    watcher.watch(db_storage_dir, RecursiveMode::Recursive)?;
    Ok(watcher)
}

// ---------------------------------------------------------------------------
// 5. 后台协调线程循环、两阶段锁外执行与延迟 FTS 后台追平
// ---------------------------------------------------------------------------

enum LoopAction {
    Exit,
    RunSync {
        paths: ConfigPaths,
        viewer: ViewerState,
        fts: FtsState,
        target: WatchedTarget,
        cycle_gen: u64,
        target_req_seq: u64,
        force_check: bool,
    },
    RunFallbackPoll {
        paths: ConfigPaths,
        target: Option<WatchedTarget>,
        cycle_gen: u64,
        is_source_unavailable: bool,
    },
    SpawnDelayedFts {
        paths: ConfigPaths,
        viewer: ViewerState,
        fts: FtsState,
        account_id: String,
        cycle_gen: u64,
        started_fts_gen: u64,
    },
    Sleep(Duration),
}

fn worker_loop(shared: &Arc<LiveSyncShared>) {
    loop {
        let action = decide_next_action(shared);
        match action {
            LoopAction::Exit => break,
            LoopAction::RunSync {
                paths,
                viewer,
                fts,
                target,
                cycle_gen,
                target_req_seq,
                force_check,
            } => {
                run_single_sync_cycle(
                    shared,
                    &paths,
                    &viewer,
                    &fts,
                    &target,
                    cycle_gen,
                    target_req_seq,
                    force_check,
                );
            }
            LoopAction::RunFallbackPoll {
                paths,
                target,
                cycle_gen,
                is_source_unavailable,
            } => {
                run_fallback_poll_check(shared, &paths, target.as_ref(), cycle_gen, is_source_unavailable);
            }
            LoopAction::SpawnDelayedFts {
                paths,
                viewer,
                fts,
                account_id,
                cycle_gen,
                started_fts_gen,
            } => {
                spawn_delayed_fts_task(
                    shared,
                    paths,
                    viewer,
                    fts,
                    account_id,
                    cycle_gen,
                    started_fts_gen,
                );
            }
            LoopAction::Sleep(wait_dur) => {
                let rt = shared
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !rt.shutdown {
                    let _ = shared
                        .cv
                        .wait_timeout(rt, wait_dur)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }
}

fn decide_next_action(shared: &Arc<LiveSyncShared>) -> LoopAction {
    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if rt.shutdown {
        return LoopAction::Exit;
    }

    let now = Instant::now();
    let paths_opt = rt.paths_override.clone().or_else(|| config::resolve_config_paths().ok());

    if let (Some(paths), Some(viewer), Some(fts), Some(target)) = (
        paths_opt.clone(),
        rt.viewer.clone(),
        rt.fts.clone(),
        rt.active_target.clone(),
    ) && let Some(fts_due) = rt.compute_fts_due_at()
        && now >= fts_due
    {
        rt.fts_in_flight = true;
        rt.fts_due_at = None;
        rt.fts_in_flight_account = Some(target.account_id.clone());
        return LoopAction::SpawnDelayedFts {
            paths,
            viewer,
            fts,
            account_id: target.account_id,
            cycle_gen: rt.generation,
            started_fts_gen: rt.fts_dirty_generation,
        };
    }

    if let (Some(paths), Some(viewer), Some(fts), Some(target)) = (
        paths_opt.clone(),
        rt.viewer.clone(),
        rt.fts.clone(),
        rt.active_target.clone(),
    ) && let Some(sync_due) = rt.compute_sync_due_at(now)
        && now >= sync_due
    {
        let force_check = rt.force_immediate_sync;
        rt.pending_first_event_at = None;
        rt.pending_last_event_at = None;
        rt.force_immediate_sync = false;
        rt.dirty_during_sync = false;
        rt.retry_at = None;
        rt.busy_yield_at = None;
        rt.sync_in_flight = true;
        rt.last_fallback_poll_at = now;
        let cycle_gen = rt.generation;
        let target_req_seq = rt.requested_sync_seq;
        return LoopAction::RunSync {
            paths,
            viewer,
            fts,
            target,
            cycle_gen,
            target_req_seq,
            force_check,
        };
    }

    let is_source_unavailable =
        rt.status.enabled && rt.status.state == LiveSyncStateKind::SourceUnavailable;
    let poll_enabled = rt.status.enabled
        && (rt.active_target.is_some()
            || (is_source_unavailable && rt.status.account_id.is_some()));
    let poll_due_at = poll_enabled.then_some(rt.last_fallback_poll_at + rt.timing.fallback_poll_interval);

    if let (Some(paths), Some(poll_due)) = (paths_opt, poll_due_at)
        && now >= poll_due
        && !rt.sync_in_flight
    {
        rt.last_fallback_poll_at = now;
        return LoopAction::RunFallbackPoll {
            paths,
            target: rt.active_target.clone(),
            cycle_gen: rt.generation,
            is_source_unavailable,
        };
    }

    let sync_due = rt.compute_sync_due_at(now);
    let fts_due = rt.compute_fts_due_at();
    let earliest = [sync_due, fts_due, poll_due_at]
        .into_iter()
        .flatten()
        .min();

    let wait_dur = match earliest {
        Some(deadline) => deadline.saturating_duration_since(now).max(Duration::from_millis(5)),
        None => Duration::from_secs(30),
    };
    LoopAction::Sleep(wait_dur)
}

fn run_fallback_poll_check(
    shared: &Arc<LiveSyncShared>,
    paths: &ConfigPaths,
    target_opt: Option<&WatchedTarget>,
    cycle_gen: u64,
    is_source_unavailable: bool,
) {
    if is_source_unavailable {
        let eligibility = evaluate_live_sync_eligibility(paths);
        if matches!(eligibility, LiveSyncEligibility::Eligible { .. }) {
            let mgr = LiveSyncManager {
                shared: Arc::clone(shared),
            };
            let _ = mgr.reconfigure_inner(true);
        }
        return;
    }

    let Some(target) = target_opt else {
        return;
    };

    if !target.db_storage_dir.is_dir() || fs::read_dir(&target.db_storage_dir).is_err() {
        let mgr = LiveSyncManager {
            shared: Arc::clone(shared),
        };
        let _ = mgr.reconfigure_inner(false);
        return;
    }

    let options = DecryptAccountOptions::for_workspace(
        &target.db_storage_dir,
        &target.workspace_dir,
        &target.account_id,
    );
    let Ok(diff) = inspect_account_sync_diff(&options) else {
        return;
    };

    let core_changed: BTreeSet<String> = diff
        .changed_dbs
        .into_iter()
        .map(|item| item.relative_path)
        .filter(|rel| is_core_live_sync_db_rel_path(rel))
        .collect();

    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
        return;
    }

    let has_new_changes = !core_changed.is_empty() && !core_changed.is_subset(&rt.known_missing_key_dbs);
    let missing_cleared = !rt.known_missing_key_dbs.is_empty()
        && rt
            .known_missing_key_dbs
            .iter()
            .any(|missing| !core_changed.contains(missing));

    if has_new_changes || missing_cleared {
        if has_new_changes {
            rt.status.last_change_detected_unix = Some(current_unix_secs());
        }
        // 不得打断已激活的防抖/退避/让步计时窗口
        if rt.pending_first_event_at.is_none()
            && rt.retry_at.is_none()
            && rt.busy_yield_at.is_none()
        {
            rt.force_immediate_sync = true;
        }
        shared.cv.notify_all();
    }
}

enum SyncCycleOutcome {
    Committed {
        event: LiveSyncUpdatedEventDto,
        status: LiveSyncStatusDto,
        emitter_status: Option<StatusCallback>,
        emitter_updated: Option<UpdatedCallback>,
    },
    NoChanges {
        status: Option<LiveSyncStatusDto>,
        emitter_status: Option<StatusCallback>,
    },
    YieldBusy {
        status: Option<LiveSyncStatusDto>,
        emitter_status: Option<StatusCallback>,
    },
    ConflictRetry {
        status: LiveSyncStatusDto,
        emitter_status: Option<StatusCallback>,
    },
    SourceUnavailable,
    FatalError {
        status: LiveSyncStatusDto,
        emitter_status: Option<StatusCallback>,
        clear_cache: bool,
    },
    Cancelled,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_single_sync_cycle(
    shared: &Arc<LiveSyncShared>,
    _paths: &ConfigPaths,
    viewer: &ViewerState,
    _fts: &FtsState,
    target: &WatchedTarget,
    cycle_gen: u64,
    target_req_seq: u64,
    force_check: bool,
) {
    let outcome = execute_sync_cycle_inner(shared, viewer, target, cycle_gen, force_check);

    let mut need_reconfigure = false;
    let mut need_clear_cache = false;
    let mut drop_watcher_now = None;
    let mut emit_status: Option<(LiveSyncStatusDto, StatusCallback)> = None;
    let mut emit_updated: Option<(LiveSyncUpdatedEventDto, UpdatedCallback)> = None;

    {
        let mut rt = shared
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rt.sync_in_flight = false;
        rt.completed_cycles = rt.completed_cycles.saturating_add(1);
        if target_req_seq > rt.completed_sync_seq {
            rt.completed_sync_seq = target_req_seq;
        }

        match outcome {
            SyncCycleOutcome::Committed {
                event,
                status,
                emitter_status,
                emitter_updated,
            } => {
                if let Some(cb) = emitter_updated {
                    emit_updated = Some((event, cb));
                }
                if let Some(cb) = emitter_status {
                    emit_status = Some((status, cb));
                }
            }
            SyncCycleOutcome::NoChanges {
                status,
                emitter_status,
            }
            | SyncCycleOutcome::YieldBusy {
                status,
                emitter_status,
            } => {
                if let (Some(st), Some(cb)) = (status, emitter_status) {
                    emit_status = Some((st, cb));
                }
            }
            SyncCycleOutcome::ConflictRetry {
                status,
                emitter_status,
            } => {
                if let Some(cb) = emitter_status {
                    emit_status = Some((status, cb));
                }
            }
            SyncCycleOutcome::SourceUnavailable => {
                need_reconfigure = true;
                need_clear_cache = true;
            }
            SyncCycleOutcome::FatalError {
                status,
                emitter_status,
                clear_cache,
            } => {
                need_clear_cache = clear_cache;
                drop_watcher_now = rt.watcher.take();
                rt.active_target = None;
                rt.reset_scheduling_for_reconfigure();
                if let Some(cb) = emitter_status {
                    emit_status = Some((status, cb));
                }
            }
            SyncCycleOutcome::Cancelled => {}
        }

        if rt.dirty_during_sync && rt.generation == cycle_gen && rt.status.enabled && !rt.shutdown
        {
            rt.dirty_during_sync = false;
            if rt.pending_first_event_at.is_none() {
                let now = Instant::now();
                rt.pending_first_event_at = Some(now);
                rt.pending_last_event_at = Some(now);
            }
        }
        shared.cv.notify_all();
    }

    drop(drop_watcher_now);
    if need_clear_cache {
        shared
            .session_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
    if let Some((ev, cb)) = emit_updated {
        cb(ev);
    }
    if let Some((st, cb)) = emit_status {
        cb(st);
    }
    if need_reconfigure {
        let mgr = LiveSyncManager {
            shared: Arc::clone(shared),
        };
        let _ = mgr.reconfigure_inner(false);
    }
}

#[allow(clippy::too_many_lines)]
fn execute_sync_cycle_inner(
    shared: &Arc<LiveSyncShared>,
    viewer: &ViewerState,
    target: &WatchedTarget,
    cycle_gen: u64,
    force_check: bool,
) -> SyncCycleOutcome {
    let _seq = LIVE_SYNC_GEN_LOG_SEQ.fetch_add(1, Ordering::Relaxed);
    if is_cycle_stale(shared, cycle_gen) {
        return SyncCycleOutcome::Cancelled;
    }

    if !target.db_storage_dir.is_dir() || fs::read_dir(&target.db_storage_dir).is_err() {
        return SyncCycleOutcome::SourceUnavailable;
    }

    let options = DecryptAccountOptions::for_workspace(
        &target.db_storage_dir,
        &target.workspace_dir,
        &target.account_id,
    );
    let target_db_dir = options.target_db_dir();

    // 若存在崩溃残留 .cfpatch，先通过保活视频流的 LiveSwapGuard 自愈恢复
    if sync::has_pending_wal_patch_files(&target_db_dir) {
        match viewer.try_acquire_live_swap_guard(&target.account_id) {
            Ok(Some(heal_guard)) => {
                if let Err(err) = viewer.recover_wal_patches(&target_db_dir) {
                    drop(heal_guard);
                    return map_sync_error(shared, cycle_gen, err);
                }
                drop(heal_guard);
            }
            Ok(None) => return schedule_busy_yield(shared, cycle_gen),
            Err(err) => return map_sync_error(shared, cycle_gen, err),
        }
    }

    let core_rel_paths = collect_core_rel_paths(&target.db_storage_dir);
    if core_rel_paths.is_empty() {
        return finish_no_changes(shared, cycle_gen, Vec::new());
    }

    // 无密钥只读预检：无核心库变更且无需复核 missing_key_dbs 时免除 DPAPI 解封
    if !force_check {
        let diff = match inspect_account_sync_diff(&options) {
            Ok(d) => d,
            Err(err) => return map_crypto_error(shared, cycle_gen, err),
        };
        let changed_core: BTreeSet<String> = diff
            .changed_dbs
            .into_iter()
            .map(|item| item.relative_path)
            .filter(|rel| is_core_live_sync_db_rel_path(rel))
            .collect();
        let known_missing = shared
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .known_missing_key_dbs
            .clone();
        if changed_core.is_empty() && known_missing.is_empty() {
            return finish_no_changes(shared, cycle_gen, Vec::new());
        }
        if !changed_core.is_empty() && changed_core.is_subset(&known_missing) {
            let missing_vec: Vec<String> = known_missing.into_iter().collect();
            return finish_no_changes(shared, cycle_gen, missing_vec);
        }
    }

    // 置入 Syncing 状态并向前端广播（持锁外 emit）
    emit_syncing_status_if_changed(shared, cycle_gen);

    // 阶段 1：仅持 AccountReadGuard 锁外准备
    let read_guard = match viewer.acquire_read_guard(&target.account_id) {
        Ok(guard) => guard,
        Err(err) if err.code == "ACCOUNT_BUSY" => return schedule_busy_yield(shared, cycle_gen),
        Err(err) => return map_sync_error(shared, cycle_gen, err),
    };

    let loaded = match load_and_verify_vault(
        &target.workspace_dir,
        &target.account_id,
        Some(&target.db_storage_dir),
        &[],
    ) {
        Ok(loaded) => loaded,
        Err(err) => {
            drop(read_guard);
            return map_key_error(shared, cycle_gen, err);
        }
    };

    let mut derived_keys = {
        let mut cache = shared
            .session_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.take_for_target(&target.account_id, &target.workspace_dir, &target.db_storage_dir)
    };

    let prepare_opts = SyncPrepareOptions {
        filter_rel_paths: Some(core_rel_paths),
        allow_missing_keys: true,
    };
    let prepare_res =
        prepare_account_sync(&options, &loaded.key_set, &prepare_opts, Some(&mut derived_keys));
    // 无论准备成功或失败，立刻释放并擦除临时 KeySet 明文副本
    drop(loaded);
    drop(read_guard);

    if is_cycle_stale(shared, cycle_gen) {
        derived_keys.clear();
        drop(prepare_res);
        return SyncCycleOutcome::Cancelled;
    }

    let prepared = match prepare_res {
        Ok(prepared) => {
            let mut cache = shared
                .session_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if is_cycle_stale(shared, cycle_gen) {
                derived_keys.clear();
                drop(prepared);
                return SyncCycleOutcome::Cancelled;
            }
            cache.restore_if_matching(
                &target.account_id,
                &target.workspace_dir,
                &target.db_storage_dir,
                derived_keys,
            );
            prepared
        }
        Err(err) => {
            let mut cache = shared
                .session_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if is_cycle_stale(shared, cycle_gen) {
                derived_keys.clear();
            } else {
                cache.restore_if_matching(
                    &target.account_id,
                    &target.workspace_dir,
                    &target.db_storage_dir,
                    derived_keys,
                );
            }
            return map_crypto_error(shared, cycle_gen, err);
        }
    };

    let missing_key_dbs = prepared.missing_key_dbs.clone();
    if !prepared.has_pending_changes() {
        drop(prepared);
        return finish_no_changes(shared, cycle_gen, missing_key_dbs);
    }

    let fast_patched_count = prepared.wal_fast_patch_count();
    let full_decrypted_count = prepared.full_swap_count();

    // 阶段 2：仅当有待提交变更时获取保活 video_streams 的非侵入 LiveSwapGuard
    let swap_guard = match viewer.try_acquire_live_swap_guard(&target.account_id) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            drop(prepared);
            return schedule_busy_yield(shared, cycle_gen);
        }
        Err(err) => {
            drop(prepared);
            return map_sync_error(shared, cycle_gen, err);
        }
    };

    if is_cycle_stale(shared, cycle_gen) {
        drop(prepared);
        drop(swap_guard);
        return SyncCycleOutcome::Cancelled;
    }

    let commit_res = commit_prepared_account_sync(prepared);
    // LiveSwapGuard 已在获取时排空并关闭旧 ViewerSession（且显式保留 video_streams），此处立即释放写占用
    drop(swap_guard);

    let summary = match commit_res {
        Ok(summary) => summary,
        Err(err) => return map_crypto_error(shared, cycle_gen, err),
    };

    let mut changed_dbs = Vec::new();
    let mut wal_frames_applied = 0_usize;
    let mut contact_changed = false;
    let mut session_changed = false;
    let mut message_changed = false;

    for entry in summary.entries {
        if entry.skipped {
            continue;
        }
        if is_contact_db_rel_path(&entry.relative_path) {
            contact_changed = true;
        }
        if is_session_db_rel_path(&entry.relative_path) {
            session_changed = true;
        }
        if is_message_db_rel_path(&entry.relative_path) {
            message_changed = true;
        }
        wal_frames_applied = wal_frames_applied.saturating_add(entry.wal_frames_applied);
        changed_dbs.push(entry.relative_path);
    }

    let synced_at_unix =
        sync::read_manifest_last_synced_unix(&options.manifest_path()).unwrap_or_else(current_unix_secs);

    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
        return SyncCycleOutcome::Cancelled;
    }

    rt.consecutive_conflict_retries = 0;
    rt.known_missing_key_dbs = missing_key_dbs.iter().cloned().collect();

    if message_changed {
        rt.fts_dirty_generation = rt.fts_dirty_generation.wrapping_add(1);
        rt.fts_due_at = Some(Instant::now() + rt.timing.fts_quiet_window);
        rt.status.fts_pending = true;
    }

    let fts_scheduled = message_changed;
    rt.status.last_synced_unix = Some(synced_at_unix);
    rt.status.last_fast_patched_count = fast_patched_count;
    rt.status.last_full_decrypted_count = full_decrypted_count;
    rt.status.missing_key_dbs.clone_from(&missing_key_dbs);
    rt.status.last_error_code = None;
    rt.status.last_error_message = None;

    if missing_key_dbs.is_empty() {
        rt.status.state = LiveSyncStateKind::Watching;
        "实时同步已就绪，已自动更新最新聊天变更"
            .clone_into(&mut rt.status.status_message);
    } else {
        rt.status.state = LiveSyncStateKind::NeedsRescan;
        rt.status.status_message = format!(
            "已同步已知分片，但发现 {} 个新数据库分片缺少密钥，请重新扫 Key 或更新保险库",
            missing_key_dbs.len()
        );
    }

    let event = LiveSyncUpdatedEventDto {
        account_id: target.account_id.clone(),
        synced_at_unix,
        changed_dbs,
        fast_patched_count,
        full_decrypted_count,
        wal_frames_applied,
        contact_changed,
        session_changed,
        message_changed,
        missing_key_dbs,
        fts_scheduled,
    };

    SyncCycleOutcome::Committed {
        event,
        status: rt.status.clone(),
        emitter_status: rt.status_emitter.clone(),
        emitter_updated: rt.updated_emitter.clone(),
    }
}

fn is_cycle_stale(shared: &Arc<LiveSyncShared>, cycle_gen: u64) -> bool {
    let rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen
}

fn emit_syncing_status_if_changed(shared: &Arc<LiveSyncShared>, cycle_gen: u64) {
    let (status_opt, emitter_opt) = {
        let mut rt = shared
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rt.shutdown
            || !rt.status.enabled
            || rt.generation != cycle_gen
            || rt.status.state == LiveSyncStateKind::Syncing
        {
            (None, None)
        } else {
            rt.status.state = LiveSyncStateKind::Syncing;
            "正在后台增量同步最新聊天记录...".clone_into(&mut rt.status.status_message);
            (Some(rt.status.clone()), rt.status_emitter.clone())
        }
    };
    if let (Some(status), Some(cb)) = (status_opt, emitter_opt) {
        cb(status);
    }
}

fn finish_no_changes(
    shared: &Arc<LiveSyncShared>,
    cycle_gen: u64,
    missing_key_dbs: Vec<String>,
) -> SyncCycleOutcome {
    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
        return SyncCycleOutcome::Cancelled;
    }

    rt.consecutive_conflict_retries = 0;
    rt.known_missing_key_dbs = missing_key_dbs.iter().cloned().collect();
    let prev_state = rt.status.state;
    let prev_missing = rt.status.missing_key_dbs.clone();

    if missing_key_dbs.is_empty() {
        rt.status.state = LiveSyncStateKind::Watching;
        "正在实时监听微信消息变更".clone_into(&mut rt.status.status_message);
        rt.status.missing_key_dbs.clear();
        if rt.status.last_error_code.as_deref() == Some("CRYPTO_ERROR") {
            rt.status.last_error_code = None;
            rt.status.last_error_message = None;
        }
    } else {
        rt.status.state = LiveSyncStateKind::NeedsRescan;
        rt.status.status_message = format!(
            "发现 {} 个新数据库分片缺少密钥，请重新扫 Key 或更新保险库",
            missing_key_dbs.len()
        );
        rt.status.missing_key_dbs = missing_key_dbs;
    }

    let changed = prev_state != rt.status.state || prev_missing != rt.status.missing_key_dbs;
    SyncCycleOutcome::NoChanges {
        status: changed.then(|| rt.status.clone()),
        emitter_status: rt.status_emitter.clone(),
    }
}

fn schedule_busy_yield(shared: &Arc<LiveSyncShared>, cycle_gen: u64) -> SyncCycleOutcome {
    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
        return SyncCycleOutcome::Cancelled;
    }
    rt.busy_yield_at = Some(Instant::now() + rt.timing.busy_yield_delay);
    let was_syncing = rt.status.state == LiveSyncStateKind::Syncing;
    if rt.status.missing_key_dbs.is_empty() {
        rt.status.state = LiveSyncStateKind::Watching;
        "检测到手动同步或缓存任务运行中，实时同步已自动让步延后"
            .clone_into(&mut rt.status.status_message);
    } else {
        rt.status.state = LiveSyncStateKind::NeedsRescan;
    }
    SyncCycleOutcome::YieldBusy {
        status: was_syncing.then(|| rt.status.clone()),
        emitter_status: rt.status_emitter.clone(),
    }
}

fn map_sync_error(
    shared: &Arc<LiveSyncShared>,
    cycle_gen: u64,
    err: AppError,
) -> SyncCycleOutcome {
    if err.code == "ACCOUNT_BUSY" {
        return schedule_busy_yield(shared, cycle_gen);
    }
    let mut rt = shared
        .runtime
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
        return SyncCycleOutcome::Cancelled;
    }
    rt.status.state = LiveSyncStateKind::Error;
    "实时同步执行失败，请检查日志状态或使用「立即全库同步」重试"
        .clone_into(&mut rt.status.status_message);
    rt.status.last_error_code = Some(err.code);
    rt.status.last_error_message = Some(err.message);
    SyncCycleOutcome::FatalError {
        status: rt.status.clone(),
        emitter_status: rt.status_emitter.clone(),
        clear_cache: false,
    }
}

fn map_key_error(
    shared: &Arc<LiveSyncShared>,
    cycle_gen: u64,
    err: KeyError,
) -> SyncCycleOutcome {
    match err {
        KeyError::NoDatabaseFound { .. } => SyncCycleOutcome::SourceUnavailable,
        KeyError::VaultInvalidated { .. } => {
            let app_err = AppError::from(err);
            let mut rt = shared
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
                return SyncCycleOutcome::Cancelled;
            }
            rt.status.state = LiveSyncStateKind::Error;
            "DPAPI 保险库密钥复验失效并已清理，请前往重新扫描或导入密钥"
                .clone_into(&mut rt.status.status_message);
            rt.status.last_error_code = Some(app_err.code);
            rt.status.last_error_message = Some(app_err.message);
            SyncCycleOutcome::FatalError {
                status: rt.status.clone(),
                emitter_status: rt.status_emitter.clone(),
                clear_cache: true,
            }
        }
        other => map_sync_error(shared, cycle_gen, AppError::from(other)),
    }
}

fn map_crypto_error(
    shared: &Arc<LiveSyncShared>,
    cycle_gen: u64,
    err: CryptoError,
) -> SyncCycleOutcome {
    match err {
        CryptoError::SourceModifiedDuringDecrypt { .. } => {
            let mut rt = shared
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
                return SyncCycleOutcome::Cancelled;
            }
            let attempt = rt.consecutive_conflict_retries;
            if attempt < rt.timing.retry_backoffs.len() {
                let delay = rt.timing.retry_backoffs[attempt];
                rt.consecutive_conflict_retries = attempt + 1;
                rt.retry_at = Some(Instant::now() + delay);
                rt.status.state = if rt.status.missing_key_dbs.is_empty() {
                    LiveSyncStateKind::Watching
                } else {
                    LiveSyncStateKind::NeedsRescan
                };
                rt.status.status_message = format!(
                    "检测到微信正在写入源数据库，将在 {}ms 后第 {} 次退避重试",
                    delay.as_millis(),
                    rt.consecutive_conflict_retries
                );
                rt.status.last_error_code = Some("CRYPTO_ERROR".to_owned());
                rt.status.last_error_message =
                    Some("解密准备阶段检测到源库并发写入，正在自动退避重试".to_owned());
            } else {
                rt.consecutive_conflict_retries = 0;
                rt.retry_at = None;
                rt.status.state = if rt.status.missing_key_dbs.is_empty() {
                    LiveSyncStateKind::Watching
                } else {
                    LiveSyncStateKind::NeedsRescan
                };
                "微信持续写入源库，本轮已回落常规监听（既有明文库未受影响）"
                    .clone_into(&mut rt.status.status_message);
                rt.status.last_error_code = Some("SOURCE_MODIFIED_RETRY_EXHAUSTED".to_owned());
                rt.status.last_error_message = Some(
                    "连续多次检测到微信并发写入，已暂缓本轮刷新并保留既有明文库".to_owned(),
                );
            }
            SyncCycleOutcome::ConflictRetry {
                status: rt.status.clone(),
                emitter_status: rt.status_emitter.clone(),
            }
        }
        CryptoError::Io { .. } => SyncCycleOutcome::SourceUnavailable,
        other => map_sync_error(shared, cycle_gen, AppError::from(other)),
    }
}

fn spawn_delayed_fts_task(
    shared: &Arc<LiveSyncShared>,
    paths: ConfigPaths,
    viewer: ViewerState,
    fts: FtsState,
    account_id: String,
    cycle_gen: u64,
    started_fts_gen: u64,
) {
    let prev_handle = shared
        .fts_handle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(handle) = prev_handle {
        let _ = handle.join();
    }

    let shared_bg = Arc::clone(shared);
    let spawn_res = thread::Builder::new()
        .name("chatfolio-live-fts".to_owned())
        .spawn(move || {
            let input = SyncFtsIndexInput {
                account_id: Some(account_id.clone()),
                rebuild: false,
                batch_size: None,
            };
            let result = fts::sync_fts_index_with_paths(&paths, &viewer, &fts, &input, None);

            let (status_to_emit, emitter_opt) = {
                let mut rt = shared_bg
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                rt.fts_in_flight = false;
                rt.fts_in_flight_account = None;

                if rt.shutdown || !rt.status.enabled || rt.generation != cycle_gen {
                    shared_bg.cv.notify_all();
                    (None, None)
                } else {
                    match result {
                        Ok(summary) => {
                            if summary.cancelled || rt.fts_dirty_generation != started_fts_gen {
                                rt.status.fts_pending = true;
                                rt.fts_due_at = Some(Instant::now() + rt.timing.fts_quiet_window);
                            } else {
                                rt.status.fts_pending = false;
                                rt.fts_due_at = None;
                                rt.fts_last_completed_at = Some(Instant::now());
                            }
                            shared_bg.cv.notify_all();
                            (Some(rt.status.clone()), rt.status_emitter.clone())
                        }
                        Err(err)
                            if err.code == "FTS_INDEX_BUSY" || err.code == "ACCOUNT_BUSY" =>
                        {
                            rt.status.fts_pending = true;
                            rt.fts_due_at = Some(Instant::now() + rt.timing.fts_busy_retry_delay);
                            shared_bg.cv.notify_all();
                            (None, None)
                        }
                        Err(_) => {
                            rt.status.fts_pending = false;
                            rt.fts_due_at = None;
                            shared_bg.cv.notify_all();
                            (Some(rt.status.clone()), rt.status_emitter.clone())
                        }
                    }
                }
            };

            if let (Some(status), Some(cb)) = (status_to_emit, emitter_opt) {
                cb(status);
            }
        });

    if let Ok(handle) = spawn_res {
        let mut slot = shared
            .fts_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(handle);
    } else {
        let mut rt = shared
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rt.fts_in_flight = false;
        rt.fts_in_flight_account = None;
        rt.fts_due_at = Some(Instant::now() + rt.timing.fts_busy_retry_delay);
        shared.cv.notify_all();
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[allow(dead_code)]
fn _assert_live_sync_types_send_sync()
where
    LiveSyncManager: Send + Sync,
    LiveSyncStatusDto: Send + Sync,
    LiveSyncUpdatedEventDto: Send + Sync,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::io::Write as _;

    use chatfolio_core_crypto::test_support::{
        SyntheticWalFrame, build_encrypted_wal, build_plaintext_sqlite_with_reserve,
        write_synthetic_encrypted_db,
    };
    use chatfolio_core_crypto::{KeyHex, SALT_SIZE, SQLCIPHER4_PAGE_SIZE, wal_path_for};
    use chatfolio_core_db::PlaintextImportOptions;
    use chatfolio_core_key::{KeySet, VaultMetadata, save_verified_vault};
    use tempfile::TempDir;

    use crate::config::GlobalConfig;
    use crate::fts::{FtsSortByDto, SearchFtsMessagesInput};
    use crate::setup::{
        RunInitialDecryptInput, run_initial_decrypt_with_paths_and_viewer_and_fts,
        switch_active_account_with_paths_and_viewer,
    };

    const SYNTHETIC_HEX_A: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
    const SYNTHETIC_HEX_B: &str =
        "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";
    const TEST_SALT: [u8; SALT_SIZE] = [0x4b_u8; SALT_SIZE];

    struct LiveSyncShutdownGuard(LiveSyncManager);

    impl Drop for LiveSyncShutdownGuard {
        fn drop(&mut self) {
            self.0.shutdown();
        }
    }

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn test_paths_for(root: &Path) -> ConfigPaths {
        ConfigPaths {
            app_data_dir: root.join("ChatFolio"),
            default_workspace_dir: root.join("workspace"),
        }
    }

    fn fast_test_timing() -> LiveSyncTimingConfig {
        LiveSyncTimingConfig {
            debounce: Duration::from_millis(120),
            max_debounce_wait: Duration::from_millis(350),
            fallback_poll_interval: Duration::from_millis(350),
            fts_quiet_window: Duration::from_millis(140),
            fts_cooldown: Duration::from_millis(40),
            fts_busy_retry_delay: Duration::from_millis(40),
            busy_yield_delay: Duration::from_millis(30),
            retry_backoffs: vec![
                Duration::from_millis(30),
                Duration::from_millis(50),
                Duration::from_millis(80),
            ],
        }
    }

    #[allow(clippy::many_single_char_names, clippy::unreadable_literal)]
    fn compute_md5_hex_for_test(input: &str) -> String {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
            0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
            0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
            0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
            0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
            0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
            0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
            0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
            0xeb86d391,
        ];
        let mut msg = input.as_bytes().to_vec();
        let bit_len = (msg.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_le_bytes());

        let (mut a0, mut b0, mut c0, mut d0) = (
            0x6745_2301_u32,
            0xefcd_ab89_u32,
            0x98ba_dcfe_u32,
            0x1032_5476_u32,
        );
        let (chunks, _) = msg.as_chunks::<64>();
        for chunk in chunks {
            let mut m = [0_u32; 16];
            for (idx, word) in m.iter_mut().enumerate() {
                let off = idx * 4;
                *word = u32::from_le_bytes([
                    chunk[off],
                    chunk[off + 1],
                    chunk[off + 2],
                    chunk[off + 3],
                ]);
            }
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for round in 0..64 {
                let (f, g) = match round {
                    0..=15 => ((b & c) | ((!b) & d), round),
                    16..=31 => ((d & b) | ((!d) & c), (5 * round + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * round + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * round) % 16),
                };
                let temp = d;
                d = c;
                c = b;
                b = b.wrapping_add(
                    a.wrapping_add(f)
                        .wrapping_add(K[round])
                        .wrapping_add(m[g])
                        .rotate_left(S[round]),
                );
                a = temp;
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }
        let mut out = String::with_capacity(32);
        for val in [a0, b0, c0, d0] {
            for byte in val.to_le_bytes() {
                let _ = write!(out, "{byte:02x}");
            }
        }
        out
    }

    fn build_msg_wal_frames(
        scratch: &Path,
        name: &str,
        rows_sql: &str,
    ) -> Vec<SyntheticWalFrame> {
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let sql = format!(
            "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
             CREATE TABLE {msg_table}(
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER NOT NULL,
                local_type INTEGER NOT NULL,
                sort_seq INTEGER NOT NULL,
                real_sender_id INTEGER NOT NULL,
                create_time INTEGER NOT NULL,
                status INTEGER DEFAULT 2,
                message_content TEXT NOT NULL,
                compress_content BLOB
             );
             {rows_sql}"
        );
        let plain = must_ok(
            build_plaintext_sqlite_with_reserve(scratch, name, &[&sql]),
            "构造消息 WAL 明文页",
        );
        let (chunks, _) = plain.as_chunks::<SQLCIPHER4_PAGE_SIZE>();
        let total_pages = u32::try_from(chunks.len()).unwrap_or(1);
        chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, chunk)| {
                let pgno = u32::try_from(idx + 1).ok()?;
                Some(SyntheticWalFrame {
                    pgno,
                    db_size: if pgno == total_pages { total_pages } else { 0 },
                    plain_page: chunk.to_vec(),
                })
            })
            .collect()
    }

    struct PassphraseWalAppendCtx<'a> {
        scratch: &'a Path,
        key: KeyHex,
        db_salt: [u8; SALT_SIZE],
        wal_salts: (u32, u32),
        wal_path: PathBuf,
        frames: Vec<SyntheticWalFrame>,
        wal_bytes: Vec<u8>,
    }

    impl<'a> PassphraseWalAppendCtx<'a> {
        fn init(
            scratch: &'a Path,
            key: KeyHex,
            db_salt: [u8; SALT_SIZE],
            wal_salts: (u32, u32),
            wal_path: PathBuf,
            init_name: &str,
            init_rows_sql: &str,
        ) -> Self {
            let frames = build_msg_wal_frames(scratch, init_name, init_rows_sql);
            let wal_bytes = must_ok(
                build_encrypted_wal(&key, &db_salt, wal_salts, 1, false, &frames),
                "生成初始加密 WAL",
            );
            must_ok(fs::write(&wal_path, &wal_bytes), "写入初始 -wal");
            Self {
                scratch,
                key,
                db_salt,
                wal_salts,
                wal_path,
                frames,
                wal_bytes,
            }
        }

        fn prepare_append(&mut self, tmp_name: &str, rows_sql: &str) -> Vec<u8> {
            let tx = build_msg_wal_frames(self.scratch, tmp_name, rows_sql);
            self.frames.extend(tx);
            let next_wal = must_ok(
                build_encrypted_wal(
                    &self.key,
                    &self.db_salt,
                    self.wal_salts,
                    1,
                    false,
                    &self.frames,
                ),
                "续算追加加密 WAL",
            );
            let delta = next_wal[self.wal_bytes.len()..].to_vec();
            self.wal_bytes = next_wal;
            delta
        }

        fn write_prepared_append(&self, delta: &[u8]) {
            let mut file = must_ok(
                fs::OpenOptions::new().append(true).open(&self.wal_path),
                "以追加模式打开源 -wal",
            );
            must_ok(
                file.write_all(delta),
                "仅在源 -wal 末尾追加新事务帧",
            );
        }

        fn append(&mut self, tmp_name: &str, rows_sql: &str) {
            let delta = self.prepare_append(tmp_name, rows_sql);
            self.write_prepared_append(&delta);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn setup_live_account_fixture(
        root: &Path,
        account_id: &str,
        source_kind: AccountSourceKind,
        per_db_only: bool,
    ) -> (ConfigPaths, PathBuf, PathBuf) {
        let paths = test_paths_for(root);
        let workspace_dir = paths.default_workspace_dir.clone();
        let cfg = GlobalConfig {
            workspace_dir: workspace_dir.to_string_lossy().into_owned(),
            active_account_id: Some(account_id.to_owned()),
            live_sync_enabled: true,
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "保存测试 GlobalConfig",
        );

        let db_storage = root.join("source_wechat").join(account_id).join("db_storage");
        let contact_dir = db_storage.join("contact");
        let session_dir = db_storage.join("session");
        let msg_dir = db_storage.join("message");
        must_ok(fs::create_dir_all(&contact_dir), "创建 contact 目录");
        must_ok(fs::create_dir_all(&session_dir), "创建 session 目录");
        must_ok(fs::create_dir_all(&msg_dir), "创建 message 目录");

        let scratch = root.join(format!("_scratch_{account_id}"));
        must_ok(fs::create_dir_all(&scratch), "创建临时构建目录");

        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析测试密钥");

        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &contact_dir.join("contact.db"),
                &key,
                TEST_SALT,
                &[
                    "CREATE TABLE contact(
                        id INTEGER PRIMARY KEY,
                        username TEXT NOT NULL,
                        alias TEXT DEFAULT '',
                        remark TEXT DEFAULT '',
                        nick_name TEXT DEFAULT '',
                        local_type INTEGER DEFAULT 1
                    );
                    INSERT INTO contact(username, remark, nick_name)
                    VALUES ('wxid_synthetic_bob', '合成好友Bob', 'Bob');",
                ],
            ),
            "写入加密 contact.db",
        );

        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &session_dir.join("session.db"),
                &key,
                TEST_SALT,
                &[
                    "CREATE TABLE SessionTable(
                        username TEXT PRIMARY KEY,
                        type INTEGER DEFAULT 0,
                        unread_count INTEGER DEFAULT 0,
                        summary TEXT DEFAULT '',
                        last_timestamp INTEGER DEFAULT 0,
                        sort_timestamp INTEGER DEFAULT 0
                    );
                    INSERT INTO SessionTable(username, summary, last_timestamp, sort_timestamp)
                    VALUES ('wxid_synthetic_bob', '初始消息Alpha', 1700000100, 1700000100);",
                ],
            ),
            "写入加密 session.db",
        );

        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let create_msg_sql = format!(
            "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
             CREATE TABLE {msg_table}(
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER NOT NULL,
                local_type INTEGER NOT NULL,
                sort_seq INTEGER NOT NULL,
                real_sender_id INTEGER NOT NULL,
                create_time INTEGER NOT NULL,
                status INTEGER DEFAULT 2,
                message_content TEXT NOT NULL,
                compress_content BLOB
             );
             INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
             VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha');"
        );
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &msg_dir.join("message_0.db"),
                &key,
                TEST_SALT,
                &[&create_msg_sql],
            ),
            "写入加密 message_0.db",
        );
        let _ = fs::remove_dir_all(&scratch);

        let meta = VaultMetadata::new(
            account_id,
            account_id,
            source_kind,
            db_storage.to_string_lossy().as_ref(),
        );
        let ks = if per_db_only {
            let mut db_keys = BTreeMap::new();
            db_keys.insert("contact/contact.db".to_owned(), key.clone());
            db_keys.insert("session/session.db".to_owned(), key.clone());
            db_keys.insert("message/message_0.db".to_owned(), key);
            KeySet {
                master_key: None,
                db_keys,
                v2_media_key: None,
                emoticon_key: None,
            }
        } else {
            KeySet::with_master_key(key)
        };
        must_ok(
            save_verified_vault(&workspace_dir, &meta, &ks, &[]),
            "保存测试 vault.dpapi",
        );

        (paths, workspace_dir, db_storage)
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(15));
        }
        pred()
    }

    #[test]
    fn core_db_filter_includes_only_chat_core_shards_and_wal() {
        assert!(is_core_live_sync_db_rel_path("session/session.db"));
        assert!(is_core_live_sync_db_rel_path("contact/contact.db"));
        assert!(is_core_live_sync_db_rel_path("hardlink/hardlink.db"));
        assert!(is_core_live_sync_db_rel_path("message/message_0.db"));
        assert!(is_core_live_sync_db_rel_path("message/message_12.db"));
        assert!(is_core_live_sync_db_rel_path("media/media_0.db"));

        assert!(!is_core_live_sync_db_rel_path("message/message_fts.db"));
        assert!(!is_core_live_sync_db_rel_path("message/message_resource.db"));
        assert!(!is_core_live_sync_db_rel_path("head_image/head_image.db"));
        assert!(!is_core_live_sync_db_rel_path("emoticon/emoticon.db"));
        assert!(!is_core_live_sync_db_rel_path("favorite/favorite.db"));

        let root = PathBuf::from(r"C:\Synthetic\acct\db_storage");
        let roots = vec![normalize_path_for_prefix_strip(&root)];
        assert!(is_watched_db_storage_event_path(
            &roots,
            &root.join("message").join("message_0.db-wal")
        ));
        assert!(is_watched_db_storage_event_path(
            &roots,
            &root.join("session").join("session.db")
        ));
        assert!(!is_watched_db_storage_event_path(
            &roots,
            &root.join("message").join("message_fts.db-wal")
        ));
        assert!(!is_watched_db_storage_event_path(
            &roots,
            &root.join("message").join("message_0.db-shm")
        ));
        assert!(!is_watched_db_storage_event_path(
            &roots,
            &root.join("head_image").join("head_image.db")
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn eligibility_state_machine_covers_all_account_kinds_and_overlap() {
        let temp = must_ok(TempDir::new(), "创建临时目录");

        // 1. LocalProcess -> Eligible (Watching)
        let (paths, workspace_dir, db_storage) = setup_live_account_fixture(
            &temp.path().join("local"),
            "wxid_synthetic_local",
            AccountSourceKind::LocalProcess,
            false,
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&paths),
            LiveSyncEligibility::Eligible {
                source_kind: AccountSourceKind::LocalProcess,
                ..
            }
        ));

        // 2. ManualImport / ExternalProvider -> Eligible (Watching)
        let manual_meta = VaultMetadata::new(
            "wxid_synthetic_local",
            "wxid_synthetic_local",
            AccountSourceKind::ManualImport,
            db_storage.to_string_lossy().as_ref(),
        );
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key");
        must_ok(
            save_verified_vault(
                &workspace_dir,
                &manual_meta,
                &KeySet::with_master_key(key.clone()),
                &[],
            ),
            "save manual_import vault",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&paths),
            LiveSyncEligibility::Eligible {
                source_kind: AccountSourceKind::ManualImport,
                ..
            }
        ));

        let ext_meta = VaultMetadata::new(
            "wxid_synthetic_local",
            "wxid_synthetic_local",
            AccountSourceKind::ExternalProvider,
            db_storage.to_string_lossy().as_ref(),
        );
        must_ok(
            save_verified_vault(
                &workspace_dir,
                &ext_meta,
                &KeySet::with_master_key(key.clone()),
                &[],
            ),
            "save external_provider vault",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&paths),
            LiveSyncEligibility::Eligible {
                source_kind: AccountSourceKind::ExternalProvider,
                ..
            }
        ));

        // 3. live_sync_enabled = false -> Paused
        must_ok(
            config::update_live_sync_enabled_with_paths(&paths, false),
            "disable live sync",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&paths),
            LiveSyncEligibility::Ineligible {
                enabled: false,
                state: LiveSyncStateKind::Paused,
                ..
            }
        ));
        must_ok(
            config::update_live_sync_enabled_with_paths(&paths, true),
            "re-enable live sync",
        );

        // 4. OfflineDirectory -> UnsupportedSource
        let offline_meta = VaultMetadata::new(
            "wxid_synthetic_local",
            "wxid_synthetic_local",
            AccountSourceKind::OfflineDirectory,
            db_storage.to_string_lossy().as_ref(),
        );
        must_ok(
            save_verified_vault(
                &workspace_dir,
                &offline_meta,
                &KeySet::with_master_key(key),
                &[],
            ),
            "save offline vault",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&paths),
            LiveSyncEligibility::Ineligible {
                state: LiveSyncStateKind::UnsupportedSource,
                ..
            }
        ));

        // 5. plaintext_import (no vault.dpapi) -> UnsupportedSource
        let pt_root = temp.path().join("plaintext");
        let pt_paths = test_paths_for(&pt_root);
        let pt_ws = pt_paths.default_workspace_dir.clone();
        let pt_src = pt_root.join("plain_export");
        must_ok(fs::create_dir_all(&pt_src), "mkdir plain_export");
        let _ = must_ok(
            build_plaintext_sqlite_with_reserve(
                &pt_src,
                "contact.db",
                &["CREATE TABLE contact(id INTEGER PRIMARY KEY, username TEXT);"],
            ),
            "write plain contact.db",
        );
        must_ok(
            chatfolio_core_db::import_plaintext_db_dir(&PlaintextImportOptions {
                workspace_dir: &pt_ws,
                account_id: "wxid_synthetic_plain",
                wxid: "wxid_synthetic_plain",
                source_db_dir: &pt_src,
                source_account_dir: None,
                force_overwrite: false,
            }),
            "import plaintext db",
        );
        must_ok(
            config::save_global_config_with_paths(
                &pt_paths,
                GlobalConfig {
                    workspace_dir: pt_ws.to_string_lossy().into_owned(),
                    active_account_id: Some("wxid_synthetic_plain".to_owned()),
                    live_sync_enabled: true,
                    ..GlobalConfig::default()
                },
            ),
            "save plaintext global config",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&pt_paths),
            LiveSyncEligibility::Ineligible {
                state: LiveSyncStateKind::UnsupportedSource,
                ..
            }
        ));

        // 6. Missing db_storage -> SourceUnavailable
        let (src_paths, src_ws, src_db) = setup_live_account_fixture(
            &temp.path().join("missing_src"),
            "wxid_synthetic_missing_src",
            AccountSourceKind::LocalProcess,
            false,
        );
        let moved = temp.path().join("missing_src").join("detached_storage");
        must_ok(fs::rename(&src_db, &moved), "move db_storage away");
        assert!(matches!(
            evaluate_live_sync_eligibility(&src_paths),
            LiveSyncEligibility::Ineligible {
                state: LiveSyncStateKind::SourceUnavailable,
                ..
            }
        ));

        // 7. Workspace overlap -> SourceUnavailable with WORKSPACE_OVERLAP
        let nested_ws = moved.join("nested_ws");
        must_ok(fs::create_dir_all(&nested_ws), "mkdir overlap candidate");
        let overlap_meta = VaultMetadata::new(
            "wxid_synthetic_missing_src",
            "wxid_synthetic_missing_src",
            AccountSourceKind::LocalProcess,
            moved.to_string_lossy().as_ref(),
        );
        let key_ov = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key");
        must_ok(
            save_verified_vault(&src_ws, &overlap_meta, &KeySet::with_master_key(key_ov), &[]),
            "restore vault pointing to moved",
        );
        // 用内部 subdir 测试 ensure_no_workspace_overlap 拦截
        let sub_db = src_ws.join("accounts").join("fake_db_storage");
        must_ok(fs::create_dir_all(&sub_db), "mkdir sub_db");
        must_ok(
            write_synthetic_encrypted_db(
                &temp.path().join("missing_src"),
                &sub_db.join("contact.db"),
                &must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key"),
                TEST_SALT,
                &["CREATE TABLE contact(id INTEGER PRIMARY KEY);"],
            ),
            "write overlap contact.db",
        );
        let bad_meta = VaultMetadata::new(
            "wxid_synthetic_missing_src",
            "wxid_synthetic_missing_src",
            AccountSourceKind::LocalProcess,
            sub_db.to_string_lossy().as_ref(),
        );
        must_ok(
            save_verified_vault(
                &src_ws,
                &bad_meta,
                &KeySet::with_master_key(must_ok(
                    KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A),
                    "key",
                )),
                &[],
            ),
            "save overlapping vault",
        );
        assert!(matches!(
            evaluate_live_sync_eligibility(&src_paths),
            LiveSyncEligibility::Ineligible {
                state: LiveSyncStateKind::SourceUnavailable,
                last_error_code: Some(ref code),
                ..
            } if code == "WORKSPACE_OVERLAP"
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn debounce_coalesces_burst_writes_and_backoff_recovers_from_source_modified_during_decrypt() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_debounce";
        let (paths, workspace_dir, db_storage) = setup_live_account_fixture(
            temp.path(),
            account_id,
            AccountSourceKind::LocalProcess,
            false,
        );
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. 先初始化一次解密与 -wal 追加上下文
        let wal_scratch = temp.path().join("wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "mkdir wal_scratch");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key.clone(),
            TEST_SALT,
            (0x1111_2222, 0x3333_4444),
            wal_path_for(&msg_src),
            "tx_init.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha');"
            ),
        );

        must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "首次解密",
        );

        let updated_events = Arc::new(Mutex::new(Vec::<LiveSyncUpdatedEventDto>::new()));
        let status_events = Arc::new(Mutex::new(Vec::<LiveSyncStatusDto>::new()));
        let updated_cb_vec = Arc::clone(&updated_events);
        let status_cb_vec = Arc::clone(&status_events);

        let mgr = LiveSyncManager::with_timing(fast_test_timing());
        let _shutdown_guard = LiveSyncShutdownGuard(mgr.clone());
        mgr.start_with_paths_and_callbacks(
            paths.clone(),
            viewer.clone(),
            fts,
            Some(Arc::new(move |dto| {
                status_cb_vec
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(dto);
            })),
            Some(Arc::new(move |dto| {
                updated_cb_vec
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(dto);
            })),
        );

        // 等待初始无变更检查完成，避免冷启动 PBKDF2 与连发写入重叠
        assert!(
            wait_until(Duration::from_secs(3), || mgr.completed_cycle_count() >= 1),
            "初始检测周期应完成"
        );
        let base_count = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();

        // 2. 预先算好 3 组加密 WAL 增量字节再在 ~20ms 内连发写入，远小于 120ms debounce，验证合并同步且 3 条新消息全部上屏
        let delta1 = wal_ctx.prepare_append(
            "tx_b1.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '连发消息Burst1');"
            ),
        );
        let delta2 = wal_ctx.prepare_append(
            "tx_b2.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '连发消息Burst1'),
                   (3, 1003, 1, 1700000300, 1, 1700000300, '连发消息Burst2');"
            ),
        );
        let delta3 = wal_ctx.prepare_append(
            "tx_b3.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '连发消息Burst1'),
                   (3, 1003, 1, 1700000300, 1, 1700000300, '连发消息Burst2'),
                   (4, 1004, 1, 1700000400, 1, 1700000400, '连发消息Burst3');"
            ),
        );
        wal_ctx.write_prepared_append(&delta1);
        thread::sleep(Duration::from_millis(10));
        wal_ctx.write_prepared_append(&delta2);
        thread::sleep(Duration::from_millis(10));
        wal_ctx.write_prepared_append(&delta3);

        assert!(
            wait_until(Duration::from_secs(3), || {
                updated_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .len()
                    > base_count
            }),
            "连发写入经防抖后应触发 sync:live-updated, status={:?}, events={:?}",
            mgr.get_status(),
            status_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        );
        thread::sleep(Duration::from_millis(100));
        let after_burst_len = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(after_burst_len, base_count + 1, "连发写入应被防抖合并为单次提交");

        let msgs_after_burst = must_ok(
            viewer::get_session_messages_with_paths(
                &paths,
                &viewer,
                &viewer::GetSessionMessagesInput {
                    session_id: "wxid_synthetic_bob".to_owned(),
                    before: None,
                    limit: 20,
                },
            ),
            "读取连发后消息",
        );
        assert!(msgs_after_burst.messages.iter().any(|m| m.text.contains("Burst3")));

        // 3. 确定性制造 SourceModifiedDuringDecrypt：持住 AccountReadGuard 等待 try_acquire_live_swap_guard，
        // 在放行前换盐写 -wal 触发冲突，验证指数退避自动重试并在下一轮恢复落盘
        let target_msg_db = workspace_dir
            .join("accounts")
            .join(account_id)
            .join("db")
            .join("message")
            .join("message_0.db");
        let before_conflict_bytes = must_ok(fs::read(&target_msg_db), "快照冲突前明文库");

        let read_guard = must_ok(viewer.acquire_read_guard(account_id), "模拟前台在途浏览读");
        let conflict_frames = build_msg_wal_frames(
            &wal_scratch,
            "tx_conflict1.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '连发消息Burst1'),
                   (3, 1003, 1, 1700000300, 1, 1700000300, '连发消息Burst2'),
                   (4, 1004, 1, 1700000400, 1, 1700000400, '连发消息Burst3'),
                   (5, 1005, 1, 1700000500, 1, 1700000500, '退避恢复消息RetryOK');"
            ),
        );
        let wal_first = must_ok(
            build_encrypted_wal(
                &key,
                &TEST_SALT,
                (0xaaaa_0001, 0xbbbb_0002),
                2,
                false,
                &conflict_frames,
            ),
            "写入第一版换盐 WAL",
        );
        must_ok(fs::write(wal_path_for(&msg_src), &wal_first), "写入第一版 WAL");

        assert!(
            wait_until(Duration::from_secs(3), || viewer.is_account_busy(account_id)),
            "实时同步应在 prepare 后进入 try_acquire_live_swap_guard 等待读者归零"
        );

        // 在提交前换盐追加改写源 -wal，必定命中 SourceModifiedDuringDecrypt
        let mut wal_resalt = must_ok(
            build_encrypted_wal(
                &key,
                &TEST_SALT,
                (0xcccc_0003, 0xdddd_0004),
                3,
                false,
                &conflict_frames,
            ),
            "生成换盐竞争 WAL",
        );
        wal_resalt.extend_from_slice(&[0_u8; 64]);
        must_ok(fs::write(wal_path_for(&msg_src), &wal_resalt), "在提交窗口换盐改写 -wal");
        drop(read_guard);

        assert!(
            wait_until(Duration::from_secs(3), || {
                status_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|s| s.last_error_code.as_deref() == Some("CRYPTO_ERROR"))
            }),
            "应观测到 SourceModifiedDuringDecrypt 触发的退避重试状态"
        );

        // 冲突轮次不得损坏原有明文库；随后自动退避重试将第二版 WAL 完整同步上屏
        let saw_recovered = wait_until(Duration::from_secs(4), || {
            updated_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
                > after_burst_len
        });
        assert!(saw_recovered, "退避重试应自动完成并发后增量落盘");
        assert_ne!(
            must_ok(fs::read(&target_msg_db), "读取重试恢复后明文库"),
            before_conflict_bytes
        );

        let msgs_recovered = must_ok(
            viewer::get_session_messages_with_paths(
                &paths,
                &viewer,
                &viewer::GetSessionMessagesInput {
                    session_id: "wxid_synthetic_bob".to_owned(),
                    before: None,
                    limit: 20,
                },
            ),
            "读取退避恢复后消息",
        );
        assert!(
            msgs_recovered
                .messages
                .iter()
                .any(|m| m.text.contains("RetryOK"))
        );
        assert_eq!(mgr.get_status().state, LiveSyncStateKind::Watching);
        assert_eq!(mgr.get_status().last_error_code, None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn per_db_missing_key_shard_triggers_needs_rescan_while_updating_known_shards() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_perdb";
        let (paths, workspace_dir, db_storage) = setup_live_account_fixture(
            temp.path(),
            account_id,
            AccountSourceKind::LocalProcess,
            true,
        );
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        let wal_scratch = temp.path().join("perdb_wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "mkdir perdb_wal_scratch");
        let key_a = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key A");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key_a.clone(),
            TEST_SALT,
            (0x2121_3131, 0x4141_5151),
            wal_path_for(&msg_src),
            "tx_perdb_init.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha');"
            ),
        );

        must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "首次解密 Per-DB 账号",
        );

        let updated_events = Arc::new(Mutex::new(Vec::<LiveSyncUpdatedEventDto>::new()));
        let updated_cb_vec = Arc::clone(&updated_events);
        let mgr = LiveSyncManager::with_timing(fast_test_timing());
        let _shutdown_guard = LiveSyncShutdownGuard(mgr.clone());
        mgr.start_with_paths_and_callbacks(
            paths.clone(),
            viewer.clone(),
            fts,
            None,
            Some(Arc::new(move |dto| {
                updated_cb_vec
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(dto);
            })),
        );

        assert!(
            wait_until(Duration::from_secs(3), || mgr.completed_cycle_count() >= 1),
            "Per-DB 初始检测周期应完成"
        );
        let base_len = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();

        // 在 message_0.db-wal 写入新消息，同时放入一个未在 db_keys 注册的新分片 message_2.db
        let key_b = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_B), "key B");
        let new_shard_scratch = temp.path().join("new_shard_scratch");
        must_ok(fs::create_dir_all(&new_shard_scratch), "mkdir new shard scratch");
        must_ok(
            write_synthetic_encrypted_db(
                &new_shard_scratch,
                &db_storage.join("message").join("message_2.db"),
                &key_b,
                TEST_SALT,
                &[&format!(
                    "CREATE TABLE Name2Id(rowid INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
                     INSERT INTO Name2Id(rowid, user_name) VALUES (1, 'wxid_synthetic_bob');
                     CREATE TABLE {msg_table}(
                        local_id INTEGER PRIMARY KEY,
                        server_id INTEGER NOT NULL,
                        local_type INTEGER NOT NULL,
                        sort_seq INTEGER NOT NULL,
                        real_sender_id INTEGER NOT NULL,
                        create_time INTEGER NOT NULL,
                        status INTEGER DEFAULT 2,
                        message_content TEXT NOT NULL,
                        compress_content BLOB
                     );
                     INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                     VALUES (10, 2001, 1, 1700000900, 1, 1700000900, '新分片消息Shard2');"
                )],
            ),
            "写入未扫密钥的 message_2.db",
        );

        wal_ctx.append(
            "tx_perdb_known.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '已知分片照常更新KnownShard1');"
            ),
        );

        assert!(
            wait_until(Duration::from_secs(3), || {
                updated_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .len()
                    > base_len
            }),
            "已知分片 message_0.db 必须正常提交并推送 sync:live-updated"
        );

        let last_event = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
            .unwrap_or_else(|| panic!("应存在 sync:live-updated 事件"));
        assert_eq!(last_event.changed_dbs, vec!["message/message_0.db".to_owned()]);
        assert_eq!(
            last_event.missing_key_dbs,
            vec!["message/message_2.db".to_owned()],
            "last_event={last_event:?}, core_paths={:?}, status={:?}",
            collect_core_rel_paths(&db_storage),
            mgr.get_status()
        );

        let status = mgr.get_status();
        assert_eq!(status.state, LiveSyncStateKind::NeedsRescan);
        assert_eq!(status.missing_key_dbs, vec!["message/message_2.db".to_owned()]);

        let msgs = must_ok(
            viewer::get_session_messages_with_paths(
                &paths,
                &viewer,
                &viewer::GetSessionMessagesInput {
                    session_id: "wxid_synthetic_bob".to_owned(),
                    before: None,
                    limit: 20,
                },
            ),
            "已知分片新消息应已可读",
        );
        assert!(msgs.messages.iter().any(|m| m.text.contains("KnownShard1")));

        // 补齐 message_2.db 密钥并 trigger_now 后，自动解除 needs_rescan 并解密新分片
        let mut db_keys = BTreeMap::new();
        db_keys.insert("contact/contact.db".to_owned(), key_a.clone());
        db_keys.insert("session/session.db".to_owned(), key_a.clone());
        db_keys.insert("message/message_0.db".to_owned(), key_a);
        db_keys.insert("message/message_2.db".to_owned(), key_b);
        let updated_ks = KeySet {
            master_key: None,
            db_keys,
            v2_media_key: None,
            emoticon_key: None,
        };
        let meta = VaultMetadata::new(
            account_id,
            account_id,
            AccountSourceKind::LocalProcess,
            db_storage.to_string_lossy().as_ref(),
        );
        must_ok(
            save_verified_vault(&workspace_dir, &meta, &updated_ks, &[]),
            "更新补齐 message_2.db 密钥",
        );

        let after_trigger = must_ok(mgr.trigger_now(), "补齐密钥后立即触发实时同步");
        assert_eq!(after_trigger.state, LiveSyncStateKind::Watching);
        assert_eq!(after_trigger.missing_key_dbs, Vec::<String>::new());

        let msgs_with_shard2 = must_ok(
            viewer::get_session_messages_with_paths(
                &paths,
                &viewer,
                &viewer::GetSessionMessagesInput {
                    session_id: "wxid_synthetic_bob".to_owned(),
                    before: None,
                    limit: 20,
                },
            ),
            "补齐密钥后新分片消息应已可读",
        );
        assert!(
            msgs_with_shard2
                .messages
                .iter()
                .any(|m| m.text.contains("Shard2"))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn delayed_fts_catchup_respects_quiet_window_and_defers_on_busy() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let account_id = "wxid_synthetic_fts_delay";
        let (paths, _workspace_dir, db_storage) = setup_live_account_fixture(
            temp.path(),
            account_id,
            AccountSourceKind::LocalProcess,
            false,
        );
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        let wal_scratch = temp.path().join("fts_wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "mkdir fts_wal_scratch");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key,
            TEST_SALT,
            (0x5555_6666, 0x7777_8888),
            wal_path_for(&msg_src),
            "tx_fts_init.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha');"
            ),
        );

        must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: account_id.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "首次解密",
        );
        must_ok(
            fts::sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "建立初始 FTS 索引",
        );

        let updated_events = Arc::new(Mutex::new(Vec::<LiveSyncUpdatedEventDto>::new()));
        let updated_cb_vec = Arc::clone(&updated_events);
        let mgr = LiveSyncManager::with_timing(fast_test_timing());
        let _shutdown_guard = LiveSyncShutdownGuard(mgr.clone());
        mgr.start_with_paths_and_callbacks(
            paths.clone(),
            viewer.clone(),
            fts.clone(),
            None,
            Some(Arc::new(move |dto| {
                updated_cb_vec
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(dto);
            })),
        );

        assert!(
            wait_until(Duration::from_secs(3), || mgr.completed_cycle_count() >= 1),
            "Per-DB 初始检测周期应完成"
        );
        let base_len = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();

        // 占住 FtsIndexGuard 模拟并发索引忙碌
        let (idx_guard, _cancel) = must_ok(fts.begin_indexing(account_id), "占住 FtsIndexGuard");

        wal_ctx.append(
            "tx_fts_new.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '延迟追平检索词QuietWindow99');"
            ),
        );

        assert!(
            wait_until(Duration::from_secs(3), || {
                updated_events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .len()
                    > base_len
            }),
            "新消息必须先上屏推送 sync:live-updated"
        );
        let last_ev = updated_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
            .unwrap_or_else(|| panic!("应存在更新事件"));
        assert!(last_ev.fts_scheduled);
        assert!(mgr.get_status().fts_pending);

        // 等待静默窗口越过后仍因 FTS_INDEX_BUSY 安全顺延（不报错且保持 fts_pending = true）
        thread::sleep(Duration::from_millis(220));
        assert!(mgr.get_status().fts_pending);
        assert_ne!(mgr.get_status().state, LiveSyncStateKind::Error);

        // 释放 FtsIndexGuard 后，延迟追平自动完成并可搜到新词
        drop(idx_guard);
        assert!(
            wait_until(Duration::from_secs(3), || !mgr.get_status().fts_pending),
            "释放 FtsIndexGuard 后延迟 FTS 应自动追平完成"
        );

        let hit = must_ok(
            fts::search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "QuietWindow99".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "延迟追平后应能检索新消息",
        );
        assert_eq!(hit.total_hits, 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn pause_account_switch_and_shutdown_immediately_clear_derived_key_cache() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let acc_local = "wxid_synthetic_cache_local";
        let (paths, _ws, db_storage) = setup_live_account_fixture(
            temp.path(),
            acc_local,
            AccountSourceKind::LocalProcess,
            false,
        );

        // 在同一 workspace 再准备一个离线账号用于测试切号擦除缓存
        let acc_offline = "wxid_synthetic_cache_offline";
        let offline_storage = temp.path().join("offline_other").join("db_storage");
        let offline_contact = offline_storage.join("contact");
        must_ok(fs::create_dir_all(&offline_contact), "mkdir offline contact");
        let scratch = temp.path().join("_offline_scratch");
        must_ok(fs::create_dir_all(&scratch), "mkdir offline scratch");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "key");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &offline_contact.join("contact.db"),
                &key,
                TEST_SALT,
                &["CREATE TABLE contact(id INTEGER PRIMARY KEY);"],
            ),
            "write offline contact",
        );
        let _ = fs::remove_dir_all(&scratch);
        let offline_meta = VaultMetadata::new(
            acc_offline,
            acc_offline,
            AccountSourceKind::OfflineDirectory,
            offline_storage.to_string_lossy().as_ref(),
        );
        must_ok(
            save_verified_vault(
                &paths.default_workspace_dir,
                &offline_meta,
                &KeySet::with_master_key(key.clone()),
                &[],
            ),
            "save offline vault",
        );

        let viewer = ViewerState::default();
        let fts = FtsState::default();

        must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: acc_local.to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "首次解密本机账号",
        );

        let wal_scratch = temp.path().join("cache_wal_scratch");
        must_ok(fs::create_dir_all(&wal_scratch), "mkdir cache_wal_scratch");
        let msg_src = db_storage.join("message").join("message_0.db");
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test("wxid_synthetic_bob"));
        let mut wal_ctx = PassphraseWalAppendCtx::init(
            &wal_scratch,
            key,
            TEST_SALT,
            (0x7171_8181, 0x9191_a1a1),
            wal_path_for(&msg_src),
            "tx_cache1.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha');"
            ),
        );

        let mgr = LiveSyncManager::with_timing(fast_test_timing());
        let _shutdown_guard = LiveSyncShutdownGuard(mgr.clone());
        mgr.start_with_paths_and_callbacks(paths.clone(), viewer.clone(), fts, None, None);

        // 等待首次检测把派生密钥放入 DerivedDbKeyCache
        assert!(
            wait_until(Duration::from_secs(3), || mgr.cached_derived_key_count() > 0),
            "实时同步运行后应缓存派生密钥（免重复 PBKDF2）, status={:?}",
            mgr.get_status()
        );

        // 1. 一键暂停：状态切为 Paused 且立即清空内存派生密钥缓存
        let paused = must_ok(mgr.set_enabled(false), "暂停实时同步");
        assert_eq!(paused.state, LiveSyncStateKind::Paused);
        assert!(!paused.enabled);
        assert_eq!(mgr.cached_derived_key_count(), 0);

        // 2. 恢复后再次写入真实 -wal，验证缓存重建且 RecommendedWatcher 自动同步
        let resumed = must_ok(mgr.set_enabled(true), "恢复实时同步");
        assert_eq!(resumed.state, LiveSyncStateKind::Watching);
        assert!(resumed.enabled);
        wal_ctx.append(
            "tx_cache2.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '恢复监听新消息Resumed77');"
            ),
        );
        assert!(
            wait_until(Duration::from_secs(3), || {
                viewer::get_session_messages_with_paths(
                    &paths,
                    &viewer,
                    &viewer::GetSessionMessagesInput {
                        session_id: "wxid_synthetic_bob".to_owned(),
                        before: None,
                        limit: 20,
                    },
                )
                .is_ok_and(|p| p.messages.iter().any(|m| m.text.contains("Resumed77")))
            }),
            "恢复监听后应自动捕获 -wal 新消息"
        );
        assert!(mgr.cached_derived_key_count() > 0);

        // 3. 切换至 OfflineDirectory 账号：立即清空缓存并进入 UnsupportedSource
        must_ok(
            switch_active_account_with_paths_and_viewer(&paths, acc_offline, &viewer),
            "切换至离线账号",
        );
        mgr.reconfigure();
        assert_eq!(mgr.get_status().state, LiveSyncStateKind::UnsupportedSource);
        assert_eq!(mgr.cached_derived_key_count(), 0);

        // 4. 切回本机账号并产生一笔新增量提交后，验证缓存重新填充且 shutdown() 立即清零缓存
        must_ok(
            switch_active_account_with_paths_and_viewer(&paths, acc_local, &viewer),
            "切回本机账号",
        );
        wal_ctx.append(
            "tx_cache3.sqlite",
            &format!(
                "INSERT INTO {msg_table}(local_id, server_id, local_type, sort_seq, real_sender_id, create_time, message_content)
                 VALUES
                   (1, 1001, 1, 1700000100, 1, 1700000100, '初始归档消息Alpha'),
                   (2, 1002, 1, 1700000200, 1, 1700000200, '恢复监听新消息Resumed77'),
                   (3, 1003, 1, 1700000300, 1, 1700000300, '停机前再同步ShutdownCheck88');"
            ),
        );
        let _ = must_ok(mgr.trigger_now(), "触发本机账号重新填充缓存");
        assert!(mgr.cached_derived_key_count() > 0);
        mgr.shutdown();
        assert_eq!(mgr.cached_derived_key_count(), 0);
    }
}
