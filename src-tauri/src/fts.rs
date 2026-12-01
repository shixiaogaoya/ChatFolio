//! `add-fts-search` 独立 `fts.db` 全文检索宿主服务、`FtsState` 并发协同锁与上下文锚点定位。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use chatfolio_core_db::{
    AccountDb, DEFAULT_FTS_BATCH_SIZE, DEFAULT_FTS_SEARCH_LIMIT, FtsIndex, FtsQuery, FtsSearchHit,
    FtsSnippetSegment, FtsSortOrder, FtsStatus, FtsSyncOptions, FtsSyncPhase, FtsSyncProgress,
    FtsSyncReport, TimelineCursor, validate_account_id,
};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::config::{self, ConfigPaths};
use crate::error::AppError;
use crate::viewer::{self, ViewerMessageDto, ViewerState};

const MAX_FTS_SEARCH_LIMIT: usize = 200;
const DEFAULT_AROUND_WINDOW: usize = 20;

// ---------------------------------------------------------------------------
// 1. FtsState 并发协同锁（按账号隔离写锁、取消令牌、在途检索计数与重建排空）
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FtsStateInner {
    active_indexers: HashMap<String, Arc<AtomicBool>>,
    swapping_accounts: HashSet<String>,
    decrypting_accounts: HashSet<String>,
    active_searches: HashMap<String, usize>,
}

struct FtsStateShared {
    mutex: Mutex<FtsStateInner>,
    cv: Condvar,
}

/// 桌面宿主托管的 `fts.db` 并发状态管理器，与 [`ViewerState`] 双向协同防止 Windows 文件句柄冲突。
#[derive(Clone)]
pub struct FtsState {
    shared: Arc<FtsStateShared>,
}

impl Default for FtsState {
    fn default() -> Self {
        Self {
            shared: Arc::new(FtsStateShared {
                mutex: Mutex::new(FtsStateInner::default()),
                cv: Condvar::new(),
            }),
        }
    }
}

/// 按账号隔离的索引构建/重建独占写守卫（持有期间禁止同账号重入索引或并发解密）。
pub(crate) struct FtsIndexGuard {
    shared: Arc<FtsStateShared>,
    account_id: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for FtsIndexGuard {
    fn drop(&mut self) {
        let mut inner = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = inner.active_indexers.get(&self.account_id)
            && Arc::ptr_eq(current, &self.cancel)
        {
            inner.active_indexers.remove(&self.account_id);
        }
        inner.swapping_accounts.remove(&self.account_id);
        self.shared.cv.notify_all();
    }
}

/// 全量原子重建 `fs::rename` 替换前的读排空守卫。
pub(crate) struct FtsRebuildSwapGuard {
    shared: Arc<FtsStateShared>,
    account_id: String,
}

impl Drop for FtsRebuildSwapGuard {
    fn drop(&mut self) {
        let mut inner = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.swapping_accounts.remove(&self.account_id);
        self.shared.cv.notify_all();
    }
}

/// 按账号隔离的 `fts.db` 只读查询计数守卫（用于原子重建替换与解密前的安全排空）。
pub(crate) struct FtsSearchGuard {
    shared: Arc<FtsStateShared>,
    account_id: String,
}

impl Drop for FtsSearchGuard {
    fn drop(&mut self) {
        let mut inner = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let became_zero = match inner.active_searches.get_mut(&self.account_id) {
            Some(count) => {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    inner.active_searches.remove(&self.account_id);
                    true
                } else {
                    false
                }
            }
            None => false,
        };
        if became_zero {
            self.shared.cv.notify_all();
        }
    }
}

/// 解密任务对 `FtsState` 的账号排他守卫（阻塞并发索引/检索并排空在途检索连接）。
pub(crate) struct FtsDecryptGuard {
    shared: Arc<FtsStateShared>,
    account_id: String,
}

impl core::fmt::Debug for FtsDecryptGuard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FtsDecryptGuard")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Drop for FtsDecryptGuard {
    fn drop(&mut self) {
        let mut inner = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.decrypting_accounts.remove(&self.account_id);
        self.shared.cv.notify_all();
    }
}

impl FtsState {
    fn lock_inner(&self) -> MutexGuard<'_, FtsStateInner> {
        self.shared
            .mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 申请账号级全文索引写锁与协作式取消令牌：
    /// 若该账号正在执行解密返回 `ACCOUNT_BUSY`；若已在构建索引则返回 `FTS_INDEX_BUSY`。
    pub(crate) fn begin_indexing(
        &self,
        account_id: &str,
    ) -> Result<(FtsIndexGuard, Arc<AtomicBool>), AppError> {
        let mut inner = self.lock_inner();
        if inner.decrypting_accounts.contains(account_id) {
            return Err(AppError::account_busy());
        }
        if inner.active_indexers.contains_key(account_id) {
            return Err(AppError::fts_index_busy());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        inner
            .active_indexers
            .insert(account_id.to_owned(), Arc::clone(&cancel));
        Ok((
            FtsIndexGuard {
                shared: Arc::clone(&self.shared),
                account_id: account_id.to_owned(),
                cancel: Arc::clone(&cancel),
            },
            cancel,
        ))
    }

    /// 供已持有 `FtsDecryptGuard` 的增量同步流水线登记可取消的联动索引令牌。
    pub(crate) fn register_sync_indexer_cancel(
        &self,
        account_id: &str,
    ) -> (FtsIndexGuard, Arc<AtomicBool>) {
        let mut inner = self.lock_inner();
        let cancel = Arc::new(AtomicBool::new(false));
        inner
            .active_indexers
            .insert(account_id.to_owned(), Arc::clone(&cancel));
        (
            FtsIndexGuard {
                shared: Arc::clone(&self.shared),
                account_id: account_id.to_owned(),
                cancel: Arc::clone(&cancel),
            },
            cancel,
        )
    }

    /// 原子重建替换 `fts.db` 前阻塞新检索并等待该账号全部在途 `fts.db` 只读查询归零。
    pub(crate) fn acquire_rebuild_swap_guard(&self, account_id: &str) -> FtsRebuildSwapGuard {
        let mut inner = self.lock_inner();
        inner.swapping_accounts.insert(account_id.to_owned());
        let swap_guard = FtsRebuildSwapGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        };
        while inner.active_searches.get(account_id).copied().unwrap_or(0) > 0 {
            inner = self
                .shared
                .cv
                .wait(inner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        swap_guard
    }

    /// 获取该账号的 `fts.db` 只读访问守卫；若账号正在解密则返回 `ACCOUNT_BUSY`，
    /// 若正处于原子重建 `fs::rename` 瞬间则等待替换完成后放行。
    pub(crate) fn acquire_search_guard(&self, account_id: &str) -> Result<FtsSearchGuard, AppError> {
        let mut inner = self.lock_inner();
        loop {
            if inner.decrypting_accounts.contains(account_id) {
                return Err(AppError::account_busy());
            }
            if inner.swapping_accounts.contains(account_id) {
                inner = self
                    .shared
                    .cv
                    .wait(inner)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            break;
        }
        *inner
            .active_searches
            .entry(account_id.to_owned())
            .or_insert(0) += 1;
        Ok(FtsSearchGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        })
    }

    /// 解密前获取账号占用守卫：若账号正在建索引或重入解密则立即返回 `ACCOUNT_BUSY`，
    /// 否则标记解密忙碌并排空针对该账号的在途 `fts.db` 只读连接。
    pub(crate) fn acquire_decrypt_guard(
        &self,
        account_id: &str,
    ) -> Result<FtsDecryptGuard, AppError> {
        let mut inner = self.lock_inner();
        if inner.active_indexers.contains_key(account_id)
            || inner.decrypting_accounts.contains(account_id)
        {
            return Err(AppError::account_busy());
        }
        inner.decrypting_accounts.insert(account_id.to_owned());
        let decrypt_guard = FtsDecryptGuard {
            shared: Arc::clone(&self.shared),
            account_id: account_id.to_owned(),
        };
        while inner.active_searches.get(account_id).copied().unwrap_or(0) > 0 {
            inner = self
                .shared
                .cv
                .wait(inner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        Ok(decrypt_guard)
    }

    /// 对指定账号正在运行的索引构建任务发送协作式取消信号。
    #[must_use]
    pub fn cancel_indexing(&self, account_id: &str) -> bool {
        let inner = self.lock_inner();
        if let Some(flag) = inner.active_indexers.get(account_id) {
            flag.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// 返回指定账号当前是否正在构建或重建全文索引。
    #[must_use]
    pub fn is_indexing(&self, account_id: &str) -> bool {
        self.lock_inner().active_indexers.contains_key(account_id)
    }

    /// 返回指定账号当前的在途 `fts.db` 检索计数（主要用于并发协同测试）。
    #[must_use]
    pub fn active_search_count(&self, account_id: &str) -> usize {
        self.lock_inner()
            .active_searches
            .get(account_id)
            .copied()
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// 2. 前端 FTS 与锚点上下文 IPC 契约 DTO（与 src/lib/tauri.ts 1:1 严格对齐）
// ---------------------------------------------------------------------------

/// `fts.db` 状态查询 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct FtsStatusDto {
    pub account_id: String,
    pub exists: bool,
    pub schema_version: Option<String>,
    pub tokenizer_version: Option<String>,
    pub indexed_messages: usize,
    pub scanned_messages: usize,
    pub table_watermark_count: usize,
    pub db_byte_len: u64,
    pub last_indexed_unix: Option<i64>,
    pub is_indexing: bool,
    pub needs_update: bool,
    pub has_decrypted_db: bool,
}

/// 增量同步 / 原子重建请求参数。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SyncFtsIndexInput {
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub rebuild: bool,
    #[serde(default)]
    pub batch_size: Option<usize>,
}

/// 索引同步 / 原子重建结果汇总 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsSyncSummaryDto {
    pub account_id: String,
    pub rebuilt: bool,
    pub cancelled: bool,
    pub batches_processed: usize,
    pub scanned_messages: usize,
    pub newly_indexed_messages: usize,
    pub total_indexed_messages: usize,
    pub last_indexed_unix: Option<i64>,
}

/// `fts:index-progress` 事件载荷 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsIndexProgressDto {
    pub account_id: String,
    pub phase: String,
    pub scanned_messages: usize,
    pub indexed_messages: usize,
    pub batch_count: usize,
}

/// 全文检索排序枚举（与前端 `FtsSortBy` 对齐）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtsSortByDto {
    #[default]
    TimestampDesc,
    Relevance,
}

/// 全文检索请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct SearchFtsMessagesInput {
    #[serde(default)]
    pub account_id: Option<String>,
    pub query: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub sender_query: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    #[serde(default)]
    pub sort_by: FtsSortByDto,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// 结构体安全高亮片段 DTO（严禁输出 HTML）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsSnippetSegmentDto {
    pub text: String,
    pub highlighted: bool,
}

impl From<FtsSnippetSegment> for FtsSnippetSegmentDto {
    fn from(seg: FtsSnippetSegment) -> Self {
        Self {
            text: seg.text,
            highlighted: seg.highlighted,
        }
    }
}

/// 单条全文检索命中记录 DTO（含回退一致的 `session_title`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsSearchHitDto {
    pub shard: String,
    pub local_id: i64,
    pub server_id: i64,
    pub session_id: String,
    pub session_title: String,
    pub sender_id: String,
    pub sender_name: String,
    pub timestamp: i64,
    pub kind: String,
    pub snippet_segments: Vec<FtsSnippetSegmentDto>,
}

/// 全文检索分页响应 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsSearchResponseDto {
    pub total_hits: usize,
    pub has_more: bool,
    pub hits: Vec<FtsSearchHitDto>,
}

/// 会话锚点上下文窗口请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct GetSessionMessagesAroundInput {
    pub session_id: String,
    pub anchor: TimelineCursor,
    #[serde(default)]
    pub before: Option<usize>,
    #[serde(default)]
    pub after: Option<usize>,
}

/// 脱敏会话锚点上下文窗口响应 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViewerMessageAroundDto {
    pub messages: Vec<ViewerMessageDto>,
    pub older_cursor: Option<TimelineCursor>,
    pub has_older: bool,
    pub has_newer: bool,
    pub anchor_found: bool,
}

// ---------------------------------------------------------------------------
// 3. 5 个核心宿主服务实现（支持生产与隔离 ConfigPaths 单元测试）
// ---------------------------------------------------------------------------

/// 只读探测指定账号（或当前激活账号）的 `fts.db` 状态。
pub fn get_fts_status(
    viewer: &ViewerState,
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<FtsStatusDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_fts_status_with_paths(&paths, viewer, fts, account_id)
}

/// 使用指定 [`ConfigPaths`] 只读探测 `fts.db` 状态。
pub fn get_fts_status_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<FtsStatusDto, AppError> {
    let resolved = viewer::resolve_active_account_and_db_with_paths(paths, viewer, account_id, false)?;
    let _search_guard = fts.acquire_search_guard(&resolved.account_id)?;
    let status =
        FtsIndex::status_readonly(&resolved.workspace_dir, &resolved.account_id, Some(&resolved.db))?;
    let is_indexing = fts.is_indexing(&resolved.account_id);
    Ok(map_fts_status_to_dto(status, is_indexing, true))
}

pub(crate) fn get_fts_status_readonly_without_db(
    workspace_dir: &Path,
    fts: &FtsState,
    account_id: &str,
    has_decrypted_db: bool,
) -> Result<FtsStatusDto, AppError> {
    let _search_guard = fts.acquire_search_guard(account_id)?;
    let status = FtsIndex::status_readonly(workspace_dir, account_id, None)?;
    let is_indexing = fts.is_indexing(account_id);
    Ok(map_fts_status_to_dto(status, is_indexing, has_decrypted_db))
}

fn map_fts_status_to_dto(
    status: FtsStatus,
    is_indexing: bool,
    has_decrypted_db: bool,
) -> FtsStatusDto {
    FtsStatusDto {
        account_id: status.account_id,
        exists: status.exists,
        schema_version: status.schema_version,
        tokenizer_version: status.tokenizer_version,
        indexed_messages: status.indexed_messages,
        scanned_messages: status.scanned_messages,
        table_watermark_count: status.table_watermarks_count,
        db_byte_len: status.db_byte_len,
        last_indexed_unix: status.last_indexed_unix,
        is_indexing,
        needs_update: status.needs_update,
        has_decrypted_db,
    }
}

/// 执行增量索引构建或全量原子重建，并经 `app_handle` 推送 `fts:index-progress` 进度事件。
pub fn sync_fts_index(
    app_handle: &tauri::AppHandle,
    viewer: &ViewerState,
    fts: &FtsState,
    input: &SyncFtsIndexInput,
) -> Result<FtsSyncSummaryDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emitter = app_handle.clone();
    let emit_progress = move |dto: FtsIndexProgressDto| {
        let _ = emitter.emit("fts:index-progress", &dto);
    };
    sync_fts_index_with_paths(&paths, viewer, fts, input, Some(&emit_progress))
}

/// 使用指定 [`ConfigPaths`] 执行增量索引构建或全量原子重建。
pub fn sync_fts_index_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    fts: &FtsState,
    input: &SyncFtsIndexInput,
    on_progress: Option<&(dyn Fn(FtsIndexProgressDto) + Send + Sync)>,
) -> Result<FtsSyncSummaryDto, AppError> {
    let target_account_id = resolve_target_account_id_with_paths(paths, input.account_id.as_deref())?;
    let (_index_guard, cancel_flag) = fts.begin_indexing(&target_account_id)?;
    let resolved = viewer::resolve_active_account_and_db_with_paths(
        paths,
        viewer,
        Some(&target_account_id),
        false,
    )?;

    sync_fts_index_core(
        &resolved.workspace_dir,
        &resolved.account_id,
        &resolved.db,
        fts,
        input,
        Some(&cancel_flag),
        on_progress,
    )
}

/// 在调用方已持有账号排他写守卫（避免重入 `begin_indexing` 与 `ViewerState` 读锁）的前提下执行 `fts.db` 同步。
pub(crate) fn sync_fts_index_core(
    workspace_dir: &Path,
    account_id: &str,
    db: &AccountDb,
    fts: &FtsState,
    input: &SyncFtsIndexInput,
    cancel_flag: Option<&AtomicBool>,
    on_progress: Option<&(dyn Fn(FtsIndexProgressDto) + Send + Sync)>,
) -> Result<FtsSyncSummaryDto, AppError> {
    let batch_size = input
        .batch_size
        .unwrap_or(DEFAULT_FTS_BATCH_SIZE)
        .clamp(1, 5_000);
    let options = FtsSyncOptions {
        batch_size,
        rebuild: input.rebuild,
    };

    let swap_guard_slot: Mutex<Option<FtsRebuildSwapGuard>> = Mutex::new(None);
    let account_id_for_cb = account_id.to_owned();
    let rebuild_flag = input.rebuild;
    let progress_cb = |progress: FtsSyncProgress| {
        if matches!(progress.phase, FtsSyncPhase::Finalizing) {
            let mut slot = swap_guard_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.is_none() {
                *slot = Some(fts.acquire_rebuild_swap_guard(&account_id_for_cb));
            }
        }
        if let Some(cb) = on_progress {
            let phase = map_sync_phase_label(progress.phase, rebuild_flag);
            cb(FtsIndexProgressDto {
                account_id: account_id_for_cb.clone(),
                phase: phase.to_owned(),
                scanned_messages: progress.scanned_messages,
                indexed_messages: progress.indexed_messages,
                batch_count: progress.batch_count,
            });
        }
    };

    let report = FtsIndex::sync(
        workspace_dir,
        account_id,
        db,
        &options,
        cancel_flag,
        Some(&progress_cb),
    );
    drop(swap_guard_slot);

    let report = report?;
    Ok(map_sync_report_to_dto(report))
}

const fn map_sync_phase_label(phase: FtsSyncPhase, rebuild: bool) -> &'static str {
    match phase {
        FtsSyncPhase::Preparing => "preparing",
        FtsSyncPhase::Indexing => {
            if rebuild {
                "rebuilding"
            } else {
                "incremental"
            }
        }
        FtsSyncPhase::Validating => "validating",
        FtsSyncPhase::Finalizing => "finalizing",
        FtsSyncPhase::Completed => "completed",
        FtsSyncPhase::Cancelled => "cancelled",
    }
}

fn map_sync_report_to_dto(report: FtsSyncReport) -> FtsSyncSummaryDto {
    FtsSyncSummaryDto {
        account_id: report.account_id,
        rebuilt: report.rebuilt,
        cancelled: report.cancelled,
        batches_processed: report.batches_processed,
        scanned_messages: report.scanned_messages,
        newly_indexed_messages: report.newly_indexed_messages,
        total_indexed_messages: report.total_indexed_messages,
        last_indexed_unix: report.last_indexed_unix,
    }
}

/// 协作式取消指定账号（或当前激活账号）正在进行的索引构建任务。
pub fn cancel_fts_index(
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<bool, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    cancel_fts_index_with_paths(&paths, fts, account_id)
}

/// 使用指定 [`ConfigPaths`] 发送索引构建取消信号。
pub fn cancel_fts_index_with_paths(
    paths: &ConfigPaths,
    fts: &FtsState,
    account_id: Option<&str>,
) -> Result<bool, AppError> {
    let explicit = account_id.map(str::trim).filter(|s| !s.is_empty());
    let target = if let Some(id) = explicit {
        validate_account_id(id)?;
        id.to_owned()
    } else {
        let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
            AppError::config_error(
                msg,
                "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
            )
        })?;
        let Some(active) = cfg
            .active_account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(false);
        };
        validate_account_id(active)?;
        active.to_owned()
    };
    Ok(fts.cancel_indexing(&target))
}

/// 只读执行 `fts.db` 全文检索，并按 `ViewerSessionDto` 同源回退逻辑填充 `session_title`。
pub fn search_fts_messages(
    viewer: &ViewerState,
    fts: &FtsState,
    input: &SearchFtsMessagesInput,
) -> Result<FtsSearchResponseDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    search_fts_messages_with_paths(&paths, viewer, fts, input)
}

/// 使用指定 [`ConfigPaths`] 只读执行 `fts.db` 全文检索。
pub fn search_fts_messages_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    fts: &FtsState,
    input: &SearchFtsMessagesInput,
) -> Result<FtsSearchResponseDto, AppError> {
    if let (Some(start), Some(end)) = (input.start_timestamp, input.end_timestamp)
        && start > end
    {
        return Err(AppError::invalid_argument(
            "时间筛选范围无效：开始时间不能晚于结束时间。",
            "请调整起止时间后重试。",
        ));
    }

    let resolved = viewer::resolve_active_account_and_db_with_paths(
        paths,
        viewer,
        input.account_id.as_deref(),
        false,
    )?;

    let fts_query = FtsQuery {
        query: input.query.clone(),
        session_id: normalize_optional_filter(input.session_id.as_deref()),
        sender_query: normalize_optional_filter(input.sender_query.as_deref()),
        kind: normalize_optional_filter(input.kind.as_deref()),
        start_timestamp: input.start_timestamp,
        end_timestamp: input.end_timestamp,
        sort_by: match input.sort_by {
            FtsSortByDto::TimestampDesc => FtsSortOrder::TimestampDesc,
            FtsSortByDto::Relevance => FtsSortOrder::Relevance,
        },
        limit: input
            .limit
            .unwrap_or(DEFAULT_FTS_SEARCH_LIMIT)
            .clamp(1, MAX_FTS_SEARCH_LIMIT),
        offset: input.offset.unwrap_or(0),
    };

    let result = {
        let _search_guard = fts.acquire_search_guard(&resolved.account_id)?;
        FtsIndex::search_readonly(&resolved.workspace_dir, &resolved.account_id, &fts_query)?
    };

    let session_titles: HashMap<String, String> = resolved
        .db
        .list_sessions()
        .unwrap_or_default()
        .into_iter()
        .map(|s| (s.session_id, s.title))
        .collect();

    let hits = result
        .hits
        .into_iter()
        .map(|hit| map_search_hit_to_dto(hit, &session_titles, &resolved.db))
        .collect();

    Ok(FtsSearchResponseDto {
        total_hits: result.total_hits,
        has_more: result.has_more,
        hits,
    })
}

fn map_search_hit_to_dto(
    hit: FtsSearchHit,
    session_titles: &HashMap<String, String>,
    db: &chatfolio_core_db::AccountDb,
) -> FtsSearchHitDto {
    let session_title = session_titles
        .get(&hit.session_id)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| {
            db.resolve_contact(&hit.session_id)
                .map(|c| c.display_name().to_owned())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| hit.session_id.clone());

    let sender_name = if !hit.sender_name.trim().is_empty() {
        hit.sender_name
    } else if !hit.sender_id.trim().is_empty() {
        db.resolve_contact(&hit.sender_id)
            .map(|c| c.display_name().to_owned())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| hit.sender_id.clone())
    } else {
        String::new()
    };

    FtsSearchHitDto {
        shard: hit.shard,
        local_id: hit.local_id,
        server_id: hit.server_id,
        session_id: hit.session_id,
        session_title,
        sender_id: hit.sender_id,
        sender_name,
        timestamp: hit.timestamp,
        kind: hit.kind,
        snippet_segments: hit
            .snippet_segments
            .into_iter()
            .map(FtsSnippetSegmentDto::from)
            .collect(),
    }
}

/// 围绕锚点拉取同会话上下文窗口并映射为剥离 `aes_key` 的脱敏 [`ViewerMessageDto`]。
pub fn get_session_messages_around(
    viewer: &ViewerState,
    input: &GetSessionMessagesAroundInput,
) -> Result<ViewerMessageAroundDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_session_messages_around_with_paths(&paths, viewer, input)
}

/// 使用指定 [`ConfigPaths`] 围绕锚点拉取脱敏会话上下文窗口。
pub fn get_session_messages_around_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    input: &GetSessionMessagesAroundInput,
) -> Result<ViewerMessageAroundDto, AppError> {
    let session_id = viewer::validate_non_empty_identifier(&input.session_id, "session_id")?;
    let before = input
        .before
        .unwrap_or(DEFAULT_AROUND_WINDOW)
        .min(viewer::MAX_MESSAGE_PAGE_LIMIT);
    let after = input
        .after
        .unwrap_or(DEFAULT_AROUND_WINDOW)
        .min(viewer::MAX_MESSAGE_PAGE_LIMIT);

    let resolved = viewer::resolve_active_account_and_db_with_paths(paths, viewer, None, false)?;
    let around =
        resolved
            .db
            .get_session_messages_around(session_id, &input.anchor, before, after)?;

    if around.messages.is_empty() && !around.anchor_found {
        let known_in_contacts = resolved.db.resolve_contact(session_id).is_some();
        let known_in_sessions = resolved
            .db
            .list_sessions()
            .is_ok_and(|list| list.iter().any(|s| s.session_id == session_id));
        if !known_in_contacts && !known_in_sessions {
            return Err(AppError::session_not_found());
        }
    }

    let mut messages: Vec<crate::viewer::ViewerMessageDto> = around
        .messages
        .into_iter()
        .map(viewer::map_record_to_viewer_dto)
        .collect();
    viewer::enrich_viewer_messages_with_emoticon_db(&resolved.db, &mut messages);

    Ok(ViewerMessageAroundDto {
        messages,
        older_cursor: around.older_cursor,
        has_older: around.has_older,
        has_newer: around.has_newer,
        anchor_found: around.anchor_found,
    })
}

pub(crate) fn resolve_target_account_id_with_paths(
    paths: &ConfigPaths,
    account_id_override: Option<&str>,
) -> Result<String, AppError> {
    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })?;
    let account_id = if let Some(explicit) = account_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        explicit.to_owned()
    } else if let Some(active) = cfg
        .active_account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        active.to_owned()
    } else {
        return Err(AppError::account_not_active());
    };
    validate_account_id(&account_id)?;
    Ok(account_id)
}

fn normalize_optional_filter(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[allow(dead_code)]
fn _assert_fts_dtos_send_sync()
where
    FtsState: Send + Sync + Clone,
    FtsStatusDto: Send + Sync,
    FtsSyncSummaryDto: Send + Sync,
    FtsIndexProgressDto: Send + Sync,
    FtsSearchResponseDto: Send + Sync,
    ViewerMessageAroundDto: Send + Sync,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Barrier;
    use std::thread;
    use std::time::Duration;

    use chatfolio_core_crypto::KeyHex;
    use chatfolio_core_crypto::SALT_SIZE;
    use chatfolio_core_crypto::test_support::write_synthetic_encrypted_db;
    use chatfolio_core_db::synthetic::{SyntheticWorkspace, generate_synthetic_account};
    use chatfolio_core_db::{MessageKind, MessageRecord, ParsedContent, RichMessageRecord};
    use chatfolio_core_key::{AccountSourceKind, KeySet, VaultMetadata, save_verified_vault};
    use tempfile::TempDir;

    use crate::config::GlobalConfig;
    use crate::setup::{
        RunInitialDecryptInput, import_manual_key_in_workspace,
        run_initial_decrypt_with_paths_and_viewer_and_fts,
    };

    const SYNTHETIC_HEX_A: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(v) => panic!("{ctx}: expected Err, got Ok({v:?})"),
            Err(err) => err,
        }
    }

    fn test_paths_for(root: &Path) -> ConfigPaths {
        ConfigPaths {
            app_data_dir: root.join("ChatFolio"),
            default_workspace_dir: root.join("workspace"),
        }
    }

    fn setup_synthetic_fts_env() -> (TempDir, ConfigPaths, SyntheticWorkspace) {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let synth = must_ok(generate_synthetic_account(temp.path()), "生成合成账号库");
        let paths = test_paths_for(temp.path());
        let cfg = GlobalConfig {
            schema_version: 1,
            workspace_dir: temp.path().join("workspace").to_string_lossy().into_owned(),
            active_account_id: Some(synth.account_id.clone()),
            update_check_enabled: false,
            proxy_url: None,
            theme: config::ThemePreference::System,
            ffmpeg_path: None,
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "写入合成工作区 config.json",
        );
        (temp, paths, synth)
    }

    fn prepare_encrypted_source_and_vault(
        root: &Path,
        workspace_dir: &Path,
        account_id: &str,
    ) -> PathBuf {
        let db_storage = root.join(account_id).join("db_storage");
        let contact_dir = db_storage.join("contact");
        must_ok(fs::create_dir_all(&contact_dir), "创建加密源目录");
        let scratch = root.join(format!("_scratch_{account_id}"));
        must_ok(fs::create_dir_all(&scratch), "创建加密临时目录");

        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A), "解析主密钥");
        let dest = contact_dir.join("contact.db");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &dest,
                &key,
                [0x44_u8; SALT_SIZE],
                &[
                    "CREATE TABLE contact(id INTEGER PRIMARY KEY, username TEXT);
                     INSERT INTO contact(username) VALUES ('wxid_synthetic_alice');",
                ],
            ),
            "写入合成加密库",
        );
        let _ = fs::remove_dir_all(&scratch);

        let meta = VaultMetadata::new(
            account_id,
            account_id,
            AccountSourceKind::OfflineDirectory,
            db_storage.to_string_lossy().as_ref(),
        );
        let ks = KeySet::with_master_key(key);
        must_ok(
            save_verified_vault(workspace_dir, &meta, &ks, &[]),
            "保存合成账号保险库",
        );
        db_storage
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn fts_and_viewer_coordination_locks_prevent_conflicts_and_drain_rebuild() {
        let (temp, paths, synth) = setup_synthetic_fts_env();
        let workspace_dir = temp.path().join("workspace");
        let db_storage =
            prepare_encrypted_source_and_vault(temp.path(), &workspace_dir, &synth.account_id);
        let _ = import_manual_key_in_workspace;

        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. 索引构建期间：同账号重入返回 FTS_INDEX_BUSY，并发解密返回 ACCOUNT_BUSY
        let (idx_guard, _cancel) = must_ok(
            fts.begin_indexing(&synth.account_id),
            "获取首个索引构建写锁",
        );
        assert!(fts.is_indexing(&synth.account_id));

        let reentrant_err = must_err(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "索引中重入必须返回 FTS_INDEX_BUSY",
        );
        assert_eq!(reentrant_err.code, "FTS_INDEX_BUSY");

        let decrypt_during_index = must_err(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: synth.account_id.clone(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "索引期间触发解密必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(decrypt_during_index.code, "ACCOUNT_BUSY");
        drop(idx_guard);
        assert!(!fts.is_indexing(&synth.account_id));

        // 先执行一次增量构建生成 fts.db
        let initial_sync = must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "首次增量同步",
        );
        assert!(initial_sync.total_indexed_messages > 0);

        // 2. 解密写锁持有期间：索引同步与检索必须立即返回 ACCOUNT_BUSY
        let decrypt_guard = must_ok(
            fts.acquire_decrypt_guard(&synth.account_id),
            "获取解密排他守卫",
        );
        let sync_during_decrypt = must_err(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "解密期间发起索引必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(sync_during_decrypt.code, "ACCOUNT_BUSY");

        let search_during_decrypt = must_err(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "群聊".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(20),
                    offset: Some(0),
                },
            ),
            "解密期间发起检索必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(search_during_decrypt.code, "ACCOUNT_BUSY");
        drop(decrypt_guard);

        // 验证解密确实能在无索引时正常与 ViewerState 协同执行
        let decrypt_summary = must_ok(
            run_initial_decrypt_with_paths_and_viewer_and_fts(
                &paths,
                &RunInitialDecryptInput {
                    account_id: synth.account_id.clone(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
                &viewer,
                &fts,
            ),
            "空闲状态下解密应成功",
        );
        assert_eq!(decrypt_summary.account_id, synth.account_id);

        // 重新用合成库覆盖回来以便继续测试（解密把 contact.db 更新了，message shards 仍在）
        // 3. 原子重建前必须排空针对该账号的在途检索守卫
        let search_guard = must_ok(
            fts.acquire_search_guard(&synth.account_id),
            "模拟在途 fts.db 搜索",
        );
        assert_eq!(fts.active_search_count(&synth.account_id), 1);

        let fts_bg = fts.clone();
        let viewer_bg = viewer.clone();
        let paths_bg = paths.clone();
        let started_barrier = Arc::new(Barrier::new(2));
        let started_bg = Arc::clone(&started_barrier);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_bg = Arc::clone(&finished);

        let handle = thread::spawn(move || {
            started_bg.wait();
            let res = sync_fts_index_with_paths(
                &paths_bg,
                &viewer_bg,
                &fts_bg,
                &SyncFtsIndexInput {
                    account_id: None,
                    rebuild: true,
                    batch_size: Some(2),
                },
                None,
            );
            finished_bg.store(true, Ordering::SeqCst);
            res
        });

        started_barrier.wait();
        thread::sleep(Duration::from_millis(80));
        assert!(
            !finished.load(Ordering::SeqCst),
            "在途 search_guard 未释放前，原子重建的 Finalizing 替换必须等待排空"
        );

        drop(search_guard);
        let rebuild_summary = must_ok(
            handle
                .join()
                .unwrap_or_else(|e| panic!("重建线程 panic: {e:?}")),
            "释放搜索守卫后原子重建应无占用冲突成功完成",
        );
        assert!(rebuild_summary.rebuilt);
        assert!(!rebuild_summary.cancelled);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn incremental_sync_cancel_resume_and_atomic_rebuild_roundtrip() {
        let (_temp, paths, synth) = setup_synthetic_fts_env();
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        // 1. 初始状态：未建库
        let before_status = must_ok(
            get_fts_status_with_paths(&paths, &viewer, &fts, None),
            "查询未建库状态",
        );
        assert_eq!(before_status.account_id, synth.account_id);
        assert!(!before_status.exists);
        assert!(!before_status.is_indexing);
        assert!(before_status.has_decrypted_db);
        assert!(before_status.needs_update);

        // 2. 第一批后协作式取消，验证断点进度保存与进度事件
        let fts_for_cb = fts.clone();
        let account_for_cb = synth.account_id.clone();
        let progress_events = Arc::new(Mutex::new(Vec::<FtsIndexProgressDto>::new()));
        let events_clone = Arc::clone(&progress_events);
        let cancelled_after_first = Arc::new(AtomicBool::new(false));
        let cancel_flag_cb = Arc::clone(&cancelled_after_first);

        let cb = move |dto: FtsIndexProgressDto| {
            if dto.phase == "incremental"
                && dto.batch_count >= 1
                && !cancel_flag_cb.swap(true, Ordering::SeqCst)
            {
                let cancelled = fts_for_cb.cancel_indexing(&account_for_cb);
                assert!(cancelled);
            }
            events_clone
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(dto);
        };

        let partial = must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput {
                    account_id: None,
                    rebuild: false,
                    batch_size: Some(2),
                },
                Some(&cb),
            ),
            "第一批后取消增量同步",
        );
        assert!(partial.cancelled);
        assert!(!partial.rebuilt);
        assert_eq!(partial.batches_processed, 1);
        assert!(partial.scanned_messages >= 2);
        {
            let recorded = progress_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(recorded.iter().any(|p| p.phase == "preparing"));
            assert!(recorded.iter().any(|p| p.phase == "incremental"));
            assert!(recorded.iter().any(|p| p.phase == "cancelled"));
        }

        // 无活跃任务时 cancel_fts_index 返回 false
        assert!(!must_ok(
            cancel_fts_index_with_paths(&paths, &fts, None),
            "无任务时取消应返回 false"
        ));

        // 3. 断点续建直至完成
        let resumed = must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput {
                    account_id: Some(synth.account_id.clone()),
                    rebuild: false,
                    batch_size: Some(2),
                },
                None,
            ),
            "断点续建应成功完成",
        );
        assert!(!resumed.cancelled);
        assert!(!resumed.rebuilt);
        assert!(resumed.total_indexed_messages >= partial.total_indexed_messages);

        let ready_status = must_ok(
            get_fts_status_with_paths(&paths, &viewer, &fts, None),
            "查询已就绪状态",
        );
        assert!(ready_status.exists);
        assert!(!ready_status.needs_update);
        assert_eq!(
            ready_status.indexed_messages,
            resumed.total_indexed_messages
        );
        assert!(ready_status.table_watermark_count >= 2);

        // 4. 原子全量重建与阶段进度验证
        let rebuild_phases = Arc::new(Mutex::new(Vec::<String>::new()));
        let phases_clone = Arc::clone(&rebuild_phases);
        let rebuild_cb = move |dto: FtsIndexProgressDto| {
            phases_clone
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(dto.phase);
        };
        let rebuilt = must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput {
                    account_id: None,
                    rebuild: true,
                    batch_size: Some(3),
                },
                Some(&rebuild_cb),
            ),
            "全量原子重建",
        );
        assert!(rebuilt.rebuilt);
        assert!(!rebuilt.cancelled);
        assert_eq!(
            rebuilt.total_indexed_messages,
            resumed.total_indexed_messages
        );
        let recorded_phases = rebuild_phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(recorded_phases.iter().any(|p| p == "rebuilding"));
        assert!(recorded_phases.iter().any(|p| p == "validating"));
        assert!(recorded_phases.iter().any(|p| p == "finalizing"));
        assert!(recorded_phases.iter().any(|p| p == "completed"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn search_fts_messages_supports_short_cjk_filters_and_session_title_fallback() {
        let (_temp, paths, synth) = setup_synthetic_fts_env();
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "建立测试索引",
        );

        // 1. 1 字中文短词 + FTS5 特殊字符防注入
        let one_char = must_ok(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "会 \"*():".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(20),
                    offset: Some(0),
                },
            ),
            "1 字 CJK 与特殊字符检索",
        );
        assert!(one_char.total_hits >= 1);
        assert!(one_char.hits.iter().all(|h| !h.session_title.is_empty()));

        // 2. 2 字中文短词 + session_id + sender_query + kind 多维筛选，校验 session_title 与 ViewerSessionDto 一致
        let two_char = must_ok(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "群聊".to_owned(),
                    session_id: Some(synth.group_session_id.clone()),
                    sender_query: Some("阿丽丝".to_owned()),
                    kind: Some("text".to_owned()),
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::Relevance,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "2 字 CJK 与多维筛选",
        );
        assert!(two_char.total_hits >= 1);
        assert!(
            two_char
                .hits
                .iter()
                .all(|h| h.session_id == synth.group_session_id && h.session_title == "研发合成测试群")
        );
        assert!(two_char.hits.iter().any(|h| {
            h.snippet_segments
                .iter()
                .any(|seg| seg.highlighted && seg.text.contains("群聊"))
        }));

        let bob_zstd = must_ok(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "压缩".to_owned(),
                    session_id: Some(synth.group_session_id.clone()),
                    sender_query: Some("Bob".to_owned()),
                    kind: Some("text".to_owned()),
                    start_timestamp: Some(1_764_317_400),
                    end_timestamp: Some(1_764_317_600),
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "跨分片 Zstd 压缩消息与时间区间筛选",
        );
        assert_eq!(bob_zstd.total_hits, 1);
        assert_eq!(bob_zstd.hits[0].session_title, "研发合成测试群");

        // 3. 纯 ASCII 前缀词检索（附件 report.pdf）
        let ascii_hits = must_ok(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "rep".to_owned(),
                    session_id: Some(synth.direct_session_id.clone()),
                    sender_query: None,
                    kind: Some("file".to_owned()),
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "ASCII 前缀检索",
        );
        assert_eq!(ascii_hits.total_hits, 1);
        assert_eq!(ascii_hits.hits[0].session_title, "阿丽丝(备注)");

        // 4. 非法时间范围校验
        let bad_range = must_err(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "群聊".to_owned(),
                    session_id: None,
                    sender_query: None,
                    kind: None,
                    start_timestamp: Some(2_000_000_000),
                    end_timestamp: Some(1_000_000_000),
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: None,
                    offset: None,
                },
            ),
            "起止时间倒挂应拦截",
        );
        assert_eq!(bad_range.code, "INVALID_ARGUMENT");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn session_messages_around_redacts_aes_key_and_handles_missing_session_or_account() {
        let (_temp, paths, synth) = setup_synthetic_fts_env();
        let viewer = ViewerState::default();
        let fts = FtsState::default();

        must_ok(
            sync_fts_index_with_paths(
                &paths,
                &viewer,
                &fts,
                &SyncFtsIndexInput::default(),
                None,
            ),
            "建立索引供锚点跳转",
        );

        let search_res = must_ok(
            search_fts_messages_with_paths(
                &paths,
                &viewer,
                &fts,
                &SearchFtsMessagesInput {
                    account_id: None,
                    query: "群聊".to_owned(),
                    session_id: Some(synth.group_session_id.clone()),
                    sender_query: None,
                    kind: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    sort_by: FtsSortByDto::TimestampDesc,
                    limit: Some(10),
                    offset: Some(0),
                },
            ),
            "检索锚点消息",
        );
        let target_hit = search_res
            .hits
            .get(2)
            .unwrap_or_else(|| panic!("应至少命中 3 条群聊消息"));

        let around = must_ok(
            get_session_messages_around_with_paths(
                &paths,
                &viewer,
                &GetSessionMessagesAroundInput {
                    session_id: target_hit.session_id.clone(),
                    anchor: TimelineCursor {
                        timestamp: target_hit.timestamp,
                        local_id: target_hit.local_id,
                        shard: Some(target_hit.shard.clone()),
                    },
                    before: Some(2),
                    after: Some(2),
                },
            ),
            "拉取锚点上下文窗口",
        );
        assert!(around.anchor_found);
        assert_ne!(around.messages.len(), 0);
        assert!(around.messages.iter().any(|m| {
            m.local_id == target_hit.local_id && m.shard == target_hit.shard
        }));
        for pair in around.messages.windows(2) {
            assert!(pair[0].timestamp <= pair[1].timestamp);
        }

        // 验证映射复用彻底剥离 Image.aes_key 与拦截 Quote XML/aeskey 泄漏
        let img_dto = viewer::map_record_to_viewer_dto(RichMessageRecord {
            record: MessageRecord {
                local_id: 77,
                server_id: 7700,
                session_id: synth.direct_session_id.clone(),
                sender_id: synth.wxid.clone(),
                sender_name: "我".to_owned(),
                is_self: true,
                timestamp: 1_764_319_000,
                kind: MessageKind::Image,
                text: "[图片]".to_owned(),
            },
            shard: "message_0.db::Msg_test".to_owned(),
            raw_type: 3,
            full_local_type: 3,
            compress_flag: 0,
            was_zstd_compressed: false,
            content: ParsedContent::Image {
                md5: Some("0123456789abcdef0123456789abcdef".to_owned()),
                aes_key: Some("TOP_SECRET_IMAGE_AES_KEY".to_owned()),
                length: Some(2048),
                thumb_length: Some(256),
                local_file_stem: None,
            },
        });
        let img_json = must_ok(serde_json::to_string(&img_dto), "序列化图片 DTO");
        assert!(!img_json.contains("aes_key"));
        assert!(!img_json.contains("TOP_SECRET_IMAGE_AES_KEY"));

        let quote_dto = viewer::map_record_to_viewer_dto(RichMessageRecord {
            record: MessageRecord {
                local_id: 78,
                server_id: 7800,
                session_id: synth.direct_session_id.clone(),
                sender_id: synth.wxid.clone(),
                sender_name: "我".to_owned(),
                is_self: true,
                timestamp: 1_764_319_001,
                kind: MessageKind::Quote,
                text: "<msg><appmsg><title>收到</title><aeskey>QUOTE_LEAK_KEY</aeskey></appmsg></msg>"
                    .to_owned(),
            },
            shard: "message_0.db::Msg_test".to_owned(),
            raw_type: 49,
            full_local_type: 49,
            compress_flag: 0,
            was_zstd_compressed: false,
            content: ParsedContent::Quote {
                text: "收到".to_owned(),
                quoted_sender: Some("阿丽丝".to_owned()),
                quoted_content: "<msg><img aeskey=\"QUOTE_LEAK_KEY\" /></msg>".to_owned(),
                quoted_server_id: Some(12),
                quoted_type: Some(3),
            },
        });
        let quote_json = must_ok(serde_json::to_string(&quote_dto), "序列化引用 DTO");
        assert!(!quote_json.contains("QUOTE_LEAK_KEY"));
        assert!(!quote_json.contains("<msg"));

        // 不存在会话返回 SESSION_NOT_FOUND
        let missing_session = must_err(
            get_session_messages_around_with_paths(
                &paths,
                &viewer,
                &GetSessionMessagesAroundInput {
                    session_id: "wxid_synthetic_missing_chat".to_owned(),
                    anchor: TimelineCursor {
                        timestamp: 1_764_316_800,
                        local_id: 1,
                        shard: None,
                    },
                    before: Some(5),
                    after: Some(5),
                },
            ),
            "不存在会话必须返回 SESSION_NOT_FOUND",
        );
        assert_eq!(missing_session.code, "SESSION_NOT_FOUND");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sanitized_errors_cover_inactive_account_missing_db_and_fts_codes() {
        let temp = must_ok(TempDir::new(), "临时目录");
        let paths = test_paths_for(temp.path());
        let viewer = ViewerState::default();
        let fts = FtsState::default();
        let _ = must_ok(config::load_global_config_with_paths(&paths), "初始化默认配置");

        // 1. 无激活账号 -> ACCOUNT_NOT_ACTIVE
        assert_eq!(
            must_err(
                get_fts_status_with_paths(&paths, &viewer, &fts, None),
                "无激活账号查状态"
            )
            .code,
            "ACCOUNT_NOT_ACTIVE"
        );
        assert_eq!(
            must_err(
                sync_fts_index_with_paths(
                    &paths,
                    &viewer,
                    &fts,
                    &SyncFtsIndexInput::default(),
                    None
                ),
                "无激活账号建索引"
            )
            .code,
            "ACCOUNT_NOT_ACTIVE"
        );
        assert_eq!(
            must_err(
                search_fts_messages_with_paths(
                    &paths,
                    &viewer,
                    &fts,
                    &SearchFtsMessagesInput {
                        account_id: None,
                        query: "测试".to_owned(),
                        session_id: None,
                        sender_query: None,
                        kind: None,
                        start_timestamp: None,
                        end_timestamp: None,
                        sort_by: FtsSortByDto::TimestampDesc,
                        limit: None,
                        offset: None,
                    }
                ),
                "无激活账号检索"
            )
            .code,
            "ACCOUNT_NOT_ACTIVE"
        );
        assert_eq!(
            must_err(
                get_session_messages_around_with_paths(
                    &paths,
                    &viewer,
                    &GetSessionMessagesAroundInput {
                        session_id: "wxid_synthetic_alice".to_owned(),
                        anchor: TimelineCursor {
                            timestamp: 100,
                            local_id: 1,
                            shard: None
                        },
                        before: None,
                        after: None,
                    }
                ),
                "无激活账号锚点查询"
            )
            .code,
            "ACCOUNT_NOT_ACTIVE"
        );

        // 2. 激活账号但缺失明文库 -> DECRYPTED_DB_MISSING
        let mut cfg = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg.active_account_id = Some("wxid_synthetic_no_db".to_owned());
        must_ok(config::save_global_config_with_paths(&paths, cfg), "保存账号");

        assert_eq!(
            must_err(
                get_fts_status_with_paths(&paths, &viewer, &fts, None),
                "无明文库查状态"
            )
            .code,
            "DECRYPTED_DB_MISSING"
        );
        assert_eq!(
            must_err(
                sync_fts_index_with_paths(
                    &paths,
                    &viewer,
                    &fts,
                    &SyncFtsIndexInput::default(),
                    None
                ),
                "无明文库建索引"
            )
            .code,
            "DECRYPTED_DB_MISSING"
        );
        assert_eq!(
            must_err(
                search_fts_messages_with_paths(
                    &paths,
                    &viewer,
                    &fts,
                    &SearchFtsMessagesInput {
                        account_id: None,
                        query: "测试".to_owned(),
                        session_id: None,
                        sender_query: None,
                        kind: None,
                        start_timestamp: None,
                        end_timestamp: None,
                        sort_by: FtsSortByDto::TimestampDesc,
                        limit: None,
                        offset: None,
                    }
                ),
                "无明文库检索"
            )
            .code,
            "DECRYPTED_DB_MISSING"
        );

        // 3. 脱敏结构化错误码与提示校验
        let busy = AppError::fts_index_busy();
        assert_eq!(busy.code, "FTS_INDEX_BUSY");
        assert!(!busy.message.is_empty() && !busy.hint.is_empty());

        let not_ready = AppError::fts_not_ready();
        assert_eq!(not_ready.code, "FTS_NOT_READY");
        assert!(!not_ready.message.is_empty() && !not_ready.hint.is_empty());
    }
}
