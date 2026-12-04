//! Tauri v2 IPC 命令定义与 M0 核心底座状态汇总。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chatfolio_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use chatfolio_core_db::{AnnualReportData, ChatStatsReport, ContactInfo, MAX_FORWARD_DEPTH, ZSTD_MAGIC};
use chatfolio_core_export::ExportFormat;
use chatfolio_core_key::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, MIN_PROCESS_READ_ACCESS, ScanControl,
};
use chatfolio_core_media::{
    SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE, V2_HEADER_PREFIX,
    WXAM_HEADER_PREFIX,
};
use serde::Serialize;
use tauri::{Emitter, Manager};

use crate::ai_analysis::{
    self, AiAnalysisConfigDto, AiAnalysisPreviewDto, AiAnalysisResultDto, AiAnalysisState,
    AiConnectionTestDto, AiModelCatalogDto, PrepareAiAnalysisPreviewInput, RunAiAnalysisInput,
    SaveAiAnalysisConfigInput, TestAiConnectionInput,
};
use crate::analytics::{
    self, AnnualReportExportReportDto, AnnualReportQueryInput, ChatStatsQueryInput,
    ExportAnnualReportHtmlInput,
};
use crate::config::{self, GlobalConfig};
use crate::error::AppError;
use crate::export::{
    self, AiCorpusExportReportDto, AiCorpusPreviewDto, ExportSessionItemDto, ExportState,
    ExportableAccountDto, HtmlExportReportDto, JsonExportReportDto, MarkdownExportReportDto,
    OfficeExportReportDto, PreviewAiCorpusInput, RunAiCorpusExportInput, RunHtmlExportInput,
    RunJsonExportInput, RunMarkdownExportInput, RunOfficeExportInput,
};
use crate::ffmpeg::{self, FfmpegSource};
use crate::fts::{
    self, FtsSearchResponseDto, FtsState, FtsStatusDto, FtsSyncSummaryDto,
    GetSessionMessagesAroundInput, SearchFtsMessagesInput, SyncFtsIndexInput,
    ViewerMessageAroundDto,
};
use crate::live_sync::{LiveSyncManager, LiveSyncStatusDto};
use crate::portable::{self, RuntimeMode};
use crate::setup::{
    self, DecryptRunSummaryDto, ExternalProviderItem, ImportManualKeyInput,
    ImportPlaintextDbDirInput, ImportPlaintextDbResultDto, KeyRulesDiagnosticsDto,
    RunExternalProviderInput, RunInitialDecryptInput, ScanAccountKeyInput, ScanProgressDto,
    SetupAccountItem, SetupErrorDto, VaultSummaryDto,
};
use crate::sync::{
    self, CleanMediaCacheInput, IncrementalSyncReportDto, MediaCacheCleanReportDto,
    MediaCacheStatsDto, RunIncrementalSyncInput, SyncOverviewDto,
};
use crate::updater::{
    self, BuildFlavor, CheckUpdateInput, InstallUpdateInput, UpdateCheckResultDto,
    UpdateInstallResultDto, UpdaterState, UpdaterStatusDto,
};
use crate::viewer::{
    self, AttachmentActionResult, AttachmentMetaDto, GetSessionMessagesInput,
    ResolveViewerAttachmentInput, ResolveViewerImageInput, ResolveViewerVideoInput,
    ResolveViewerVoiceInput, ResolvedAttachmentDto, ResolvedMediaDto, ResolvedVideoDto,
    SaveCachedMediaInput, SaveCachedMediaResult, SaveViewerAttachmentInput,
    ViewerAccountContextDto, ViewerMessagePageDto, ViewerSessionDto, ViewerState,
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
    pub build_flavor: BuildFlavor,
    pub default_workspace_dir: String,
    pub active_config_path: String,
    pub core_capabilities: Vec<CoreCapabilityStatus>,
    pub ffmpeg_source: FfmpegSource,
    pub ffmpeg_available: bool,
    pub runtime_mode: RuntimeMode,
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
            module: "chatfolio-core-crypto".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "SQLCipher 4 页 {SQLCIPHER4_PAGE_SIZE}B / 盐 {SALT_SIZE}B / PBKDF2 {PBKDF2_ROUNDS} / 保留区 {RESERVE_SIZE}B"
            ),
        },
        CoreCapabilityStatus {
            module: "chatfolio-core-key".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "最小只读权限 0x{MIN_PROCESS_READ_ACCESS:04x} / Provider 协议 v{KEY_REQUEST_SCHEMA_VERSION} / 超时 {DEFAULT_PROVIDER_TIMEOUT_SEC}s"
            ),
        },
        CoreCapabilityStatus {
            module: "chatfolio-core-db".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "SQLite 只读连接 / Zstd 魔数 {ZSTD_MAGIC:02x?} / 合并转发最大深度 {MAX_FORWARD_DEPTH}"
            ),
        },
        CoreCapabilityStatus {
            module: "chatfolio-core-media".to_owned(),
            status: "ready".to_owned(),
            detail: format!(
                "V2={V2_HEADER_PREFIX:02x?} / WxAM={WXAM_HEADER_PREFIX:02x?} / SILK={SILK_WAV_SAMPLE_RATE}Hz {SILK_WAV_BITS_PER_SAMPLE}bit {SILK_WAV_CHANNELS}ch"
            ),
        },
        CoreCapabilityStatus {
            module: "chatfolio-core-export".to_owned(),
            status: "ready".to_owned(),
            detail: format!("支持离线导出格式：{export_formats}"),
        },
    ]
}

#[cfg_attr(not(test), allow(dead_code))]
fn build_app_shell_status_with_paths(
    app_version: String,
    paths: &config::ConfigPaths,
    exe_dir: Option<&Path>,
) -> Result<AppShellStatus, String> {
    build_app_shell_status_with_sources(app_version, paths, exe_dir, None)
}

fn build_app_shell_status_with_sources(
    app_version: String,
    paths: &config::ConfigPaths,
    exe_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<AppShellStatus, String> {
    let default_workspace_dir = paths.default_workspace_dir.to_string_lossy().into_owned();
    let active_config_path = config::resolve_active_config_path_with_paths(paths)?;
    let configured_ffmpeg = if active_config_path.is_file() {
        config::load_global_config_with_paths(paths)
            .ok()
            .and_then(|cfg| cfg.ffmpeg_path)
    } else {
        None
    };
    let effective_ffmpeg = ffmpeg::resolve_effective_ffmpeg_with_sources(
        configured_ffmpeg.as_deref(),
        exe_dir,
        path_env,
    );
    let runtime_mode = portable::detect_runtime_mode_in_dir(exe_dir);

    Ok(AppShellStatus {
        app_version,
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        build_flavor: updater::current_build_flavor(),
        default_workspace_dir,
        active_config_path: active_config_path.to_string_lossy().into_owned(),
        core_capabilities: collect_core_capabilities(),
        ffmpeg_available: effective_ffmpeg.is_available(),
        ffmpeg_source: effective_ffmpeg.source,
        runtime_mode,
    })
}

/// 返回桌面宿主状态与 5 个 M0 核心 crate 就绪信息。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_app_shell_status(app_handle: tauri::AppHandle) -> Result<AppShellStatus, String> {
    let paths = config::resolve_config_paths()?;
    let exe_dir = ffmpeg::current_exe_dir();
    let path_env = std::env::var_os("PATH");
    build_app_shell_status_with_sources(
        app_handle.package_info().version.to_string(),
        &paths,
        exe_dir.as_deref(),
        path_env.as_deref(),
    )
}

/// 返回系统默认的本地工作目录路径。
#[tauri::command]
pub fn get_default_workspace_dir() -> Result<String, String> {
    config::get_default_workspace_dir()
}

/// 返回系统下载目录下的默认导出目录（`<Downloads>\ChatFolio-Export`），不提前创建目录。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_default_export_dir(app: tauri::AppHandle) -> Result<String, AppError> {
    let download_dir = app.path().download_dir().map_err(|err| {
        AppError::new(
            "EXPORT_DIR_UNAVAILABLE",
            format!("无法获取系统下载目录：{err}"),
            "请手动选择或填写一个独立的本地导出目录。",
        )
    })?;
    Ok(download_dir
        .join("ChatFolio-Export")
        .to_string_lossy()
        .into_owned())
}

/// 加载当前生效的 `GlobalConfig`（首次启动自动生成默认配置）。
#[tauri::command]
pub fn load_global_config() -> Result<GlobalConfig, String> {
    config::load_global_config()
}

/// 校验并原子持久化 `GlobalConfig`（保持 `Result<GlobalConfig, String>` 兼容签名，关键配置变更时释放旧 `ViewerSession` 并重配实时同步）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn save_global_config(
    viewer_state: tauri::State<'_, ViewerState>,
    live_sync: tauri::State<'_, LiveSyncManager>,
    config: GlobalConfig,
) -> Result<GlobalConfig, String> {
    let saved = viewer::save_global_config_with_viewer(config, viewer_state.inner())?;
    live_sync.reconfigure();
    Ok(saved)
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
#[allow(clippy::needless_pass_by_value)]
pub async fn discover_setup_accounts(
    viewer_state: tauri::State<'_, ViewerState>,
    offline_dir: Option<String>,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || setup::discover_setup_accounts_with_viewer(offline_dir.as_deref(), &viewer)).await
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
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: ScanAccountKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let slot_guard = state.begin()?;
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let active_guard = slot_guard;
        let cancel_flag = Arc::clone(&active_guard.flag);
        let emitter_handle = app_handle.clone();
        let on_progress = move |progress: chatfolio_core_key::ScanProgress| {
            let dto = ScanProgressDto::from(progress);
            let _ = emitter_handle.emit("setup:scan-progress", &dto);
        };
        let control = ScanControl::with_cancel_and_progress(Some(&cancel_flag), Some(&on_progress));
        let result = setup::scan_account_key_with_control(&input, &control);
        drop(active_guard);
        if result.is_ok() {
            live_sync_mgr.reconfigure();
        }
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
#[allow(clippy::needless_pass_by_value)]
pub async fn import_manual_key(
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: ImportManualKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let summary = setup::import_manual_key(&input)?;
        live_sync_mgr.reconfigure();
        Ok(summary)
    })
    .await
}

/// 在用户显式确认后调用外部 `KeyProvider` CLI 扩展获取密钥并验真入库。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_external_key_provider(
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: RunExternalProviderInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let summary = setup::run_external_key_provider(&input)?;
        live_sync_mgr.reconfigure();
        Ok(summary)
    })
    .await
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

/// 探测工作区/安装目录外置扫 Key 规则包与只读微信 `4.x+` 版本/PE 特征适配情况（严格脱敏）。
#[tauri::command]
pub async fn get_key_rules_diagnostics(
    pe_path_override: Option<String>,
) -> Result<KeyRulesDiagnosticsDto, SetupErrorDto> {
    run_blocking_setup(move || setup::get_key_rules_diagnostics(pe_path_override.as_deref())).await
}

/// 将外部已解密明文 `SQLite` 目录以只读校验后流式导入工作区（受账号排他锁保护）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn import_plaintext_db_dir(
    viewer_state: tauri::State<'_, ViewerState>,
    fts_state: tauri::State<'_, FtsState>,
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: ImportPlaintextDbDirInput,
) -> Result<ImportPlaintextDbResultDto, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let res = setup::import_plaintext_db_dir_with_viewer_and_fts(&input, &viewer, &fts)?;
        live_sync_mgr.reconfigure();
        Ok(res)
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
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: RunInitialDecryptInput,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let summary = setup::run_initial_decrypt_with_viewer_and_fts(&input, &viewer, &fts)?;
        live_sync_mgr.reconfigure();
        Ok(summary)
    })
    .await
}

/// 校验并原子切换 `GlobalConfig.active_account_id`，同时释放旧 `ViewerSession` 只读句柄并重配实时同步监听。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn switch_active_account(
    viewer_state: tauri::State<'_, ViewerState>,
    live_sync: tauri::State<'_, LiveSyncManager>,
    account_id: String,
) -> Result<GlobalConfig, SetupErrorDto> {
    let viewer = viewer_state.inner().clone();
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let cfg = setup::switch_active_account_with_viewer(&account_id, &viewer)?;
        live_sync_mgr.reconfigure();
        Ok(cfg)
    })
    .await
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

/// 从指定已解密账号工作区轻量读取该账号本人的本地头像原始二进制字节流。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_account_self_avatar(
    viewer_state: tauri::State<'_, ViewerState>,
    account_id: String,
) -> Result<tauri::ipc::Response, AppError> {
    let viewer = viewer_state.inner().clone();
    let bytes =
        run_blocking_setup(move || viewer::get_account_self_avatar_bytes(&viewer, &account_id))
            .await?;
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

/// 将账号 `media-cache/` 内已解码缓存媒体安全另存为受控外部本地路径（含受保护目录红线拦截）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn save_cached_media_as(
    window: tauri::WebviewWindow,
    viewer_state: tauri::State<'_, ViewerState>,
    mut input: SaveCachedMediaInput,
) -> Result<SaveCachedMediaResult, AppError> {
    let explicit_dest = input
        .destination_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let target_dest = if let Some(dest) = explicit_dest {
        dest
    } else {
        let suggested = input
            .suggested_file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&input.cache_key);
        let lower_ext = Path::new(suggested)
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                Path::new(&input.cache_key)
                    .extension()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_ascii_lowercase);
        let is_wav = lower_ext.as_deref() == Some("wav");
        let dialog_title = if is_wav {
            "另存为 WAV 语音"
        } else {
            "另存为媒体文件"
        };
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(&window)
            .set_title(dialog_title)
            .set_file_name(suggested);
        if let Some(ext) = lower_ext.as_deref() {
            let filter_label = if is_wav { "WAV 音频" } else { "媒体文件" };
            dialog = dialog.add_filter(filter_label, &[ext]);
        }
        let Some(picked) = dialog.save_file().await else {
            return Ok(SaveCachedMediaResult {
                saved: false,
                cancelled: true,
                saved_path: None,
                byte_len: 0,
            });
        };
        picked.path().to_string_lossy().into_owned()
    };

    input.destination_path = Some(target_dest);
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::save_cached_media_to_path(&viewer, &input)).await
}

/// 按需探测本地视频原文件并签发一次性受控流令牌（或回退本地缩略图解码）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn resolve_viewer_video(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerVideoInput,
) -> Result<ResolvedVideoDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::resolve_viewer_video(&viewer, &input)).await
}

/// 探测只读源目录内的文件附件元信息与可执行扩展名拦截状态（绝不泄露盘符绝对路径）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn resolve_viewer_attachment(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerAttachmentInput,
) -> Result<ResolvedAttachmentDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::resolve_viewer_attachment(&viewer, &input)).await
}

/// 在系统文件管理器中定位显示本地文件附件（不直接执行）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn reveal_viewer_attachment(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerAttachmentInput,
) -> Result<AttachmentActionResult, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::reveal_viewer_attachment(&viewer, &input)).await
}

/// 经危险可执行扩展名黑名单二次校验后，使用系统默认程序安全打开只读文件附件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn open_viewer_attachment(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ResolveViewerAttachmentInput,
) -> Result<AttachmentActionResult, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::open_viewer_attachment(&viewer, &input)).await
}

/// 将只读源目录内的文件附件流式原子另存到受控外部本地路径（含受保护目录红线拦截）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn save_viewer_attachment_as(
    window: tauri::WebviewWindow,
    viewer_state: tauri::State<'_, ViewerState>,
    mut input: SaveViewerAttachmentInput,
) -> Result<SaveCachedMediaResult, AppError> {
    let explicit_dest = input
        .destination_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let target_dest = if let Some(dest) = explicit_dest {
        dest
    } else {
        let suggested = input
            .suggested_file_name
            .as_deref()
            .or(input.file_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment.bin");
        let lower_ext = Path::new(suggested)
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(&window)
            .set_title("另存文件附件副本")
            .set_file_name(suggested);
        if let Some(ext) = lower_ext.as_deref() {
            dialog = dialog.add_filter("附件文件", &[ext]);
        }
        let Some(picked) = dialog.save_file().await else {
            return Ok(SaveCachedMediaResult {
                saved: false,
                cancelled: true,
                saved_path: None,
                byte_len: 0,
            });
        };
        picked.path().to_string_lossy().into_owned()
    };

    input.destination_path = Some(target_dest);
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || viewer::save_viewer_attachment_to_path(&viewer, &input)).await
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
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: SyncFtsIndexInput,
) -> Result<FtsSyncSummaryDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let summary = fts::sync_fts_index(&app_handle, &viewer, &fts, &input)?;
        live_sync_mgr.on_manual_fts_completed(&summary);
        Ok(summary)
    })
    .await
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

/// 纯离线只读计算指定账号（或当前激活账号）的聊天统计与数据洞察报告。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_chat_stats(
    viewer_state: tauri::State<'_, ViewerState>,
    input: Option<ChatStatsQueryInput>,
) -> Result<ChatStatsReport, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || analytics::get_chat_stats(&viewer, input)).await
}

/// 纯离线只读生成个人或双人年度报告数据。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn get_annual_report(
    viewer_state: tauri::State<'_, ViewerState>,
    input: Option<AnnualReportQueryInput>,
) -> Result<AnnualReportData, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || analytics::get_annual_report(&viewer, input)).await
}

/// 将个人或双人年度报告导出为可离线双击浏览的单文件 `file://` HTML。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn export_annual_report_html(
    viewer_state: tauri::State<'_, ViewerState>,
    input: ExportAnnualReportHtmlInput,
) -> Result<AnnualReportExportReportDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || analytics::export_annual_report_html(&viewer, input)).await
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
    live_sync: tauri::State<'_, LiveSyncManager>,
    input: RunIncrementalSyncInput,
) -> Result<IncrementalSyncReportDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let fts = fts_state.inner().clone();
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || {
        let report = sync::run_incremental_sync(&app_handle, &viewer, &fts, &input)?;
        live_sync_mgr.on_manual_sync_completed(&report);
        Ok(report)
    })
    .await
}

// ---------------------------------------------------------------------------
// add-live-sync 3 个实时同步状态查询与控制 IPC 命令
// ---------------------------------------------------------------------------

/// 只读获取当前实时同步状态快照（绝不含密钥明文）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_live_sync_status(
    live_sync: tauri::State<'_, LiveSyncManager>,
) -> Result<LiveSyncStatusDto, AppError> {
    Ok(live_sync.get_status())
}

/// 一键开启或暂停全局实时同步并原子持久化 `GlobalConfig.live_sync_enabled`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn set_live_sync_enabled(
    live_sync: tauri::State<'_, LiveSyncManager>,
    enabled: bool,
) -> Result<LiveSyncStatusDto, AppError> {
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || live_sync_mgr.set_enabled(enabled)).await
}

/// 立即触发一次实时同步核心库增量检查与追平，并返回最新状态快照。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn trigger_live_sync_now(
    live_sync: tauri::State<'_, LiveSyncManager>,
) -> Result<LiveSyncStatusDto, AppError> {
    let live_sync_mgr = live_sync.inner().clone();
    run_blocking_setup(move || live_sync_mgr.trigger_now()).await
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

/// 在 `ExportState` 全局互斥保护下执行离线办公导出（CSV / XLSX / DOCX / TXT / 联系人名录）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_office_export(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ExportState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: RunOfficeExportInput,
) -> Result<OfficeExportReportDto, AppError> {
    let export_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::run_office_export(&app_handle, &export_state, &viewer, &input))
        .await
}

/// 在只读账号守卫保护下生成离线 AI 语料脱敏预览与上下文 Token 估算。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn preview_ai_corpus(
    viewer_state: tauri::State<'_, ViewerState>,
    input: PreviewAiCorpusInput,
) -> Result<AiCorpusPreviewDto, AppError> {
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || export::preview_ai_corpus(&viewer, &input)).await
}

/// 在 `ExportState` 全局互斥保护下执行离线 AI 语料导出并推送 `"export:progress"` 事件。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_ai_corpus_export(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, ExportState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: RunAiCorpusExportInput,
) -> Result<AiCorpusExportReportDto, AppError> {
    let export_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || {
        export::run_ai_corpus_export(&app_handle, &export_state, &viewer, &input)
    })
    .await
}

/// 协作式中止当前运行中的离线导出任务；若当前无任务则返回 `false`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn cancel_export(state: tauri::State<'_, ExportState>) -> Result<bool, AppError> {
    let export_state = state.inner().clone();
    run_blocking_setup(move || Ok(export::cancel_export(&export_state))).await
}

// ---------------------------------------------------------------------------
// add-auto-updater 4 个宿主签名自更新 IPC 命令
// ---------------------------------------------------------------------------

/// 只读返回当前版本、minisign 公钥配置状态、脱敏代理摘要与便携模式标记（零网络请求）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn get_updater_status(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, UpdaterState>,
) -> Result<UpdaterStatusDto, AppError> {
    updater::get_updater_status(&app_handle, state.inner())
}

/// 检查签名更新（`manual: false` 且开关关闭时静默零网络；未配置公钥/端点时安全降级）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn check_for_updates(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, UpdaterState>,
    input: Option<CheckUpdateInput>,
) -> Result<UpdateCheckResultDto, AppError> {
    let updater_state = state.inner().clone();
    let req = input.unwrap_or_default();
    updater::check_for_updates(&app_handle, &updater_state, &req).await
}

/// 下载、强制 `minisign` 验签并安装已检查到的待安装版本（便携模式与未配置状态严格拦截）。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn download_and_install_update(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, UpdaterState>,
    input: Option<InstallUpdateInput>,
) -> Result<UpdateInstallResultDto, AppError> {
    let updater_state = state.inner().clone();
    let req = input.unwrap_or_default();
    updater::download_and_install_update(&app_handle, &updater_state, &req).await
}

/// 协作式取消正在进行的更新下载；空闲时返回 `false`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn cancel_update_download(state: tauri::State<'_, UpdaterState>) -> Result<bool, AppError> {
    Ok(updater::cancel_update_download(state.inner()))
}

// ---------------------------------------------------------------------------
// add-ai-analysis 6 个桌面宿主 AI 对话分析 IPC 命令（默认关闭 + 强制脱敏预览确认）
// ---------------------------------------------------------------------------

/// 只读返回脱敏 AI 分析配置（绝不回传 API Key 明文且零网络请求）。
#[tauri::command]
pub async fn get_ai_analysis_config() -> Result<AiAnalysisConfigDto, AppError> {
    run_blocking_setup(ai_analysis::get_ai_analysis_config).await
}

/// 保存 AI 分析配置并按需通过 DPAPI 加密持久化 BYOK API Key。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn save_ai_analysis_config(
    state: tauri::State<'_, AiAnalysisState>,
    input: SaveAiAnalysisConfigInput,
) -> Result<AiAnalysisConfigDto, AppError> {
    let ai_state = state.inner().clone();
    run_blocking_setup(move || ai_analysis::save_ai_analysis_config(&ai_state, &input)).await
}

/// 探测 AI 模型端点连通性并拉取可用模型；未启用时立即拦截并返回 `AI_ANALYSIS_DISABLED`。
#[tauri::command]
pub async fn test_ai_connection(
    input: Option<TestAiConnectionInput>,
) -> Result<AiConnectionTestDto, AppError> {
    ai_analysis::test_ai_connection(input.as_ref()).await
}

/// 在 `ViewerState` 只读守卫保护下生成零网络发送前脱敏预览与 `preview_hash`。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn prepare_ai_analysis_preview(
    state: tauri::State<'_, AiAnalysisState>,
    viewer_state: tauri::State<'_, ViewerState>,
    input: PrepareAiAnalysisPreviewInput,
) -> Result<AiAnalysisPreviewDto, AppError> {
    let ai_state = state.inner().clone();
    let viewer = viewer_state.inner().clone();
    run_blocking_setup(move || {
        ai_analysis::prepare_ai_analysis_preview(&ai_state, &viewer, &input)
    })
    .await
}

/// 校验开启状态与 `confirmed_preview_hash` 后发起本机或 BYOK AI 对话分析请求。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn run_ai_analysis(
    state: tauri::State<'_, AiAnalysisState>,
    input: RunAiAnalysisInput,
) -> Result<AiAnalysisResultDto, AppError> {
    let ai_state = state.inner().clone();
    ai_analysis::run_ai_analysis(&ai_state, &input).await
}

/// 协作式中止运行中的 AI 对话分析请求。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn cancel_ai_analysis(state: tauri::State<'_, AiAnalysisState>) -> Result<bool, AppError> {
    Ok(ai_analysis::cancel_ai_analysis(state.inner()))
}

/// 只读返回本地缓存的在线模型参数库状态与精简索引（零网络请求）。
#[tauri::command]
pub async fn get_ai_model_catalog() -> Result<AiModelCatalogDto, AppError> {
    run_blocking_setup(ai_analysis::get_ai_model_catalog).await
}

/// 在 AI 分析开启状态下按 7 天周期或手动强制刷新公开模型参数库。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn refresh_ai_model_catalog(
    state: tauri::State<'_, AiAnalysisState>,
    force: Option<bool>,
) -> Result<AiModelCatalogDto, AppError> {
    let ai_state = state.inner().clone();
    ai_analysis::refresh_ai_model_catalog(&ai_state, force.unwrap_or(false)).await
}

/// 将 AI 对话分析结果自动导出为单文件离线 HTML 报告。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn export_ai_analysis_html(
    app: tauri::AppHandle,
    viewer_state: tauri::State<'_, ViewerState>,
    input: ai_analysis::ExportAiAnalysisHtmlInput,
) -> Result<ai_analysis::AiAnalysisHtmlExportDto, AppError> {
    let viewer = viewer_state.inner().clone();
    let default_dir = app
        .path()
        .download_dir()
        .map(|d| d.join("ChatFolio-Export"))
        .map_err(|err| {
            AppError::new(
                "EXPORT_DIR_UNAVAILABLE",
                format!("无法获取系统下载目录：{err}"),
                "请点击「另存为」手动选择导出路径。",
            )
        })?;
    run_blocking_setup(move || ai_analysis::export_ai_analysis_html(&viewer, &default_dir, &input))
        .await
}

/// 弹出保存文件框并将 AI 对话分析 HTML 报告写入用户选定路径。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub async fn save_ai_analysis_html_as(
    window: tauri::WebviewWindow,
    viewer_state: tauri::State<'_, ViewerState>,
    suggested_name: Option<String>,
    input: ai_analysis::ExportAiAnalysisHtmlInput,
) -> Result<Option<ai_analysis::AiAnalysisHtmlExportDto>, AppError> {
    let clean_name = suggested_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ai-analysis-report.html")
        .to_owned();
    let picked = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_title("另存 AI 分析 HTML 报告")
        .set_file_name(&clean_name)
        .add_filter("HTML 网页", &["html", "htm"])
        .save_file()
        .await;
    let Some(handle) = picked else {
        return Ok(None);
    };
    let dest = handle.path().to_string_lossy().into_owned();
    let viewer = viewer_state.inner().clone();
    let res = run_blocking_setup(move || {
        ai_analysis::save_ai_analysis_html_to_path(&viewer, &dest, &input)
    })
    .await?;
    Ok(Some(res))
}

/// 使用系统默认浏览器或文件管理器打开/定位已导出的 HTML 分析报告。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn open_ai_analysis_report(
    html_path: String,
    reveal_only: Option<bool>,
) -> Result<(), AppError> {
    ai_analysis::open_ai_analysis_report(&html_path, reveal_only.unwrap_or(false))
}

/// 同步 Windows 原生窗口标题栏配色请求入参。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct SyncWindowThemeInput {
    pub theme: config::ThemePreference,
    pub theme_preset: config::ThemePreset,
    pub resolved_dark: bool,
}

/// 根据当前前端解析的明暗态与主题预设同步 Windows 原生窗口标题栏配色。
#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn sync_window_theme(
    window: tauri::WebviewWindow,
    input: SyncWindowThemeInput,
) -> Result<(), AppError> {
    crate::win32_titlebar::apply_window_titlebar_theme(
        &window,
        input.theme,
        input.theme_preset,
        input.resolved_dark,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(value) => value,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    #[test]
    fn core_capabilities_cover_all_five_m0_crates() {
        let caps = collect_core_capabilities();
        assert_eq!(caps.len(), 5);
        let names: Vec<&str> = caps.iter().map(|item| item.module.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "chatfolio-core-crypto",
                "chatfolio-core-key",
                "chatfolio-core-db",
                "chatfolio-core-media",
                "chatfolio-core-export",
            ]
        );
        assert!(caps.iter().all(|item| item.status == "ready" && !item.detail.is_empty()));
    }

    #[test]
    fn app_shell_status_reflects_ffmpeg_source_and_availability_consistently() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let app_data_dir = temp.path().join("ChatFolio");
        let default_workspace_dir = app_data_dir.join("workspace");
        let paths = config::ConfigPaths {
            app_data_dir,
            default_workspace_dir,
        };
        let empty_exe_dir = temp.path().join("empty_exe");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");

        // 1. 首次未初始化配置且无 sidecar -> none / false（且不主动创建 config.json）
        let status_none = must_ok(
            build_app_shell_status_with_paths("0.1.0".to_owned(), &paths, Some(&empty_exe_dir)),
            "构造无 ffmpeg 壳层状态",
        );
        assert_eq!(status_none.ffmpeg_source, FfmpegSource::None);
        assert!(!status_none.ffmpeg_available);
        assert!(!paths.default_workspace_dir.join("config.json").exists());

        // 2. 宿主目录存在内置 sidecar -> sidecar / true
        let sidecar_exe_dir = temp.path().join("sidecar_exe");
        let sidecar_bin = sidecar_exe_dir.join("ffmpeg.exe");
        must_ok(fs::create_dir_all(&sidecar_exe_dir), "创建 sidecar 宿主目录");
        must_ok(fs::write(&sidecar_bin, b"stub"), "写入 sidecar 桩文件");
        let status_sidecar = must_ok(
            build_app_shell_status_with_paths("0.1.0".to_owned(), &paths, Some(&sidecar_exe_dir)),
            "构造 sidecar 壳层状态",
        );
        assert_eq!(status_sidecar.ffmpeg_source, FfmpegSource::Sidecar);
        assert!(status_sidecar.ffmpeg_available);

        // 3. 配置缺失的自定义 ffmpeg_path 时，自动回退至 sidecar
        let mut cfg = must_ok(
            config::load_global_config_with_paths(&paths),
            "初始化全局配置",
        );
        cfg.ffmpeg_path = Some(
            temp.path()
                .join("missing")
                .join("ffmpeg.exe")
                .to_string_lossy()
                .into_owned(),
        );
        let _ = must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "保存缺失自定义路径",
        );
        let status_fallback = must_ok(
            build_app_shell_status_with_paths("0.1.0".to_owned(), &paths, Some(&sidecar_exe_dir)),
            "缺失自定义路径回退 sidecar",
        );
        assert_eq!(status_fallback.ffmpeg_source, FfmpegSource::Sidecar);
        assert!(status_fallback.ffmpeg_available);

        // 4. 配置存在且合法的自定义 ffmpeg_path 时，优先 custom / true
        let custom_bin = temp.path().join("custom_tools").join("ffmpeg.exe");
        must_ok(
            fs::create_dir_all(temp.path().join("custom_tools")),
            "创建自定义工具目录",
        );
        must_ok(fs::write(&custom_bin, b"custom-stub"), "写入自定义桩文件");
        let mut cfg2 = must_ok(
            config::load_global_config_with_paths(&paths),
            "加载全局配置",
        );
        cfg2.ffmpeg_path = Some(custom_bin.to_string_lossy().into_owned());
        let _ = must_ok(
            config::save_global_config_with_paths(&paths, cfg2),
            "保存有效自定义路径",
        );
        let status_custom = must_ok(
            build_app_shell_status_with_paths("0.1.0".to_owned(), &paths, Some(&sidecar_exe_dir)),
            "构造 custom 壳层状态",
        );
        assert_eq!(status_custom.ffmpeg_source, FfmpegSource::Custom);
        assert!(status_custom.ffmpeg_available);

        let json_val = must_ok(serde_json::to_value(&status_custom), "序列化 AppShellStatus");
        assert_eq!(json_val["ffmpeg_source"], "custom");
        assert_eq!(json_val["ffmpeg_available"], true);
        assert_eq!(json_val["runtime_mode"], "installed");
        assert_eq!(json_val["build_flavor"], "full");
        assert_eq!(status_custom.runtime_mode, RuntimeMode::Installed);
    }

    #[test]
    fn app_shell_status_detects_system_path_ffmpeg() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let app_data_dir = temp.path().join("ChatFolio");
        let default_workspace_dir = app_data_dir.join("workspace");
        let paths = config::ConfigPaths {
            app_data_dir,
            default_workspace_dir,
        };
        let empty_exe_dir = temp.path().join("empty_exe");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");

        let sys_dir = temp.path().join("system_path_bin");
        must_ok(fs::create_dir_all(&sys_dir), "创建系统 PATH 测试目录");
        #[cfg(windows)]
        let sys_bin_name = "ffmpeg.exe";
        #[cfg(not(windows))]
        let sys_bin_name = "ffmpeg";
        must_ok(
            fs::write(sys_dir.join(sys_bin_name), b"system-path-stub"),
            "写入系统 PATH 桩文件",
        );
        let path_env = must_ok(std::env::join_paths([sys_dir]), "构造 PATH 环境变量");
        let status_sys = must_ok(
            build_app_shell_status_with_sources(
                "0.1.0".to_owned(),
                &paths,
                Some(&empty_exe_dir),
                Some(path_env.as_os_str()),
            ),
            "构造 system_path 壳层状态",
        );
        assert_eq!(status_sys.ffmpeg_source, FfmpegSource::SystemPath);
        assert!(status_sys.ffmpeg_available);
        let sys_json = must_ok(
            serde_json::to_value(&status_sys),
            "序列化 system_path AppShellStatus",
        );
        assert_eq!(sys_json["ffmpeg_source"], "system_path");
    }

    #[test]
    fn app_shell_status_tracks_portable_runtime_mode_consistently_with_updater() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let portable_exe_dir = temp.path().join("portable_exe");
        must_ok(fs::create_dir_all(&portable_exe_dir), "创建便携宿主目录");
        must_ok(
            fs::write(portable_exe_dir.join(portable::PORTABLE_MARKER_FILE), b""),
            "写入便携标记",
        );
        let portable_paths = must_ok(
            config::resolve_config_paths_for_exe_dir(Some(&portable_exe_dir)),
            "解析便携配置路径",
        );
        let status_portable = must_ok(
            build_app_shell_status_with_paths(
                "0.1.0".to_owned(),
                &portable_paths,
                Some(&portable_exe_dir),
            ),
            "构造便携模式壳层状态",
        );
        assert_eq!(status_portable.runtime_mode, RuntimeMode::Portable);
        assert_eq!(
            status_portable.default_workspace_dir,
            portable_exe_dir.join("workspace").to_string_lossy()
        );
        assert!(updater::is_portable_mode_in_dir(&portable_exe_dir));
        let portable_json = must_ok(
            serde_json::to_value(&status_portable),
            "序列化便携 AppShellStatus",
        );
        assert_eq!(portable_json["runtime_mode"], "portable");
    }

    #[test]
    fn sync_window_theme_input_deserializes_snake_case_payload() {
        let parsed: SyncWindowThemeInput = must_ok(
            serde_json::from_str(
                r#"{"theme":"dark","theme_preset":"slate","resolved_dark":true}"#,
            ),
            "反序列化 SyncWindowThemeInput",
        );
        assert_eq!(parsed.theme, config::ThemePreference::Dark);
        assert_eq!(parsed.theme_preset, config::ThemePreset::Slate);
        assert!(parsed.resolved_dark);
    }
}
