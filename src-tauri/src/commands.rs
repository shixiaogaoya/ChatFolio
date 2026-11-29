//! Tauri v2 IPC 命令定义与 M0 核心底座状态汇总。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use memotrace_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use memotrace_core_db::{ContactInfo, MAX_FORWARD_DEPTH, ZSTD_MAGIC};
use memotrace_core_export::ExportFormat;
use memotrace_core_key::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, MIN_PROCESS_READ_ACCESS, ScanControl,
};
use memotrace_core_media::{
    SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE, V2_HEADER_PREFIX,
    WXAM_HEADER_PREFIX,
};
use serde::Serialize;
use tauri::Emitter;

use crate::config::{self, GlobalConfig};
use crate::error::AppError;
use crate::export::{
    self, ExportSessionItemDto, ExportState, ExportableAccountDto, HtmlExportReportDto,
    JsonExportReportDto, MarkdownExportReportDto, RunHtmlExportInput, RunJsonExportInput,
    RunMarkdownExportInput,
};
use crate::fts::{
    self, FtsSearchResponseDto, FtsState, FtsStatusDto, FtsSyncSummaryDto,
    GetSessionMessagesAroundInput, SearchFtsMessagesInput, SyncFtsIndexInput,
    ViewerMessageAroundDto,
};
use crate::setup::{
    self, DecryptRunSummaryDto, ExternalProviderItem, ImportManualKeyInput,
    RunExternalProviderInput, RunInitialDecryptInput, ScanAccountKeyInput, ScanProgressDto,
    SetupAccountItem, SetupErrorDto, VaultSummaryDto,
};
use crate::sync::{
    self, CleanMediaCacheInput, IncrementalSyncReportDto, MediaCacheCleanReportDto,
    MediaCacheStatsDto, RunIncrementalSyncInput, SyncOverviewDto,
};
use crate::viewer::{
    self, AttachmentMetaDto, GetSessionMessagesInput, ResolveViewerImageInput,
    ResolveViewerVoiceInput, ResolvedMediaDto, ViewerAccountContextDto, ViewerMessagePageDto,
    ViewerSessionDto, ViewerState,
};

/// 管理正在运行中的只读扫 Key 取消句柄，避免重复并发扫描并支持协作式中止。
#[derive(Default)]
pub struct ActiveScanState {
    slot: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl ActiveScanState {
    fn begin(&self) -> Result<ScanSlotGuard, SetupErrorDto> {
        let mut guard = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return Err(SetupErrorDto {
                code: "SCAN_IN_PROGRESS".to_owned(),
                message: "当前已有只读内存扫描任务正在运行。".to_owned(),
                hint: "请等待当前扫描完成，或先点击「中止扫描」后再重新发起。".to_owned(),
            });
        }
        let flag = Arc::new(AtomicBool::new(false));
        *guard = Some(Arc::clone(&flag));
        Ok(ScanSlotGuard {
            slot: Arc::clone(&self.slot),
            flag,
        })
    }

    fn cancel(&self) -> bool {
        let guard = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(flag) = guard.as_ref() {
            flag.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

struct ScanSlotGuard {
    slot: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    flag: Arc<AtomicBool>,
}

impl Drop for ScanSlotGuard {
    fn drop(&mut self) {
        let mut guard = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = guard.as_ref()
            && Arc::ptr_eq(current, &self.flag)
        {
            *guard = None;
        }
    }
}

/// 单个 M0 核心 crate 的就绪状态描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoreCapabilityStatus {
    pub module: String,
    pub status: String,
    pub detail: String,
}

/// 桌面宿主壳层及底层能力状态汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppShellStatus {
    pub app_version: String,
    pub platform: String,
    pub default_workspace_dir: String,
    pub active_config_path: String,
    pub core_capabilities: Vec<CoreCapabilityStatus>,
}

fn collect_core_capabilities() -> Vec<CoreCapabilityStatus> {
    let export_formats = [
        format!("{:?}", ExportFormat::Html),
        format!("{:?}", ExportFormat::Markdown),
        format!("{:?}", ExportFormat::Json),
    ]
    .join(" / ");

    vec![
        CoreCapabilityStatus {
            module: "memotrace-core-crypto".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "SQLCipher 4 页 {SQLCIPHER4_PAGE_SIZE}B / 盐 {SALT_SIZE}B / PBKDF2 {PBKDF2_ROUNDS} / 保留区 {RESERVE_SIZE}B"
            ),
        },
        CoreCapabilityStatus {
            module: "memotrace-core-key".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "最小只读权限 0x{MIN_PROCESS_READ_ACCESS:04x} / Provider 协议 v{KEY_REQUEST_SCHEMA_VERSION} / 超时 {DEFAULT_PROVIDER_TIMEOUT_SEC}s"
            ),
        },
        CoreCapabilityStatus {
            module: "memotrace-core-db".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "SQLite 只读连接 / Zstd 魔数 {ZSTD_MAGIC:02x?} / 合并转发最大深度 {MAX_FORWARD_DEPTH}"
            ),
        },
        CoreCapabilityStatus {
            module: "memotrace-core-media".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "V2={V2_HEADER_PREFIX:02x?} / WxAM={WXAM_HEADER_PREFIX:02x?} / SILK={SILK_WAV_SAMPLE_RATE}Hz {SILK_WAV_BITS_PER_SAMPLE}bit {SILK_WAV_CHANNELS}ch"
            ),
        },
        CoreCapabilityStatus {
            module: "memotrace-core-export".to_owned(),
            status: "ready".to_owned(),
            detail: format!("支持离线导出格式：{export_formats}"),
        },
    ]
}

/// 返回桌面宿主状态与 5 个 M0 核心 crate 就绪信息。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_app_shell_status(app_handle: tauri::AppHandle) -> Result<AppShellStatus, String> {
    let default_workspace_dir = config::get_default_workspace_dir()?;
    let active_config_path = config::resolve_active_config_path()?;

    Ok(AppShellStatus {
        app_version: app_handle.package_info().version.to_string(),
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        default_workspace_dir,
        active_config_path: active_config_path.to_string_lossy().into_owned(),
        core_capabilities: collect_core_capabilities(),
    })
}

/// 返回系统默认的本地工作目录路径。
#[tauri::command]
pub fn get_default_workspace_dir() -> Result<String, String> {
    config::get_default_workspace_dir()
}

/// 加载当前生效的 `GlobalConfig`（首次启动自动生成默认配置）。
#[tauri::command]
pub fn load_global_config() -> Result<GlobalConfig, String> {
    config::load_global_config()
}

/// 校验并原子持久化 `GlobalConfig`（保持 `Result<GlobalConfig, String>` 兼容签名，关键配置变更时释放旧 `ViewerSession`）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn save_global_config(
    viewer_state: tauri::State<'_, ViewerState>,
    config: GlobalConfig,
) -> Result<GlobalConfig, String> {
    viewer::save_global_config_with_viewer(config, viewer_state.inner())
}

async fn run_blocking_setup<F, T>(task: F) -> Result<T, AppError>
where
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|err| AppError::internal_task_error(err.to_string()))?
}

/// 聚合探测本机多账号、可选离线 `xwechat_files` 目录与已有保险库账号。
#[tauri::command]
pub async fn discover_setup_accounts(
    offline_dir: Option<String>,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    run_blocking_setup(move || setup::discover_setup_accounts(offline_dir.as_deref())).await
}

/// 扫描 `<workspace_dir>/providers/` 与安装目录 `providers/` 下外部扩展清单。
#[tauri::command]
pub async fn list_external_providers() -> Result<Vec<ExternalProviderItem>, SetupErrorDto> {
    run_blocking_setup(setup::list_external_providers).await
}

/// 执行本机 `0x0410` 只读内存扫 Key，支持进度事件推送与协作式中止，验真通过后保存至 `vault.dpapi`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn scan_account_key(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ActiveScanState>,
    input: ScanAccountKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let slot_guard = state.begin()?;
    run_blocking_setup(move || {
        let active_guard = slot_guard;
        let cancel_flag = Arc::clone(&active_guard.flag);
        let emitter_handle = app_handle.clone();
        let on_progress = move |progress: memotrace_core_key::ScanProgress| {
            let dto = ScanProgressDto::from(progress);
            let _ = emitter_handle.emit("setup:scan-progress", &dto);
        };
        let control = ScanControl::with_cancel_and_progress(Some(&cancel_flag), Some(&on_progress));
        let result = setup::scan_account_key_with_control(&input, &control);
        drop(active_guard);
        result
    })
    .await
}

/// 协作式中止正在运行中的只读内存扫 Key 任务；若当前无任务则返回 `false`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn cancel_account_key_scan(state: tauri::State<'_, ActiveScanState>) -> Result<bool, SetupErrorDto> {
    Ok(state.cancel())
}

/// 弹出原生系统文件夹选择框并返回选定的本地绝对路径（取消选择返回 `Ok(None)`）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn pick_directory(
    window: tauri::WebviewWindow,
    title: Option<String>,
    initial_dir: Option<String>,
) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new().set_parent(&window);
    if let Some(title_text) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        dialog = dialog.set_title(title_text);
    }
    if let Some(dir_text) = initial_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(dir_text);
        if candidate.is_dir() {
            dialog = dialog.set_directory(candidate);
        }
    }
    Ok(dialog
        .pick_folder()
        .await
        .map(|handle| handle.path().to_string_lossy().into_owned()))
}

/// 手动导入单主密钥或 `KeySet` JSON（及可选离线 V2 媒体密钥），验真后保存至 `vault.dpapi`。
#[tauri::command]
pub async fn import_manual_key(
    input: ImportManualKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    run_blocking_setup(move || setup::import_manual_key(&input)).await
}

/// 在用户显式确认后调用外部 `KeyProvider` CLI 扩展获取密钥并验真入库。
#[tauri::command]
pub async fn run_external_key_provider(
    input: RunExternalProviderInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    run_blocking_setup(move || setup::run_external_key_provider(&input)).await
}

/// 读取并复验指定账号的 `vault.dpapi`，不存在时返回 `Ok(None)`。
#[tauri::command]
pub async fn inspect_account_vault(
    account_id: String,
    db_storage_dir: Option<String>,
) -> Result<Option<VaultSummaryDto>, SetupErrorDto> {
    run_blocking_setup(move || {
        setup::inspect_account_vault(&account_id, db_storage_dir.as_deref())
    })
    .await
}

/// 基于 `vault.dpapi` 复验执行首次（或全量）并行增量解密并原子激活当前账号；
/// 执行前先获取目标账号 `FtsDecryptGuard` 与 `AccountWriteGuard` 排空在途只读/检索请求并释放句柄。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_initial_decrypt(
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    input: RunInitialDecryptInput,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || {
        setup::run_initial_decrypt_with_viewer_and_fts(&input, &viewer, &fts)
    })
    .await
}

/// 校验并原子切换 `GlobalConfig.active_account_id`，同时释放旧 `ViewerSession` 只读句柄。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn switch_active_account(
    viewer_state: tauri::State<'_, ViewerState>,
    account_id: String,
) -> Result<GlobalConfig, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || setup::switch_active_account_with_viewer(&account_id, &viewer)).await
}

// ---------------------------------------------------------------------------
// add-chat-viewer 9 个只读聊天浏览与受控二进制媒体 IPC 命令
// ---------------------------------------------------------------------------

/// 获取当前激活账号只读浏览上下文摘要与附属库就绪状态。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_viewer_account_context(
    viewer_state: tauri::State<'_, ViewerState>,
) -> Result<ViewerAccountContextDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::get_viewer_account_context(&viewer)).await
}

/// 列出当前激活账号的聊天会话列表（支持本地关键字过滤）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn list_viewer_sessions(
    viewer_state: tauri::State<'_, ViewerState>,
    query: Option<String>,
) -> Result<Vec<ViewerSessionDto>, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::list_viewer_sessions(&viewer, query.as_deref())).await
}

/// 跨分片稳定倒序分页查询会话消息并输出剥离 `aes_key` 的脱敏 DTO。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_session_messages(
    viewer_state: tauri::State<'_, ViewerState>,
    input: GetSessionMessagesInput,
) -> Result<ViewerMessagePageDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::get_session_messages(&viewer, &input)).await
}

/// 查询联系人备注、昵称与头像元数据。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_viewer_contact(
    viewer_state: tauri::State<'_, ViewerState>,
    username: String,
) -> Result<Option<ContactInfo>, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::get_viewer_contact(&viewer, &username)).await
}

/// 查询脱敏附件元数据（绝不向前端暴露磁盘绝对路径）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_attachment_metadata(
    viewer_state: tauri::State<'_, ViewerState>,
    md5: String,
) -> Result<Option<AttachmentMetaDto>, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::get_attachment_metadata(&viewer, &md5)).await
}

/// 从 `head_image.db` 读取联系人本地头像原始二进制字节流。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_contact_avatar(
    viewer_state: tauri::State<'_, ViewerState>,
    username: String,
) -> Result<tauri::ipc::Response, AppError> {
    let viewer = viewer_state.inner().clone();
    let bytes =
        run_blocking_setup(move || viewer::get_contact_avatar_bytes(&viewer, &username)).await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// 按需懒解码图片或本地 `Emoji`（支持 `variant = "thumb" | "original"`、V2 样本验真与 `WxAM` 诚实降级）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn resolve_viewer_image(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerImageInput,
) -> Result<ResolvedMediaDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::resolve_viewer_image(&viewer, &input)).await
}

/// 按需懒解码语音 `SILK v3` 为 `24kHz WAV` 并去重缓存。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn resolve_viewer_voice(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerVoiceInput,
) -> Result<ResolvedMediaDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::resolve_viewer_voice(&viewer, &input)).await
}

/// 经严格白名单校验从当前激活账号 `media-cache/` 读取已解码媒体原始字节流。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn read_cached_media(
    viewer_state: tauri::State<'_, ViewerState>,
    cache_key: String,
) -> Result<tauri::ipc::Response, AppError> {
    let viewer = viewer_state.inner().clone();
    let bytes =
        run_blocking_setup(move || viewer::read_cached_media_bytes(&viewer, &cache_key)).await?;
    Ok(tauri::ipc::Response::new(bytes))
}

// ---------------------------------------------------------------------------
// add-fts-search 5 个独立 fts.db 全文检索与锚点上下文 IPC 命令
// ---------------------------------------------------------------------------

/// 只读探测指定账号（或当前激活账号）`fts.db` 索引状态。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_fts_status(
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    account_id: Option<String>,
) -> Result<FtsStatusDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || fts::get_fts_status(&viewer, &fts, account_id.as_deref())).await
}

/// 增量同步或原子全量重建 `fts.db`，并经 `fts:index-progress` 实时推送进度事件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn sync_fts_index(
    app_handle: tauri::AppHandle,
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    input: SyncFtsIndexInput,
) -> Result<FtsSyncSummaryDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || fts::sync_fts_index(&app_handle, &viewer, &fts, &input)).await
}

/// 协作式中止指定账号（或当前激活账号）正在执行的 `fts.db` 索引构建任务。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn cancel_fts_index(
    fts_state: tauri::State<'_, FtsState>,
    account_id: Option<String>,
) -> Result<bool, AppError> {
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || fts::cancel_fts_index(&fts, account_id.as_deref())).await
}

/// 只读执行独立 `fts.db` 全文检索并返回脱敏高亮分段与会话标题。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn search_fts_messages(
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    input: SearchFtsMessagesInput,
) -> Result<FtsSearchResponseDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || fts::search_fts_messages(&viewer, &fts, &input)).await
}

/// 围绕锚点拉取同会话上下文窗口并映射为剥离 `aes_key` 的脱敏消息列表。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_session_messages_around(
    viewer_state: tauri::State<'_, ViewerState>,
    input: GetSessionMessagesAroundInput,
) -> Result<ViewerMessageAroundDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || fts::get_session_messages_around(&viewer, &input)).await
}

// ---------------------------------------------------------------------------
// add-sync-manager 4 个增量同步与媒体缓存管理 IPC 命令
// ---------------------------------------------------------------------------

/// 只读聚合查询当前账号增量同步状态、源库差异预检、`fts.db` 状态与媒体缓存统计。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_sync_overview(
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    account_id: Option<String>,
) -> Result<SyncOverviewDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || sync::get_sync_overview(&viewer, &fts, account_id.as_deref())).await
}

/// 按固定无环锁序（先 `FtsState` 排他锁，再 `ViewerState::acquire_write_guard`）执行增量同步并可选联动更新 `fts.db`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_incremental_sync(
    app_handle: tauri::AppHandle,
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    input: RunIncrementalSyncInput,
) -> Result<IncrementalSyncReportDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    run_blocking_setup(move || sync::run_incremental_sync(&app_handle, &viewer, &fts, &input))
        .await
}

/// 纯只读统计指定账号（或当前激活账号）`media-cache/` 占用情况。
#[tauri::command]
pub async fn get_media_cache_stats(
    account_id: Option<String>,
) -> Result<MediaCacheStatsDto, AppError> {
    run_blocking_setup(move || sync::get_media_cache_stats(account_id.as_deref())).await
}

/// 获取 `ViewerState::acquire_write_guard` 防竞争后按范围安全清理账号 `media-cache/`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn clean_media_cache(
    viewer_state: tauri::State<'_, ViewerState>,
    input: CleanMediaCacheInput,
) -> Result<MediaCacheCleanReportDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || sync::clean_media_cache(&viewer, &input)).await
}

// ---------------------------------------------------------------------------
// add-html-export 4 个离线分片 HTML 导出 IPC 命令
// ---------------------------------------------------------------------------

/// 枚举工作区内可导出账号概览列表。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn list_exportable_accounts(
    viewer_state: tauri::State<'_, ViewerState>,
) -> Result<Vec<ExportableAccountDto>, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::list_exportable_accounts(&viewer)).await
}

/// 持 `ViewerState` 只读守卫列出指定账号的聊天会话供单账号导出勾选。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn list_export_account_sessions(
    viewer_state: tauri::State<'_, ViewerState>,
    account_id: String,
) -> Result<Vec<ExportSessionItemDto>, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::list_export_account_sessions(&viewer, &account_id)).await
}

/// 在 `ExportState` 全局互斥保护下执行纯 `file://` 分片离线 HTML 导出并推送 `"export:progress"` 事件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_html_export(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ExportState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: RunHtmlExportInput,
) -> Result<HtmlExportReportDto, AppError> {
    let export_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::run_html_export(&app_handle, &export_state, &viewer, &input))
        .await
}

/// 在 `ExportState` 全局互斥保护下执行离线 Markdown 归档导出并推送 `"export:progress"` 事件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_markdown_export(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ExportState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: RunMarkdownExportInput,
) -> Result<MarkdownExportReportDto, AppError> {
    let export_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || {
        export::run_markdown_export(&app_handle, &export_state, &viewer, &input)
    })
    .await
}

/// 在 `ExportState` 全局互斥保护下执行结构化增量游标 JSON 导出并推送 `"export:progress"` 事件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_json_export(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ExportState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: RunJsonExportInput,
) -> Result<JsonExportReportDto, AppError> {
    let export_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::run_json_export(&app_handle, &export_state, &viewer, &input))
        .await
}

/// 协作式中止当前运行中的离线导出任务；若当前无任务则返回 `false`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn cancel_export(state: tauri::State<'_, ExportState>) -> Result<bool, AppError> {
    let export_state = state.inner().clone();
    run_blocking_setup(move || Ok(export::cancel_export(&export_state))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_capabilities_cover_all_five_m0_crates() {
        let caps = collect_core_capabilities();
        assert_eq!(caps.len(), 5);
        let names: Vec<&str> = caps.iter().map(|item| item.module.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "memotrace-core-crypto",
                "memotrace-core-key",
                "memotrace-core-db",
                "memotrace-core-media",
                "memotrace-core-export",
            ]
        );
        assert!(caps.iter().all(|item| item.status == "ready" && !item.detail.is_empty()));
    }
}
