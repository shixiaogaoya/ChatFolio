//! `add-html-export` 桌面宿主导出状态调度、`ViewerState` 只读协同、离线密钥预检与 IPC 服务实现。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chatfolio_core_crypto::{DecryptManifest, KeySet};
use chatfolio_core_db::{AccountBinding, AccountDb, AttachmentCategory};
use chatfolio_core_export::{
    AiCorpusExportReport, AiCorpusExportRequest, AiCorpusFormat, AiCorpusOptions, AiCorpusPreview,
    ExportAccountSource, ExportProgress, HtmlExportReport, HtmlExportRequest, HtmlThemeDefault,
    JsonExportReport, JsonExportRequest, MarkdownExportReport, MarkdownExportRequest,
    MediaExportOptions, OfficeExportFormat, OfficeExportReport, OfficeExportRequest,
    PrivacyRedactionStats, build_ai_corpus_preview, export_accounts_ai_corpus,
    export_accounts_html, export_accounts_json, export_accounts_markdown, export_accounts_office,
    validate_export_output_dir,
};
use chatfolio_core_key::{
    KeyError, VaultMetadata, read_vault_metadata_and_media_keys, read_vault_metadata_and_v2_key,
    validate_account_id,
};
use chatfolio_core_media::{
    AccountMediaCache, EmoticonKeySpec, V2_HEADER_PREFIX, V2ImageKeySpec,
    detect_plaintext_image_format, resolve_and_verify_emoticon_key, resolve_and_verify_v2_key,
};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::config::{self, ConfigPaths, GlobalConfig};
use crate::error::AppError;
use crate::viewer::{self, AccountReadGuard, ViewerState};

const MAX_V2_PROBE_HARDLINKS: usize = 24;
const MAX_V2_PROBE_DISK_FILES: usize = 32;
const MAX_EMOJI_PROBE_FILES: usize = 32;
const MAX_PROBE_SAMPLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROBE_SCAN_DEPTH: usize = 4;

// ---------------------------------------------------------------------------
// 1. ExportState 全局互斥调度与协作式取消令牌（可供 HTML / Markdown / JSON 导出复用）
// ---------------------------------------------------------------------------

/// 桌面宿主导出任务互斥状态与协作式取消句柄。
#[derive(Clone, Default)]
pub struct ExportState {
    slot: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

/// 导出槽位 `RAII` 守卫，析构时自动清理互斥槽位。
pub struct ExportSlotGuard {
    slot: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    flag: Arc<AtomicBool>,
}

impl Drop for ExportSlotGuard {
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

impl ExportState {
    /// 申请独占导出槽位；若已有导出正在运行则立即返回 `EXPORT_IN_PROGRESS`。
    pub fn begin(&self) -> Result<ExportSlotGuard, AppError> {
        let mut guard = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return Err(AppError::export_in_progress());
        }
        let flag = Arc::new(AtomicBool::new(false));
        *guard = Some(Arc::clone(&flag));
        Ok(ExportSlotGuard {
            slot: Arc::clone(&self.slot),
            flag,
        })
    }

    /// 在导出独占锁保护下执行导出闭包，并确保结束或异常返回后自动释放槽位。
    pub fn run_exclusive<F, T>(&self, task: F) -> Result<T, AppError>
    where
        F: FnOnce(&AtomicBool) -> Result<T, AppError>,
    {
        let guard = self.begin()?;
        let cancel_flag = Arc::clone(&guard.flag);
        let result = task(&cancel_flag);
        drop(guard);
        result
    }

    /// 触发当前运行中导出任务的协作式取消标志；若无运行中任务则返回 `false`。
    #[must_use]
    pub fn cancel(&self) -> bool {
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

    /// 返回当前是否有导出任务正在执行。
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
}

// ---------------------------------------------------------------------------
// 2. 前端导出 IPC DTO（与 src/lib/tauri.ts 1:1 严格对齐）
// ---------------------------------------------------------------------------

/// 工作区内可导出账号概览条目 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportableAccountDto {
    pub account_id: String,
    pub wxid: String,
    pub display_name: String,
    pub has_decrypted_db: bool,
    pub source_available: bool,
    pub is_active: bool,
    pub last_synced_unix: Option<u64>,
}

/// 单账号会话勾选列表条目 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportSessionItemDto {
    pub session_id: String,
    pub title: String,
    pub is_group: bool,
    pub last_timestamp: i64,
    #[serde(default)]
    pub is_folded: bool,
    #[serde(default)]
    pub session_kind: chatfolio_core_db::SessionKind,
}

/// 导出媒体开关入参（与 `MediaExportOptions` 字段 1:1 对齐）。
pub type ExportMediaOptionsInput = MediaExportOptions;

/// 离线分片 HTML 导出请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct RunHtmlExportInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    pub output_dir: String,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    pub media: ExportMediaOptionsInput,
    #[serde(default)]
    pub theme_default: HtmlThemeDefault,
}

/// 离线分片 HTML 导出完成/取消报告 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HtmlExportReportDto {
    pub output_dir: String,
    pub index_html_path: String,
    pub account_count: usize,
    pub session_count: usize,
    pub chunk_count: usize,
    pub total_messages: usize,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// 离线 Markdown 归档导出请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct RunMarkdownExportInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    pub output_dir: String,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    pub media: ExportMediaOptionsInput,
}

/// 离线 Markdown 归档导出完成/取消报告 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkdownExportReportDto {
    pub output_dir: String,
    pub readme_path: String,
    pub account_count: usize,
    pub session_count: usize,
    pub total_messages: usize,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// 结构化增量游标 JSON 导出请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct RunJsonExportInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    pub output_dir: String,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    pub media: ExportMediaOptionsInput,
    #[serde(default)]
    pub cursor_path: Option<String>,
    #[serde(default)]
    pub cursor_out_path: Option<String>,
    #[serde(default)]
    pub since_timestamp: Option<i64>,
}

/// 结构化增量游标 JSON 导出完成/取消报告 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JsonExportReportDto {
    pub output_dir: String,
    pub manifest_path: String,
    pub cursor_out_path: String,
    pub account_count: usize,
    pub session_count: usize,
    pub total_messages: usize,
    pub skipped_by_cursor: usize,
    pub global_next_since: Option<i64>,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// 离线办公导出请求入参（`csv` / `xlsx` / `docx` / `txt` / `contacts`）。
#[derive(Debug, Clone, Deserialize)]
pub struct RunOfficeExportInput {
    pub format: OfficeExportFormat,
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    pub output_dir: String,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    pub media: ExportMediaOptionsInput,
}

/// 离线办公导出完成/取消报告 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfficeExportReportDto {
    pub format: OfficeExportFormat,
    pub output_dir: String,
    pub index_path: String,
    pub account_count: usize,
    pub session_count: usize,
    pub contact_count: usize,
    pub total_messages: usize,
    pub files_written: usize,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// 纯离线 AI 语料脱敏预览与 Token 估算入参。
#[derive(Debug, Clone, Deserialize)]
pub struct PreviewAiCorpusInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    #[serde(default)]
    pub max_preview_windows: Option<usize>,
    #[serde(default)]
    pub options: AiCorpusOptions,
}

/// 纯离线 AI 语料脱敏预览与 Token 估算结果 DTO。
pub type AiCorpusPreviewDto = AiCorpusPreview;

/// 纯离线 AI 语料导出入参（`chatml_jsonl` / `sharegpt_jsonl` / `prompt_bundle`）。
#[derive(Debug, Clone, Deserialize)]
pub struct RunAiCorpusExportInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    pub output_dir: String,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    #[serde(default)]
    pub options: AiCorpusOptions,
}

/// 纯离线 AI 语料导出完成/取消报告 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiCorpusExportReportDto {
    pub format: AiCorpusFormat,
    pub output_dir: String,
    pub primary_output_path: String,
    pub manifest_path: String,
    pub account_count: usize,
    pub session_count: usize,
    pub window_count: usize,
    pub turn_count: usize,
    pub source_message_count: usize,
    pub filtered_noise_count: usize,
    #[serde(default)]
    pub filtered_sessions_count: usize,
    pub merged_burst_count: usize,
    pub estimated_tokens: u64,
    pub files_written: usize,
    pub redaction_stats: PrivacyRedactionStats,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub warnings: Vec<String>,
}

/// 实时导出进度事件载荷 DTO（事件名 `"export:progress"`）。
pub type ExportProgressDto = ExportProgress;

// ---------------------------------------------------------------------------
// 3. 通用账号数据源装配（供 HTML / Markdown / JSON 导出共享复用）
// ---------------------------------------------------------------------------

/// 经 `ViewerState` 只读守卫保护且完成离线密钥预检的账号导出数据源集合。
pub(crate) struct PreparedExportSources {
    pub(crate) sources: Vec<ExportAccountSource>,
    pub(crate) read_guards: Vec<AccountReadGuard>,
    pub(crate) protected_dirs: Vec<PathBuf>,
}

pub(crate) fn close_and_drop_sources(sources: Vec<ExportAccountSource>) {
    for src in &sources {
        src.db.close_connections();
    }
    drop(sources);
}

fn load_config_with_paths(paths: &ConfigPaths) -> Result<GlobalConfig, AppError> {
    config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })
}

fn read_manifest_last_synced_unix(manifest_path: &Path) -> Option<u64> {
    if !manifest_path.is_file() {
        return None;
    }
    DecryptManifest::load_or_default(manifest_path)
        .ok()
        .and_then(|manifest| manifest.last_synced_unix)
}

fn is_source_available(
    vault_meta: Option<&VaultMetadata>,
    source_account_dir: Option<&Path>,
) -> bool {
    if source_account_dir.is_some_and(|dir| dir.is_dir() && fs::read_dir(dir).is_ok()) {
        return true;
    }
    vault_meta.is_some_and(|meta| {
        let trimmed = meta.db_storage_dir.trim();
        !trimmed.is_empty() && {
            let p = Path::new(trimmed);
            p.is_dir() && fs::read_dir(p).is_ok()
        }
    })
}

fn normalize_account_ids(raw_ids: &[String]) -> Result<Vec<String>, AppError> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_account_id(trimmed)?;
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    if out.is_empty() {
        return Err(AppError::invalid_argument(
            "至少需要选择一个待导出账号。",
            "请勾选至少一个已完成解密的账号后重试。",
        ));
    }
    Ok(out)
}

fn normalize_session_ids(session_ids: Option<&[String]>) -> Option<Vec<String>> {
    let raw = session_ids?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn open_account_db_readonly(
    account_id: &str,
    wxid: &str,
    db_dir: &Path,
    source_account_dir: Option<PathBuf>,
) -> Result<AccountDb, AppError> {
    if !db_dir.is_dir() || !viewer::dir_contains_sqlite_db(db_dir) {
        return Err(AppError::decrypted_db_missing());
    }
    let binding = AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.to_owned(),
        display_name: wxid.to_owned(),
        source_account_dir,
        decrypted_db_dir: db_dir.to_path_buf(),
    };
    let db = AccountDb::open(binding)?;
    let inv = db.inventory();
    let has_any_db = inv.session_db.is_some()
        || inv.contact_db.is_some()
        || !inv.message_shards.is_empty()
        || !inv.media_shards.is_empty()
        || inv.head_image_db.is_some()
        || inv.hardlink_db.is_some();
    if !has_any_db {
        db.close_connections();
        return Err(AppError::decrypted_db_missing());
    }
    Ok(db)
}

struct AccountPrepareContext<'a> {
    workspace_dir: &'a Path,
    ffmpeg_path: Option<&'a Path>,
    system_kvcomm_roots: &'a [PathBuf],
    media: MediaExportOptions,
}

pub(crate) fn prepare_export_sources_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    raw_account_ids: &[String],
    media: MediaExportOptions,
    allow_system_kvcomm: bool,
) -> Result<PreparedExportSources, AppError> {
    let account_ids = normalize_account_ids(raw_account_ids)?;
    let cfg = load_config_with_paths(paths)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let effective_ffmpeg = viewer.resolve_effective_ffmpeg(cfg.ffmpeg_path.as_deref());
    let system_kvcomm_roots = viewer.resolve_system_kvcomm_roots(allow_system_kvcomm);
    let ctx = AccountPrepareContext {
        workspace_dir: &workspace_dir,
        ffmpeg_path: effective_ffmpeg.path.as_deref(),
        system_kvcomm_roots: &system_kvcomm_roots,
        media,
    };

    let mut protected_dirs = vec![
        workspace_dir.join("accounts"),
        workspace_dir.join("config.json"),
        workspace_dir.join("providers"),
        paths.bootstrap_file(),
    ];
    let mut read_guards = Vec::with_capacity(account_ids.len());
    let mut sources = Vec::with_capacity(account_ids.len());

    for account_id in account_ids {
        let read_guard = viewer.acquire_read_guard(&account_id)?;
        read_guards.push(read_guard);

        match prepare_single_account_source(&ctx, account_id, &mut protected_dirs) {
            Ok(source) => sources.push(source),
            Err(err) => {
                close_and_drop_sources(sources);
                return Err(err);
            }
        }
    }

    Ok(PreparedExportSources {
        sources,
        read_guards,
        protected_dirs,
    })
}

fn prepare_single_account_source(
    ctx: &AccountPrepareContext<'_>,
    account_id: String,
    protected_dirs: &mut Vec<PathBuf>,
) -> Result<ExportAccountSource, AppError> {
    let db_dir = ctx.workspace_dir.join("accounts").join(&account_id).join("db");
    protected_dirs.push(db_dir.clone());

    let ResolvedExportIdentity {
        wxid,
        source_account_dir,
        offline_v2,
        offline_emoticon,
    } = resolve_export_source_identity(ctx.workspace_dir, &account_id, protected_dirs)?;

    let db = open_account_db_readonly(&account_id, &wxid, &db_dir, source_account_dir.clone())?;
    let display_name = db.profile().display_name;
    let media_cache = match AccountMediaCache::open(ctx.workspace_dir, &account_id) {
        Ok(cache) => cache,
        Err(err) => {
            db.close_connections();
            return Err(err.into());
        }
    };

    let kvcomm_dir = viewer::find_candidate_kvcomm_dir_with_roots(
        source_account_dir.as_deref(),
        ctx.system_kvcomm_roots,
    );

    let fallback_v2_spec = offline_v2.as_ref().map(V2ImageKeySpec::from_offline_key);
    let offline_key_set = offline_v2.map(|v2| {
        let mut ks = KeySet::new();
        ks.v2_media_key = Some(v2);
        ks
    });

    let v2_key = if ctx.media.include_images || ctx.media.include_emojis {
        preverify_v2_key(
            &db,
            source_account_dir.as_deref(),
            kvcomm_dir.as_deref(),
            &wxid,
            offline_key_set.as_ref(),
            fallback_v2_spec,
        )
    } else {
        None
    };
    drop(offline_key_set);

    let emoticon_key = if ctx.media.include_emojis {
        if kvcomm_dir.is_some() {
            preverify_emoticon_key(source_account_dir.as_deref(), kvcomm_dir.as_deref(), &wxid)
                .or_else(|| {
                    offline_emoticon
                        .as_ref()
                        .map(EmoticonKeySpec::from_offline_key)
                })
        } else {
            offline_emoticon
                .as_ref()
                .map(EmoticonKeySpec::from_offline_key)
        }
    } else {
        None
    };

    Ok(ExportAccountSource {
        account_id,
        wxid,
        display_name,
        db,
        media_cache,
        source_account_dir,
        v2_key,
        emoticon_key,
        ffmpeg_path: ctx.ffmpeg_path.map(Path::to_path_buf),
        workspace_db_dir: db_dir,
    })
}

struct ResolvedExportIdentity {
    wxid: String,
    source_account_dir: Option<PathBuf>,
    offline_v2: Option<chatfolio_core_crypto::OfflineV2MediaKey>,
    offline_emoticon: Option<chatfolio_core_crypto::OfflineEmoticonKey>,
}

fn resolve_export_source_identity(
    workspace_dir: &Path,
    account_id: &str,
    protected_dirs: &mut Vec<PathBuf>,
) -> Result<ResolvedExportIdentity, AppError> {
    let (vault_meta, offline_v2, offline_emoticon) =
        match read_vault_metadata_and_media_keys(workspace_dir, account_id) {
            Ok((meta, media_keys)) => (
                Some(meta),
                media_keys.v2_media_key,
                media_keys.emoticon_key,
            ),
            Err(KeyError::VaultNotFound { .. }) => (None, None, None),
            Err(err) => return Err(err.into()),
        };

    if let Some(meta) = vault_meta.as_ref() {
        let db_storage_raw = meta.db_storage_dir.trim();
        if !db_storage_raw.is_empty() {
            protected_dirs.push(PathBuf::from(db_storage_raw));
        }
        if let Some(xwechat_raw) = meta
            .xwechat_files_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            protected_dirs.push(PathBuf::from(xwechat_raw));
        }
    }

    let (plain_wxid, plain_src_dir, _) = if vault_meta.is_none() {
        crate::setup::resolve_fallback_plaintext_identity(workspace_dir, account_id)
    } else {
        (None, None, false)
    };

    let wxid = vault_meta
        .as_ref()
        .map(|m| m.wxid.trim())
        .filter(|s| !s.is_empty())
        .map_or_else(
            || plain_wxid.unwrap_or_else(|| viewer::extract_wxid_from_account_id(account_id)),
            ToOwned::to_owned,
        );

    let source_account_dir = vault_meta
        .as_ref()
        .and_then(|meta| viewer::resolve_source_account_dir_from_vault(meta, account_id))
        .or(plain_src_dir);
    if let Some(src_dir) = source_account_dir.as_ref() {
        protected_dirs.push(src_dir.clone());
    }

    Ok(ResolvedExportIdentity {
        wxid,
        source_account_dir,
        offline_v2,
        offline_emoticon,
    })
}

fn preverify_v2_key(
    db: &AccountDb,
    source_account_dir: Option<&Path>,
    kvcomm_dir: Option<&Path>,
    wxid: &str,
    offline_key_set: Option<&KeySet>,
    fallback_pending: Option<V2ImageKeySpec>,
) -> Option<V2ImageKeySpec> {
    if kvcomm_dir.is_none() && offline_key_set.is_none() {
        return None;
    }

    if let Ok(attachments) = db.list_hardlink_attachments(Some(AttachmentCategory::Image)) {
        let mut checked = 0_usize;
        for att in attachments {
            if !att.exists_locally {
                continue;
            }
            let Some(path) = att.resolved_path.as_deref() else {
                continue;
            };
            if checked >= MAX_V2_PROBE_HARDLINKS {
                break;
            }
            if starts_with_prefix(path, V2_HEADER_PREFIX) {
                checked += 1;
                if let Some(bytes) = read_bounded_sample_file(path)
                    && let Ok(verified) =
                        resolve_and_verify_v2_key(kvcomm_dir, Some(wxid), offline_key_set, &bytes)
                {
                    return Some(verified);
                }
            }
        }
    }

    if let Some(src_root) = source_account_dir
        && let Ok(canonical_root) = fs::canonicalize(src_root)
    {
        let mut checked = 0_usize;
        for rel_dir in ["msg/attach", "FileStorage/MsgAttach", "FileStorage/Image"] {
            let mut dir = canonical_root.clone();
            for seg in rel_dir.split('/') {
                dir.push(seg);
            }
            if !dir.is_dir() {
                continue;
            }
            if let Some(verified) = scan_v2_sample_in_dir(
                &canonical_root,
                &dir,
                0,
                &mut checked,
                kvcomm_dir,
                wxid,
                offline_key_set,
            ) {
                return Some(verified);
            }
            if checked >= MAX_V2_PROBE_DISK_FILES {
                break;
            }
        }
    }

    fallback_pending
}

fn scan_v2_sample_in_dir(
    canonical_root: &Path,
    dir: &Path,
    depth: usize,
    checked: &mut usize,
    kvcomm_dir: Option<&Path>,
    wxid: &str,
    offline_key_set: Option<&KeySet>,
) -> Option<V2ImageKeySpec> {
    if depth > MAX_PROBE_SCAN_DEPTH || *checked >= MAX_V2_PROBE_DISK_FILES {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if *checked >= MAX_V2_PROBE_DISK_FILES {
            break;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if let Some(found) = scan_v2_sample_in_dir(
                canonical_root,
                &path,
                depth + 1,
                checked,
                kvcomm_dir,
                wxid,
                offline_key_set,
            ) {
                return Some(found);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Some(verified_path) = viewer::verify_existing_file_within_root(canonical_root, &path)
        else {
            continue;
        };
        if !starts_with_prefix(&verified_path, V2_HEADER_PREFIX) {
            continue;
        }
        *checked += 1;
        if let Some(bytes) = read_bounded_sample_file(&verified_path)
            && let Ok(verified) =
                resolve_and_verify_v2_key(kvcomm_dir, Some(wxid), offline_key_set, &bytes)
        {
            return Some(verified);
        }
    }
    None
}

fn preverify_emoticon_key(
    source_account_dir: Option<&Path>,
    kvcomm_dir: Option<&Path>,
    wxid: &str,
) -> Option<EmoticonKeySpec> {
    let kv_dir = kvcomm_dir?;
    let src_root = source_account_dir?;
    let canonical_root = fs::canonicalize(src_root).ok()?;

    let mut dirs = vec![
        canonical_root
            .join("business")
            .join("emoticon")
            .join("Persist"),
        canonical_root.join("emoticon").join("Persist"),
        canonical_root.join("cache").join("Emoticon"),
    ];
    let cache_dir = canonical_root.join("cache");
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        let mut months = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && !entry.file_type().is_ok_and(|ft| ft.is_symlink())
                && let Some(name) = entry.file_name().to_str()
                && name.len() == 7
                && name.as_bytes()[4] == b'-'
            {
                months.push(name.to_owned());
            }
        }
        months.sort_unstable_by(|a, b| b.cmp(a));
        for ym in months.into_iter().take(6) {
            dirs.push(cache_dir.join(ym).join("Emoticon"));
        }
    }
    for rel in [
        "FileStorage/CustomEmotion",
        "msg/emoticon",
        "msg/emoji",
    ] {
        let mut p = canonical_root.clone();
        for seg in rel.split('/') {
            p.push(seg);
        }
        dirs.push(p);
    }

    let mut checked = 0_usize;
    for dir in dirs {
        if checked >= MAX_EMOJI_PROBE_FILES {
            break;
        }
        if !dir.is_dir() {
            continue;
        }
        if let Some(found) = scan_emoticon_sample_in_dir(
            &canonical_root,
            &dir,
            0,
            &mut checked,
            kv_dir,
            wxid,
        ) {
            return Some(found);
        }
    }

    None
}

fn scan_emoticon_sample_in_dir(
    canonical_root: &Path,
    dir: &Path,
    depth: usize,
    checked: &mut usize,
    kvcomm_dir: &Path,
    wxid: &str,
) -> Option<EmoticonKeySpec> {
    if depth > 2 || *checked >= MAX_EMOJI_PROBE_FILES {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if *checked >= MAX_EMOJI_PROBE_FILES {
            break;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if let Some(found) = scan_emoticon_sample_in_dir(
                canonical_root,
                &path,
                depth + 1,
                checked,
                kvcomm_dir,
                wxid,
            ) {
                return Some(found);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        if len == 0 || !len.is_multiple_of(16) || len > MAX_PROBE_SAMPLE_BYTES as u64 {
            continue;
        }
        let Some(verified_path) = viewer::verify_existing_file_within_root(canonical_root, &path)
        else {
            continue;
        };
        let Some(bytes) = read_bounded_sample_file(&verified_path) else {
            continue;
        };
        if bytes.starts_with(V2_HEADER_PREFIX) || detect_plaintext_image_format(&bytes).is_some() {
            continue;
        }
        *checked += 1;
        if let Ok(verified) = resolve_and_verify_emoticon_key(Some(kvcomm_dir), Some(wxid), &bytes)
        {
            return Some(verified);
        }
    }
    None
}

fn starts_with_prefix(path: &Path, prefix: &[u8]) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut head = vec![0_u8; prefix.len()];
    file.read_exact(&mut head).is_ok() && head.as_slice() == prefix
}

fn read_bounded_sample_file(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PROBE_SAMPLE_BYTES as u64 {
        return None;
    }
    fs::read(path).ok()
}

// ---------------------------------------------------------------------------
// 4. 输出目录安全校验（防微信源目录与工作区关键目录/文件重叠）
// ---------------------------------------------------------------------------

fn is_forbidden_wechat_segment(segment: &str) -> bool {
    segment.eq_ignore_ascii_case("xwechat_files") || segment.eq_ignore_ascii_case("db_storage")
}

fn ensure_path_has_no_forbidden_wechat_segment(path: &Path, label: &str) -> Result<(), AppError> {
    for component in path.components() {
        if let Component::Normal(seg) = component {
            let seg_str = seg.to_string_lossy();
            if is_forbidden_wechat_segment(&seg_str) {
                return Err(AppError::export_conflict(
                    format!(
                        "红线拦截：{label}禁止指向或落入微信源数据目录 `{seg_str}` ({})。",
                        path.display()
                    ),
                    "请选择与微信源数据目录及工作区数据库完全独立的本地目录。",
                ));
            }
        }
    }
    Ok(())
}

fn validate_host_absolute_path_base(raw_path: &str, label: &str) -> Result<PathBuf, AppError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_argument(
            format!("{label}不能为空。"),
            format!("请提供合法的绝对{label}。"),
        ));
    }
    if trimmed.contains('\0') {
        return Err(AppError::invalid_argument(
            format!("{label}包含非法空字符。"),
            format!("请提供合法的本地绝对{label}。"),
        ));
    }

    if trimmed.starts_with(r"\\.\") {
        return Err(AppError::invalid_argument(
            format!("{label}不允许使用 Win32 设备命名空间路径：{trimmed}"),
            format!("请提供合法的本地绝对{label}。"),
        ));
    }
    let clean_raw = if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    };

    let candidate = Path::new(&clean_raw);
    if !candidate.is_absolute() {
        return Err(AppError::invalid_argument(
            format!("{label}必须为绝对路径：{trimmed}"),
            format!("请选择或填写完整的绝对{label}。"),
        ));
    }
    if candidate
        .components()
        .any(|comp| matches!(comp, Component::ParentDir) || matches!(comp, Component::Normal(seg) if seg == ".."))
    {
        return Err(AppError::invalid_argument(
            format!("{label}路径不能包含上级目录跳转段（..）：{trimmed}"),
            "请提供不包含 `..` 的明确绝对路径。",
        ));
    }

    ensure_path_has_no_forbidden_wechat_segment(candidate, label)?;

    let mut probe = Some(candidate);
    while let Some(current) = probe {
        if current.exists() {
            if let Ok(canon) = fs::canonicalize(current) {
                ensure_path_has_no_forbidden_wechat_segment(&canon, label)?;
            }
            break;
        }
        probe = current.parent();
    }

    Ok(candidate.to_path_buf())
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn lexical_clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = fs::canonicalize(parent)
        {
            let mut out = strip_win_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return lexical_clean_path(&out);
        }
        cur = parent;
    }

    lexical_clean_path(&abs)
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a_low = PathBuf::from(a.to_string_lossy().to_ascii_lowercase());
        let b_low = PathBuf::from(b.to_string_lossy().to_ascii_lowercase());
        a_low == b_low || a_low.starts_with(&b_low) || b_low.starts_with(&a_low)
    }
    #[cfg(not(windows))]
    {
        a == b || a.starts_with(b) || b.starts_with(a)
    }
}

pub(crate) fn validate_host_output_dir(
    raw_output_dir: &str,
    protected_dirs: &[PathBuf],
) -> Result<PathBuf, AppError> {
    let candidate = validate_host_absolute_path_base(raw_output_dir, "导出输出目录")?;
    let normalized = validate_export_output_dir(&candidate, protected_dirs)?;
    Ok(normalized)
}

fn validate_host_cursor_path(
    raw_path: &str,
    protected_dirs: &[PathBuf],
    label: &str,
    must_exist: bool,
) -> Result<PathBuf, AppError> {
    let candidate = validate_host_absolute_path_base(raw_path, label)?;
    let norm_file = normalize_path_for_compare(&candidate);

    for protected in protected_dirs {
        if protected.as_os_str().is_empty() {
            continue;
        }
        let norm_prot = normalize_path_for_compare(protected);
        if paths_overlap(&norm_file, &norm_prot) {
            return Err(AppError::export_conflict(
                format!(
                    "红线拦截：{label} `{}` 与受保护目录 `{}` 重叠或相互包含。",
                    candidate.display(),
                    protected.display()
                ),
                "请选择与微信源数据目录及工作区数据库完全独立的游标文件路径。",
            ));
        }
    }

    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if meta.file_type().is_symlink() {
            return Err(AppError::invalid_argument(
                format!("{label}不允许指向符号链接：{}", candidate.display()),
                "请直接提供指向普通 JSON 文件的本地绝对路径。",
            ));
        }
        if meta.is_dir() {
            return Err(AppError::invalid_argument(
                format!("{label}不能指向目录：{}", candidate.display()),
                "请指定具体的文件路径（例如 cursor.json）。",
            ));
        }
    }

    if must_exist {
        if !candidate.exists() {
            return Err(AppError::invalid_argument(
                format!("指定的{label}不存在：{}", candidate.display()),
                "请核对上次导出的 cursor.json 文件路径，或清空输入游标路径以执行首次导出。",
            ));
        }
        if !candidate.is_file() {
            return Err(AppError::invalid_argument(
                format!("指定的{label}不是有效文件：{}", candidate.display()),
                "请提供可读写的常规 JSON 游标文件。",
            ));
        }
    }

    Ok(norm_file)
}

// ---------------------------------------------------------------------------
// 5. 4 个业务入口实现（生产路径 + 隔离 ConfigPaths 测试变体）
// ---------------------------------------------------------------------------

/// 枚举当前工作区中可导出的账号摘要列表。
pub fn list_exportable_accounts(viewer: &ViewerState) -> Result<Vec<ExportableAccountDto>, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    list_exportable_accounts_with_paths(&paths, viewer)
}

/// 使用指定 [`ConfigPaths`] 枚举工作区中可导出的账号摘要列表。
pub fn list_exportable_accounts_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
) -> Result<Vec<ExportableAccountDto>, AppError> {
    let cfg = load_config_with_paths(paths)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let accounts_dir = workspace_dir.join("accounts");
    if !accounts_dir.is_dir() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&accounts_dir).map_err(|err| {
        AppError::new(
            "IO_ERROR",
            format!("读取工作区账号目录失败: {err}"),
            "请检查工作区目录权限是否正常。",
        )
    })?;

    let mut items = Vec::new();
    for entry in entries.flatten() {
        let entry_dir = entry.path();
        if !entry_dir.is_dir() {
            continue;
        }
        let Some(account_id) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if validate_account_id(&account_id).is_err() {
            continue;
        }

        let db_dir = entry_dir.join("db");
        let has_decrypted_db = db_dir.is_dir() && viewer::dir_contains_sqlite_db(&db_dir);
        let has_vault = entry_dir.join("vault.dpapi").is_file();
        if !has_decrypted_db && !has_vault {
            continue;
        }

        let vault_meta = match read_vault_metadata_and_v2_key(&workspace_dir, &account_id) {
            Ok((meta, opt_v2)) => {
                drop(opt_v2);
                Some(meta)
            }
            Err(_) => None,
        };

        let (plain_wxid, plain_src_dir, _) = if vault_meta.is_none() {
            crate::setup::resolve_fallback_plaintext_identity(&workspace_dir, &account_id)
        } else {
            (None, None, false)
        };

        let wxid = vault_meta
            .as_ref()
            .map(|m| m.wxid.trim())
            .filter(|s| !s.is_empty())
            .map_or_else(
                || {
                    plain_wxid.unwrap_or_else(|| viewer::extract_wxid_from_account_id(&account_id))
                },
                ToOwned::to_owned,
            );

        let source_account_dir = vault_meta
            .as_ref()
            .and_then(|meta| viewer::resolve_source_account_dir_from_vault(meta, &account_id))
            .or(plain_src_dir);
        let source_available =
            is_source_available(vault_meta.as_ref(), source_account_dir.as_deref());

        let display_name = if has_decrypted_db {
            resolve_account_display_name_with_guard(
                viewer,
                &account_id,
                &wxid,
                &db_dir,
                source_account_dir,
            )
        } else {
            wxid.clone()
        };

        let is_active = cfg.active_account_id.as_deref() == Some(account_id.as_str());
        let last_synced_unix = read_manifest_last_synced_unix(&entry_dir.join("manifest.json"));

        items.push(ExportableAccountDto {
            account_id,
            wxid,
            display_name,
            has_decrypted_db,
            source_available,
            is_active,
            last_synced_unix,
        });
    }

    items.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.last_synced_unix.cmp(&a.last_synced_unix))
            .then_with(|| a.account_id.cmp(&b.account_id))
    });

    Ok(items)
}

fn resolve_account_display_name_with_guard(
    viewer: &ViewerState,
    account_id: &str,
    wxid: &str,
    db_dir: &Path,
    source_account_dir: Option<PathBuf>,
) -> String {
    let Ok(read_guard) = viewer.acquire_read_guard(account_id) else {
        return wxid.to_owned();
    };
    let display = match open_account_db_readonly(account_id, wxid, db_dir, source_account_dir) {
        Ok(db) => {
            let name = db.profile().display_name;
            db.close_connections();
            drop(db);
            name
        }
        Err(_) => wxid.to_owned(),
    };
    drop(read_guard);
    display
}

/// 持 `ViewerState` 只读守卫列出指定账号的会话列表供单账号导出筛选。
pub fn list_export_account_sessions(
    viewer: &ViewerState,
    account_id: &str,
) -> Result<Vec<ExportSessionItemDto>, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    list_export_account_sessions_with_paths(&paths, viewer, account_id)
}

/// 使用指定 [`ConfigPaths`] 只读列出指定账号的会话列表。
pub fn list_export_account_sessions_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    account_id: &str,
) -> Result<Vec<ExportSessionItemDto>, AppError> {
    let clean_account_id = account_id.trim();
    validate_account_id(clean_account_id)?;

    let cfg = load_config_with_paths(paths)?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);

    let read_guard = viewer.acquire_read_guard(clean_account_id)?;
    let db_dir = workspace_dir
        .join("accounts")
        .join(clean_account_id)
        .join("db");

    let vault_meta = match read_vault_metadata_and_v2_key(&workspace_dir, clean_account_id) {
        Ok((meta, opt_v2)) => {
            drop(opt_v2);
            Some(meta)
        }
        Err(_) => None,
    };

    let (plain_wxid, plain_src_dir, _) = if vault_meta.is_none() {
        crate::setup::resolve_fallback_plaintext_identity(&workspace_dir, clean_account_id)
    } else {
        (None, None, false)
    };

    let wxid = vault_meta
        .as_ref()
        .map(|m| m.wxid.trim())
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                plain_wxid
                    .unwrap_or_else(|| viewer::extract_wxid_from_account_id(clean_account_id))
            },
            ToOwned::to_owned,
        );
    let source_account_dir = vault_meta
        .as_ref()
        .and_then(|meta| viewer::resolve_source_account_dir_from_vault(meta, clean_account_id))
        .or(plain_src_dir);

    let db = open_account_db_readonly(clean_account_id, &wxid, &db_dir, source_account_dir)?;
    let sessions_res = db.list_sessions();
    db.close_connections();
    drop(db);
    drop(read_guard);

    let sessions = sessions_res?;
    Ok(sessions
        .into_iter()
        .map(|s| ExportSessionItemDto {
            session_id: s.session_id,
            title: s.title,
            is_group: s.is_group,
            last_timestamp: s.last_timestamp,
            is_folded: s.is_folded,
            session_kind: s.session_kind,
        })
        .collect())
}

struct PreparedHostExport {
    sources: Vec<ExportAccountSource>,
    read_guards: Vec<AccountReadGuard>,
    protected_dirs: Vec<PathBuf>,
    output_dir: PathBuf,
}

impl PreparedHostExport {
    fn cleanup(self) {
        close_and_drop_sources(self.sources);
        drop(self.read_guards);
    }
}

fn validate_export_time_bounds(
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    since_timestamp: Option<i64>,
) -> Result<(), AppError> {
    if let (Some(start), Some(end)) = (start_timestamp, end_timestamp)
        && start > end
    {
        return Err(AppError::invalid_argument(
            format!("起始时间戳 ({start}) 不能大于结束时间戳 ({end})。"),
            "请调整时间区间筛选条件后重新导出。",
        ));
    }
    if let (Some(since), Some(end)) = (since_timestamp, end_timestamp)
        && since > end
    {
        return Err(AppError::invalid_argument(
            format!("增量起始时间戳 ({since}) 不能大于结束时间戳 ({end})。"),
            "请调整增量起始时间或结束时间后重新导出。",
        ));
    }
    Ok(())
}

fn prepare_host_export(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    account_ids: &[String],
    raw_output_dir: &str,
    media: MediaExportOptions,
    allow_system_kvcomm: bool,
) -> Result<PreparedHostExport, AppError> {
    let prepared = prepare_export_sources_with_paths(
        paths,
        viewer,
        account_ids,
        media,
        allow_system_kvcomm,
    )?;
    let read_guards = prepared.read_guards;
    let protected_dirs = prepared.protected_dirs;
    let sources = prepared.sources;

    let output_dir = match validate_host_output_dir(raw_output_dir, &protected_dirs) {
        Ok(path) => path,
        Err(err) => {
            close_and_drop_sources(sources);
            drop(read_guards);
            return Err(err);
        }
    };

    Ok(PreparedHostExport {
        sources,
        read_guards,
        protected_dirs,
        output_dir,
    })
}

fn emit_export_progress(app_handle: &tauri::AppHandle, progress: &ExportProgressDto) {
    let _ = app_handle.emit("export:progress", progress);
}

/// 在生产环境中执行纯 `file://` 分片离线 HTML 导出，并实时向前端推送 `"export:progress"` 事件。
pub fn run_html_export(
    app_handle: &tauri::AppHandle,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunHtmlExportInput,
) -> Result<HtmlExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emit_progress = |progress: &ExportProgressDto| emit_export_progress(app_handle, progress);
    run_html_export_inner(
        &paths,
        export_state,
        viewer,
        input,
        true,
        Some(&emit_progress),
    )
}

/// 使用指定 [`ConfigPaths`] 执行纯 `file://` 分片离线 HTML 导出（隔离系统 `%APPDATA%` 探测）。
pub fn run_html_export_with_paths(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunHtmlExportInput,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<HtmlExportReportDto, AppError> {
    run_html_export_inner(paths, export_state, viewer, input, false, on_progress)
}

fn run_html_export_inner(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunHtmlExportInput,
    allow_system_kvcomm: bool,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<HtmlExportReportDto, AppError> {
    export_state.run_exclusive(|cancel_flag| {
        let started_at = Instant::now();
        validate_export_time_bounds(input.start_timestamp, input.end_timestamp, None)?;

        let host = prepare_host_export(
            paths,
            viewer,
            &input.account_ids,
            &input.output_dir,
            input.media,
            allow_system_kvcomm,
        )?;
        let read_guards = host.read_guards;

        let request = HtmlExportRequest {
            accounts: host.sources,
            output_dir: host.output_dir,
            session_ids: normalize_session_ids(input.session_ids.as_deref()),
            start_timestamp: input.start_timestamp,
            end_timestamp: input.end_timestamp,
            media: input.media,
            theme_default: input.theme_default,
        };

        let export_result = export_accounts_html(&request, Some(cancel_flag), on_progress);
        for src in &request.accounts {
            src.db.close_connections();
        }
        drop(request);
        drop(read_guards);

        let report = export_result?;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(map_html_export_report(report, elapsed_ms))
    })
}

fn map_html_export_report(report: HtmlExportReport, elapsed_ms: u64) -> HtmlExportReportDto {
    HtmlExportReportDto {
        output_dir: report.output_dir.to_string_lossy().into_owned(),
        index_html_path: report.index_html_path.to_string_lossy().into_owned(),
        account_count: report.account_count,
        session_count: report.session_count,
        chunk_count: report.chunk_count,
        total_messages: report.total_messages,
        assets_written: report.assets_written,
        assets_deduplicated: report.assets_deduplicated,
        asset_bytes: report.asset_bytes,
        decoded_media: report.decoded_media,
        fallback_media: report.fallback_media,
        missing_media: report.missing_media,
        cancelled: report.cancelled,
        elapsed_ms,
        warnings: report.warnings,
    }
}

/// 在生产环境中执行离线 Markdown 归档导出，并实时向前端推送 `"export:progress"` 事件。
pub fn run_markdown_export(
    app_handle: &tauri::AppHandle,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunMarkdownExportInput,
) -> Result<MarkdownExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emit_progress = |progress: &ExportProgressDto| emit_export_progress(app_handle, progress);
    run_markdown_export_inner(
        &paths,
        export_state,
        viewer,
        input,
        true,
        Some(&emit_progress),
    )
}

/// 使用指定 [`ConfigPaths`] 执行离线 Markdown 归档导出（隔离系统 `%APPDATA%` 探测）。
pub fn run_markdown_export_with_paths(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunMarkdownExportInput,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<MarkdownExportReportDto, AppError> {
    run_markdown_export_inner(paths, export_state, viewer, input, false, on_progress)
}

fn run_markdown_export_inner(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunMarkdownExportInput,
    allow_system_kvcomm: bool,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<MarkdownExportReportDto, AppError> {
    export_state.run_exclusive(|cancel_flag| {
        let started_at = Instant::now();
        validate_export_time_bounds(input.start_timestamp, input.end_timestamp, None)?;

        let host = prepare_host_export(
            paths,
            viewer,
            &input.account_ids,
            &input.output_dir,
            input.media,
            allow_system_kvcomm,
        )?;
        let read_guards = host.read_guards;

        let request = MarkdownExportRequest {
            accounts: host.sources,
            output_dir: host.output_dir,
            session_ids: normalize_session_ids(input.session_ids.as_deref()),
            start_timestamp: input.start_timestamp,
            end_timestamp: input.end_timestamp,
            media: input.media,
        };

        let export_result = export_accounts_markdown(&request, Some(cancel_flag), on_progress);
        for src in &request.accounts {
            src.db.close_connections();
        }
        drop(request);
        drop(read_guards);

        let report = export_result?;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(map_markdown_export_report(report, elapsed_ms))
    })
}

fn map_markdown_export_report(
    report: MarkdownExportReport,
    elapsed_ms: u64,
) -> MarkdownExportReportDto {
    MarkdownExportReportDto {
        output_dir: report.output_dir.to_string_lossy().into_owned(),
        readme_path: report.readme_path.to_string_lossy().into_owned(),
        account_count: report.account_count,
        session_count: report.session_count,
        total_messages: report.total_messages,
        assets_written: report.assets_written,
        assets_deduplicated: report.assets_deduplicated,
        asset_bytes: report.asset_bytes,
        decoded_media: report.decoded_media,
        fallback_media: report.fallback_media,
        missing_media: report.missing_media,
        cancelled: report.cancelled,
        elapsed_ms,
        warnings: report.warnings,
    }
}

/// 在生产环境中执行结构化增量游标 JSON 导出，并实时向前端推送 `"export:progress"` 事件。
pub fn run_json_export(
    app_handle: &tauri::AppHandle,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunJsonExportInput,
) -> Result<JsonExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emit_progress = |progress: &ExportProgressDto| emit_export_progress(app_handle, progress);
    run_json_export_inner(
        &paths,
        export_state,
        viewer,
        input,
        true,
        Some(&emit_progress),
    )
}

/// 使用指定 [`ConfigPaths`] 执行结构化增量游标 JSON 导出（隔离系统 `%APPDATA%` 探测）。
pub fn run_json_export_with_paths(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunJsonExportInput,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<JsonExportReportDto, AppError> {
    run_json_export_inner(paths, export_state, viewer, input, false, on_progress)
}

fn run_json_export_inner(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunJsonExportInput,
    allow_system_kvcomm: bool,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<JsonExportReportDto, AppError> {
    export_state.run_exclusive(|cancel_flag| {
        let started_at = Instant::now();
        validate_export_time_bounds(
            input.start_timestamp,
            input.end_timestamp,
            input.since_timestamp,
        )?;

        let host = prepare_host_export(
            paths,
            viewer,
            &input.account_ids,
            &input.output_dir,
            input.media,
            allow_system_kvcomm,
        )?;

        let cursor_path = match input.cursor_path.as_deref() {
            Some(raw) => match validate_host_cursor_path(
                raw,
                &host.protected_dirs,
                "输入游标文件路径",
                true,
            ) {
                Ok(p) => Some(p),
                Err(err) => {
                    host.cleanup();
                    return Err(err);
                }
            },
            None => None,
        };

        let cursor_out_path = match input.cursor_out_path.as_deref() {
            Some(raw) => match validate_host_cursor_path(
                raw,
                &host.protected_dirs,
                "输出游标文件路径",
                false,
            ) {
                Ok(p) => Some(p),
                Err(err) => {
                    host.cleanup();
                    return Err(err);
                }
            },
            None => None,
        };

        let read_guards = host.read_guards;
        let request = JsonExportRequest {
            accounts: host.sources,
            output_dir: host.output_dir,
            session_ids: normalize_session_ids(input.session_ids.as_deref()),
            start_timestamp: input.start_timestamp,
            end_timestamp: input.end_timestamp,
            media: input.media,
            cursor_path,
            cursor_out_path,
            since_timestamp: input.since_timestamp,
        };

        let export_result = export_accounts_json(&request, Some(cancel_flag), on_progress);
        for src in &request.accounts {
            src.db.close_connections();
        }
        drop(request);
        drop(read_guards);

        let report = export_result?;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(map_json_export_report(report, elapsed_ms))
    })
}

fn map_json_export_report(report: JsonExportReport, elapsed_ms: u64) -> JsonExportReportDto {
    JsonExportReportDto {
        output_dir: report.output_dir.to_string_lossy().into_owned(),
        manifest_path: report.manifest_path.to_string_lossy().into_owned(),
        cursor_out_path: report.cursor_out_path.to_string_lossy().into_owned(),
        account_count: report.account_count,
        session_count: report.session_count,
        total_messages: report.total_messages,
        skipped_by_cursor: report.skipped_by_cursor,
        global_next_since: report.global_next_since,
        assets_written: report.assets_written,
        assets_deduplicated: report.assets_deduplicated,
        asset_bytes: report.asset_bytes,
        decoded_media: report.decoded_media,
        fallback_media: report.fallback_media,
        missing_media: report.missing_media,
        cancelled: report.cancelled,
        elapsed_ms,
        warnings: report.warnings,
    }
}

/// 在生产环境中执行离线办公导出，并实时向前端推送 `"export:progress"` 事件。
pub fn run_office_export(
    app_handle: &tauri::AppHandle,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunOfficeExportInput,
) -> Result<OfficeExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emit_progress = |progress: &ExportProgressDto| emit_export_progress(app_handle, progress);
    run_office_export_inner(
        &paths,
        export_state,
        viewer,
        input,
        true,
        Some(&emit_progress),
    )
}

/// 使用指定 [`ConfigPaths`] 执行离线办公导出（隔离系统 `%APPDATA%` 探测）。
pub fn run_office_export_with_paths(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunOfficeExportInput,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<OfficeExportReportDto, AppError> {
    run_office_export_inner(paths, export_state, viewer, input, false, on_progress)
}

fn run_office_export_inner(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunOfficeExportInput,
    allow_system_kvcomm: bool,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<OfficeExportReportDto, AppError> {
    export_state.run_exclusive(|cancel_flag| {
        let started_at = Instant::now();
        validate_export_time_bounds(input.start_timestamp, input.end_timestamp, None)?;

        let host = prepare_host_export(
            paths,
            viewer,
            &input.account_ids,
            &input.output_dir,
            input.media,
            allow_system_kvcomm,
        )?;
        let read_guards = host.read_guards;

        let request = OfficeExportRequest {
            format: input.format,
            accounts: host.sources,
            output_dir: host.output_dir,
            session_ids: normalize_session_ids(input.session_ids.as_deref()),
            start_timestamp: input.start_timestamp,
            end_timestamp: input.end_timestamp,
            media: input.media,
        };

        let export_result = export_accounts_office(&request, Some(cancel_flag), on_progress);
        for src in &request.accounts {
            src.db.close_connections();
        }
        drop(request);
        drop(read_guards);

        let report = export_result?;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(map_office_export_report(report, elapsed_ms))
    })
}

fn map_office_export_report(
    report: OfficeExportReport,
    elapsed_ms: u64,
) -> OfficeExportReportDto {
    OfficeExportReportDto {
        format: report.format,
        output_dir: report.output_dir.to_string_lossy().into_owned(),
        index_path: report.index_path.to_string_lossy().into_owned(),
        account_count: report.account_count,
        session_count: report.session_count,
        contact_count: report.contact_count,
        total_messages: report.total_messages,
        files_written: report.files_written,
        assets_written: report.assets_written,
        assets_deduplicated: report.assets_deduplicated,
        asset_bytes: report.asset_bytes,
        decoded_media: report.decoded_media,
        fallback_media: report.fallback_media,
        missing_media: report.missing_media,
        cancelled: report.cancelled,
        elapsed_ms,
        warnings: report.warnings,
    }
}

/// 在只读账号守卫保护下生成离线 AI 语料脱敏预览与上下文 Token 估算。
pub fn preview_ai_corpus(
    viewer: &ViewerState,
    input: &PreviewAiCorpusInput,
) -> Result<AiCorpusPreviewDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    preview_ai_corpus_inner(&paths, viewer, input, true)
}

/// 使用指定 [`ConfigPaths`] 生成离线 AI 语料脱敏预览与 Token 估算（隔离系统 `%APPDATA%` 探测）。
pub fn preview_ai_corpus_with_paths(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    input: &PreviewAiCorpusInput,
) -> Result<AiCorpusPreviewDto, AppError> {
    preview_ai_corpus_inner(paths, viewer, input, false)
}

fn preview_ai_corpus_inner(
    paths: &ConfigPaths,
    viewer: &ViewerState,
    input: &PreviewAiCorpusInput,
    allow_system_kvcomm: bool,
) -> Result<AiCorpusPreviewDto, AppError> {
    validate_export_time_bounds(input.start_timestamp, input.end_timestamp, None)?;

    let prepared = prepare_export_sources_with_paths(
        paths,
        viewer,
        &input.account_ids,
        MediaExportOptions::text_only(),
        allow_system_kvcomm,
    )?;
    let read_guards = prepared.read_guards;
    let sources = prepared.sources;

    let session_filter = normalize_session_ids(input.session_ids.as_deref());
    let max_windows = input.max_preview_windows.unwrap_or(5).clamp(1, 20);
    let preview_result = build_ai_corpus_preview(
        &sources,
        session_filter.as_deref(),
        input.start_timestamp,
        input.end_timestamp,
        &input.options,
        max_windows,
        None,
    );

    close_and_drop_sources(sources);
    drop(read_guards);

    Ok(preview_result?)
}

/// 在生产环境中执行离线 AI 语料导出，并实时向前端推送 `"export:progress"` 事件。
pub fn run_ai_corpus_export(
    app_handle: &tauri::AppHandle,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunAiCorpusExportInput,
) -> Result<AiCorpusExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    let emit_progress = |progress: &ExportProgressDto| emit_export_progress(app_handle, progress);
    run_ai_corpus_export_inner(
        &paths,
        export_state,
        viewer,
        input,
        true,
        Some(&emit_progress),
    )
}

/// 使用指定 [`ConfigPaths`] 执行离线 AI 语料导出（隔离系统 `%APPDATA%` 探测）。
pub fn run_ai_corpus_export_with_paths(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunAiCorpusExportInput,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<AiCorpusExportReportDto, AppError> {
    run_ai_corpus_export_inner(paths, export_state, viewer, input, false, on_progress)
}

fn run_ai_corpus_export_inner(
    paths: &ConfigPaths,
    export_state: &ExportState,
    viewer: &ViewerState,
    input: &RunAiCorpusExportInput,
    allow_system_kvcomm: bool,
    on_progress: Option<&dyn Fn(&ExportProgressDto)>,
) -> Result<AiCorpusExportReportDto, AppError> {
    export_state.run_exclusive(|cancel_flag| {
        let started_at = Instant::now();
        validate_export_time_bounds(input.start_timestamp, input.end_timestamp, None)?;

        let host = prepare_host_export(
            paths,
            viewer,
            &input.account_ids,
            &input.output_dir,
            MediaExportOptions::text_only(),
            allow_system_kvcomm,
        )?;
        let read_guards = host.read_guards;

        let request = AiCorpusExportRequest {
            accounts: host.sources,
            output_dir: host.output_dir,
            session_ids: normalize_session_ids(input.session_ids.as_deref()),
            start_timestamp: input.start_timestamp,
            end_timestamp: input.end_timestamp,
            options: input.options.clone(),
        };

        let export_result = export_accounts_ai_corpus(&request, Some(cancel_flag), on_progress);
        for src in &request.accounts {
            src.db.close_connections();
        }
        drop(request);
        drop(read_guards);

        let report = export_result?;
        let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(map_ai_corpus_export_report(report, elapsed_ms))
    })
}

fn map_ai_corpus_export_report(
    report: AiCorpusExportReport,
    elapsed_ms: u64,
) -> AiCorpusExportReportDto {
    AiCorpusExportReportDto {
        format: report.format,
        output_dir: report.output_dir.to_string_lossy().into_owned(),
        primary_output_path: report.primary_output_path.to_string_lossy().into_owned(),
        manifest_path: report.manifest_path.to_string_lossy().into_owned(),
        account_count: report.account_count,
        session_count: report.session_count,
        window_count: report.window_count,
        turn_count: report.turn_count,
        source_message_count: report.source_message_count,
        filtered_noise_count: report.filtered_noise_count,
        filtered_sessions_count: report.filtered_sessions_count,
        merged_burst_count: report.merged_burst_count,
        estimated_tokens: report.estimated_tokens,
        files_written: report.files_written,
        redaction_stats: report.redaction_stats,
        cancelled: report.cancelled,
        elapsed_ms,
        warnings: report.warnings,
    }
}

/// 协作式中止当前正在执行的离线导出任务；若当前无运行中任务则返回 `false`。
#[must_use]
pub fn cancel_export(export_state: &ExportState) -> bool {
    export_state.cancel()
}

// ---------------------------------------------------------------------------
// 6. 单元测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Barrier;
    use std::thread;

    use chatfolio_core_crypto::test_support::{
        build_plaintext_sqlite_with_reserve, write_synthetic_encrypted_db,
    };
    use chatfolio_core_crypto::{DecryptAccountOptions, KeyHex, OfflineV2MediaKey, SALT_SIZE};
    use chatfolio_core_db::synthetic::generate_synthetic_account;
    use chatfolio_core_export::ExportCursorFile;
    use chatfolio_core_key::{AccountSourceKind, KeySet, VaultMetadata, save_verified_vault};
    use chatfolio_core_media::V2_HEADER_PREFIX;
    use tempfile::TempDir;

    const SYNTHETIC_HEX: &str =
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

    fn setup_workspace_with_accounts(
        root: &Path,
        account_names: &[&str],
    ) -> (
        ConfigPaths,
        PathBuf,
        Vec<chatfolio_core_db::synthetic::SyntheticWorkspace>,
    ) {
        let paths = test_paths_for(root);
        let workspace_dir = paths.default_workspace_dir.clone();
        let mut synths = Vec::with_capacity(account_names.len());

        for (idx, acc_id) in account_names.iter().enumerate() {
            let synth_root = root.join(format!("seed_{idx}"));
            let synth = must_ok(generate_synthetic_account(&synth_root), "生成合成账号");
            let target_acc_dir = workspace_dir.join("accounts").join(acc_id);
            let target_db_dir = target_acc_dir.join("db");
            copy_dir_recursive(&synth.decrypted_db_dir, &target_db_dir);

            let src_acc_dir = root.join("sources").join(acc_id);
            copy_dir_recursive(&synth.source_account_dir, &src_acc_dir);

            let mut updated_synth = synth;
            updated_synth.account_id = (*acc_id).to_owned();
            updated_synth.decrypted_db_dir = target_db_dir;
            updated_synth.source_account_dir = src_acc_dir;
            synths.push(updated_synth);
        }

        let cfg = GlobalConfig {
            schema_version: 1,
            workspace_dir: workspace_dir.to_string_lossy().into_owned(),
            active_account_id: account_names.first().map(|s| (*s).to_owned()),
            update_check_enabled: false,
            proxy_url: None,
            theme: config::ThemePreference::System,
            ffmpeg_path: None,
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "写入测试 config.json",
        );

        (paths, workspace_dir, synths)
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        must_ok(fs::create_dir_all(dst), "创建目标目录");
        for entry in must_ok(fs::read_dir(src), "遍历源目录").flatten() {
            let p = entry.path();
            let target = dst.join(entry.file_name());
            if p.is_dir() {
                copy_dir_recursive(&p, &target);
            } else if p.is_file() {
                must_ok(fs::copy(&p, &target), "复制测试文件");
            }
        }
    }

    fn write_vault_with_source(
        workspace_dir: &Path,
        account_id: &str,
        wxid: &str,
        source_account_dir: &Path,
        v2_media_key: Option<OfflineV2MediaKey>,
    ) {
        let scratch = workspace_dir.join(format!("_vault_scratch_{account_id}"));
        must_ok(fs::create_dir_all(&scratch), "创建加密临时目录");
        let db_storage_dir = source_account_dir.join("db_storage");
        let key = must_ok(KeyHex::from_passphrase_hex(SYNTHETIC_HEX), "解析主密钥");
        must_ok(
            write_synthetic_encrypted_db(
                &scratch,
                &db_storage_dir.join("contact.db"),
                &key,
                [0x44_u8; SALT_SIZE],
                &["CREATE TABLE contact(username TEXT PRIMARY KEY);"],
            ),
            "生成加密锚点库",
        );
        let _ = fs::remove_dir_all(&scratch);

        let mut ks = KeySet::with_master_key(key);
        ks.v2_media_key = v2_media_key;

        let meta = VaultMetadata::new(
            account_id,
            wxid,
            AccountSourceKind::OfflineDirectory,
            db_storage_dir.to_string_lossy().as_ref(),
        )
        .with_xwechat_files_dir(source_account_dir.to_string_lossy().as_ref());

        must_ok(
            save_verified_vault(workspace_dir, &meta, &ks, &[]),
            "写入测试 vault.dpapi",
        );
    }

    fn collect_chunk_js_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_chunk_js_files(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("js") {
                out.push(p);
            }
        }
    }

    #[test]
    fn list_exportable_accounts_and_sessions_return_expected_metadata() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_exp_01"]);
        let synth = &synths[0];

        write_vault_with_source(
            &workspace_dir,
            &synth.account_id,
            &synth.wxid,
            &synth.source_account_dir,
            None,
        );

        let manifest_path = workspace_dir
            .join("accounts")
            .join(&synth.account_id)
            .join("manifest.json");
        let manifest = DecryptManifest {
            last_synced_unix: Some(1_764_320_111),
            entries: BTreeMap::new(),
            ..Default::default()
        };
        let manifest_json = must_ok(serde_json::to_string_pretty(&manifest), "序列化清单");
        must_ok(fs::write(&manifest_path, manifest_json), "写入 manifest.json");

        // 再创建一个仅有 vault.dpapi 但尚无 db/ 的待初始化账号
        let pending_src = temp.path().join("sources").join("wxid_synthetic_exp_pending");
        write_vault_with_source(
            &workspace_dir,
            "wxid_synthetic_exp_pending",
            "wxid_synthetic_exp_pending",
            &pending_src,
            None,
        );
        // 清理不存在的 db_storage 不会影响 vault.dpapi，移除源目录验证 source_available = false
        let _ = fs::remove_dir_all(&pending_src);

        let viewer = ViewerState::default();
        let accounts = must_ok(
            list_exportable_accounts_with_paths(&paths, &viewer),
            "列出可导出账号",
        );
        assert_eq!(accounts.len(), 2);

        assert_eq!(accounts[0].account_id, "wxid_synthetic_exp_01");
        assert_eq!(accounts[0].wxid, synth.wxid);
        assert!(accounts[0].has_decrypted_db);
        assert!(accounts[0].source_available);
        assert!(accounts[0].is_active);
        assert_eq!(accounts[0].last_synced_unix, Some(1_764_320_111));

        assert_eq!(accounts[1].account_id, "wxid_synthetic_exp_pending");
        assert!(!accounts[1].has_decrypted_db);
        assert!(!accounts[1].source_available);
        assert!(!accounts[1].is_active);
        assert_eq!(accounts[1].last_synced_unix, None);

        let sessions = must_ok(
            list_export_account_sessions_with_paths(&paths, &viewer, "wxid_synthetic_exp_01"),
            "列出账号会话",
        );
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, synth.group_session_id);
        assert!(sessions[0].is_group);
        assert_eq!(sessions[1].session_id, synth.direct_session_id);
        assert!(!sessions[1].is_group);

        let missing_db_err = must_err(
            list_export_account_sessions_with_paths(&paths, &viewer, "wxid_synthetic_exp_pending"),
            "无明文库账号应返回 DECRYPTED_DB_MISSING",
        );
        assert_eq!(missing_db_err.code, "DECRYPTED_DB_MISSING");

        let invalid_id_err = must_err(
            list_export_account_sessions_with_paths(&paths, &viewer, "../evil"),
            "非法 account_id 应拦截",
        );
        assert_eq!(invalid_id_err.code, "INVALID_ACCOUNT_ID");
        assert_eq!(viewer.active_reader_count("wxid_synthetic_exp_01"), 0);
    }

    #[test]
    fn multi_account_html_export_creates_jsonp_dedup_assets_and_releases_guards() {
        let temp = must_ok(TempDir::new(), "创建双账号临时目录");
        let (paths, workspace_dir, synths) = setup_workspace_with_accounts(
            temp.path(),
            &["wxid_synthetic_multi_a", "wxid_synthetic_multi_b"],
        );
        for synth in &synths {
            write_vault_with_source(
                &workspace_dir,
                &synth.account_id,
                &synth.wxid,
                &synth.source_account_dir,
                None,
            );
        }

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let out_dir = temp.path().join("html_archive_out");
        let events = Arc::new(Mutex::new(Vec::<ExportProgressDto>::new()));
        let events_ref = Arc::clone(&events);

        let input = RunHtmlExportInput {
            account_ids: vec![
                "wxid_synthetic_multi_a".to_owned(),
                "wxid_synthetic_multi_b".to_owned(),
            ],
            session_ids: None,
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::all(),
            theme_default: HtmlThemeDefault::Dark,
        };

        let report = must_ok(
            run_html_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &input,
                Some(&move |p: &ExportProgressDto| {
                    events_ref
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(p.clone());
                }),
            ),
            "执行多账号 HTML 导出",
        );

        assert!(!report.cancelled);
        assert_eq!(report.account_count, 2);
        assert!(report.session_count >= 4);
        assert!(report.chunk_count >= 4);
        assert!(report.total_messages >= 10);
        assert!(report.assets_written > 0);
        assert!(report.assets_deduplicated >= 1, "跨账号相同媒体资产应触发去重");
        assert!(report.asset_bytes > 0);
        assert!(!export_state.is_running());

        assert!(Path::new(&report.index_html_path).is_file());
        let manifest_path = out_dir.join("data").join("manifest.js");
        let manifest_js = must_ok(fs::read_to_string(&manifest_path), "读取 manifest.js");
        assert!(manifest_js.starts_with("window.__CHATFOLIO_REGISTER_MANIFEST__("));
        assert!(manifest_js.contains("wxid_synthetic_multi_a"));
        assert!(manifest_js.contains("wxid_synthetic_multi_b"));

        let mut chunk_files = Vec::new();
        collect_chunk_js_files(&out_dir.join("data").join("accounts"), &mut chunk_files);
        assert!(chunk_files.len() >= 4);
        for chunk in &chunk_files {
            let content = must_ok(fs::read_to_string(chunk), "读取 JSONP 分片");
            assert!(content.starts_with("window.__CHATFOLIO_REGISTER_CHUNK__("));
            assert!(!content.contains("aes_key"));
            assert!(!content.contains("aeskey"));
        }

        let assets_dir = out_dir.join("assets");
        assert!(assets_dir.is_dir());

        let recorded_events = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(recorded_events.iter().any(|e| e.phase == "preparing"));
        assert!(recorded_events.iter().any(|e| e.phase == "exporting_messages"));
        assert!(recorded_events.iter().any(|e| e.phase == "writing_manifest"));
        assert!(recorded_events.iter().any(|e| e.phase == "completed"));

        // 验证导出结束后已释放全部只读守卫与 SQLite 句柄，写锁可立即获取
        assert_eq!(viewer.active_reader_count("wxid_synthetic_multi_a"), 0);
        assert_eq!(viewer.active_reader_count("wxid_synthetic_multi_b"), 0);
        let wg_a = must_ok(
            viewer.acquire_write_guard("wxid_synthetic_multi_a"),
            "导出结束后应立即释放读锁",
        );
        drop(wg_a);
    }

    #[allow(clippy::many_single_char_names, clippy::unreadable_literal)]
    fn compute_md5_hex_for_test(input: &str) -> String {
        use core::fmt::Write as _;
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

    #[test]
    fn text_only_mode_skips_assets_and_aes_key_never_leaks() {
        let temp = must_ok(TempDir::new(), "创建纯文本导出测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_text_only"]);
        let synth = &synths[0];
        write_vault_with_source(
            &workspace_dir,
            &synth.account_id,
            &synth.wxid,
            &synth.source_account_dir,
            None,
        );

        // 向独立分片 message_2.db 注入带敏感 aes_key / Quote XML 的记录，验证输出分片绝不泄漏
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test(&synth.direct_session_id));
        let sql = format!(
            "CREATE TABLE Name2Id (id INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id (id, user_name) VALUES (1, '{wxid}');
             INSERT INTO Name2Id (id, user_name) VALUES (2, '{direct}');
             CREATE TABLE \"{msg_table}\" (
                 local_id INTEGER PRIMARY KEY,
                 server_id INTEGER,
                 local_type INTEGER,
                 real_sender_id INTEGER,
                 create_time INTEGER,
                 WCDB_CT_message_content INTEGER DEFAULT 0,
                 message_content BLOB,
                 packed_info_data BLOB
             );
             INSERT INTO \"{msg_table}\" VALUES (901, 90001, 49, 1, 1764321000, 0, CAST('<msg><appmsg><type>57</type><title>你好</title><refermsg><content>&lt;msg&gt;&lt;img aeskey=\"TOP_SECRET_AES_KEY_XYZ\" /&gt;&lt;/msg&gt;</content><displayname>Alice</displayname><type>3</type></refermsg></appmsg></msg>' AS BLOB), NULL);
             INSERT INTO \"{msg_table}\" VALUES (902, 90002, 3, 1, 1764321010, 0, CAST('<msg><img aeskey=\"TOP_SECRET_IMG_AES_999\" md5=\"00112233445566778899aabbccddeeff\" length=\"1234\" /></msg>' AS BLOB), NULL);",
            wxid = synth.wxid,
            direct = synth.direct_session_id,
        );
        must_ok(
            build_plaintext_sqlite_with_reserve(&synth.decrypted_db_dir, "message_2.db", &[&sql]),
            "写入含敏感字段的 message_2.db 分片",
        );

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let out_dir = temp.path().join("text_only_out");

        let input = RunHtmlExportInput {
            account_ids: vec![synth.account_id.clone()],
            session_ids: Some(vec![synth.direct_session_id.clone()]),
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::text_only(),
            theme_default: HtmlThemeDefault::Light,
        };

        let report = must_ok(
            run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
            "执行纯文本导出",
        );

        assert!(!report.cancelled);
        assert_eq!(report.session_count, 1);
        assert_eq!(report.total_messages, 12, "应包含原 10 条及新注入的 2 条敏感样本消息");
        assert_eq!(report.assets_written, 0);
        assert_eq!(report.assets_deduplicated, 0);
        assert_eq!(report.asset_bytes, 0);
        assert_eq!(report.decoded_media, 0);
        assert!(!out_dir.join("assets").exists());

        let mut chunk_files = Vec::new();
        collect_chunk_js_files(&out_dir.join("data"), &mut chunk_files);
        assert_ne!(chunk_files.len(), 0);
        for chunk in chunk_files {
            let content = must_ok(fs::read_to_string(&chunk), "读取分片");
            assert!(!content.contains("TOP_SECRET_AES_KEY_XYZ"));
            assert!(!content.contains("TOP_SECRET_IMG_AES_999"));
            assert!(!content.contains("aes_key"));
            assert!(!content.contains("aeskey"));
        }
    }

    #[test]
    fn rejects_overlapping_workspace_db_and_source_directories() {
        let temp = must_ok(TempDir::new(), "创建路径重叠测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_overlap"]);
        let synth = &synths[0];
        write_vault_with_source(
            &workspace_dir,
            &synth.account_id,
            &synth.wxid,
            &synth.source_account_dir,
            None,
        );

        let export_state = ExportState::default();
        let viewer = ViewerState::default();

        let conflict_targets = [
            workspace_dir.clone(),
            workspace_dir.join("accounts"),
            workspace_dir.join("accounts").join(&synth.account_id).join("db"),
            workspace_dir
                .join("accounts")
                .join(&synth.account_id)
                .join("db")
                .join("nested_out"),
            synth.source_account_dir.clone(),
            synth.source_account_dir.join("db_storage"),
            temp.path().join("xwechat_files").join("my_export"),
            temp.path().join("something").join("db_storage").join("sub"),
        ];

        for bad_out in conflict_targets {
            let input = RunHtmlExportInput {
                account_ids: vec![synth.account_id.clone()],
                session_ids: None,
                output_dir: bad_out.to_string_lossy().into_owned(),
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::text_only(),
                theme_default: HtmlThemeDefault::System,
            };
            let err = must_err(
                run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
                &format!("重叠路径 `{}` 必须被拒绝", bad_out.display()),
            );
            assert_eq!(err.code, "EXPORT_CONFLICT");
        }

        // 同时确认非法的相对路径与 .. 跳转段返回 INVALID_ARGUMENT
        for invalid_out in ["relative/out", &format!("{}\\..\\evil", temp.path().display())] {
            let input = RunHtmlExportInput {
                account_ids: vec![synth.account_id.clone()],
                session_ids: None,
                output_dir: invalid_out.to_owned(),
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::text_only(),
                theme_default: HtmlThemeDefault::System,
            };
            let err = must_err(
                run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
                &format!("非法路径 `{invalid_out}` 必须被拒绝"),
            );
            assert_eq!(err.code, "INVALID_ARGUMENT");
        }
    }

    #[test]
    fn busy_account_write_guard_returns_account_busy() {
        let temp = must_ok(TempDir::new(), "创建写锁冲突测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_busy"]);
        let synth = &synths[0];

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let _write_guard = must_ok(
            viewer.acquire_write_guard(&synth.account_id),
            "获取账号排他写守卫",
        );

        let sess_err = must_err(
            list_export_account_sessions_with_paths(&paths, &viewer, &synth.account_id),
            "写锁活跃期间列出会话必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(sess_err.code, "ACCOUNT_BUSY");

        let out_dir = temp.path().join("busy_out");
        let input = RunHtmlExportInput {
            account_ids: vec![synth.account_id.clone()],
            session_ids: None,
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::text_only(),
            theme_default: HtmlThemeDefault::System,
        };
        let export_err = must_err(
            run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
            "写锁活跃期间导出必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(export_err.code, "ACCOUNT_BUSY");
        assert!(!export_state.is_running());
    }

    #[test]
    fn export_state_rejects_concurrent_reentry_with_export_in_progress() {
        let temp = must_ok(TempDir::new(), "创建并发互斥测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_mutex"]);
        let synth = &synths[0];

        let export_state = ExportState::default();
        let viewer = ViewerState::default();

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let state_bg = export_state.clone();
        let entered_bg = Arc::clone(&entered);
        let release_bg = Arc::clone(&release);

        let handle = thread::spawn(move || {
            state_bg.run_exclusive(|_| {
                entered_bg.wait();
                release_bg.wait();
                Ok(())
            })
        });

        entered.wait();
        assert!(export_state.is_running());

        let out_dir = temp.path().join("reentry_out");
        let input = RunHtmlExportInput {
            account_ids: vec![synth.account_id.clone()],
            session_ids: None,
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::text_only(),
            theme_default: HtmlThemeDefault::System,
        };
        let reentry_err = must_err(
            run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
            "导出进行中再次触发必须返回 EXPORT_IN_PROGRESS",
        );
        assert_eq!(reentry_err.code, "EXPORT_IN_PROGRESS");

        release.wait();
        let bg_res = must_ok(handle.join(), "等待后台导出线程");
        must_ok(bg_res, "后台占位导出应正常结束");
        assert!(!export_state.is_running());

        // 互斥槽位释放后应允许正常执行导出
        let report = must_ok(
            run_html_export_with_paths(&paths, &export_state, &viewer, &input, None),
            "槽位释放后应允许重新导出",
        );
        assert!(!report.cancelled);
    }

    #[test]
    fn cancel_export_aborts_running_export_and_returns_false_when_idle() {
        let temp = must_ok(TempDir::new(), "创建取消测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_cancel"]);
        let synth = &synths[0];

        let export_state = ExportState::default();
        assert!(!cancel_export(&export_state), "空闲时 cancel_export 应返回 false");

        let viewer = ViewerState::default();
        let out_dir = temp.path().join("cancel_out");
        let input = RunHtmlExportInput {
            account_ids: vec![synth.account_id.clone()],
            session_ids: None,
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::text_only(),
            theme_default: HtmlThemeDefault::System,
        };

        let state_ref = export_state.clone();
        let cancel_called = Arc::new(AtomicBool::new(false));
        let cancel_called_cb = Arc::clone(&cancel_called);
        let report = must_ok(
            run_html_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &input,
                Some(&move |progress: &ExportProgressDto| {
                    if progress.phase == "preparing" {
                        let accepted = cancel_export(&state_ref);
                        cancel_called_cb.store(accepted, Ordering::Relaxed);
                    }
                }),
            ),
            "协作取消应安全返回取消报告",
        );

        assert!(cancel_called.load(Ordering::Relaxed));
        assert!(report.cancelled);
        assert!(!export_state.is_running());
        assert!(!cancel_export(&export_state));
        assert_eq!(viewer.active_reader_count(&synth.account_id), 0);
        // 避免编译器报 unused import 警告（保持与 DecryptAccountOptions / V2_HEADER_PREFIX 校验一致）
        let _ = DecryptAccountOptions::for_workspace(
            synth.source_account_dir.join("db_storage"),
            &paths.default_workspace_dir,
            &synth.account_id,
        );
        assert_eq!(V2_HEADER_PREFIX.len(), 6);
    }

    fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_files_with_ext(&p, ext, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
                out.push(p);
            }
        }
    }

    fn inject_message_2_rows(
        decrypted_db_dir: &Path,
        wxid: &str,
        session_id: &str,
        rows_sql: &str,
    ) {
        let msg_table = format!("Msg_{}", compute_md5_hex_for_test(session_id));
        let sql = format!(
            "CREATE TABLE Name2Id (id INTEGER PRIMARY KEY, user_name TEXT NOT NULL);
             INSERT INTO Name2Id (id, user_name) VALUES (1, '{wxid}');
             INSERT INTO Name2Id (id, user_name) VALUES (2, '{session_id}');
             CREATE TABLE \"{msg_table}\" (
                 local_id INTEGER PRIMARY KEY,
                 server_id INTEGER,
                 local_type INTEGER,
                 real_sender_id INTEGER,
                 create_time INTEGER,
                 WCDB_CT_message_content INTEGER DEFAULT 0,
                 message_content BLOB,
                 packed_info_data BLOB
             );
             {rows_sql}"
        );
        must_ok(
            build_plaintext_sqlite_with_reserve(decrypted_db_dir, "message_2.db", &[&sql]),
            "写入测试 message_2.db 分片",
        );
    }

    fn make_json_export_input(
        account_id: &str,
        session_ids: Option<Vec<String>>,
        output_dir: &Path,
        cursor_path: Option<String>,
        cursor_out_path: Option<String>,
    ) -> RunJsonExportInput {
        RunJsonExportInput {
            account_ids: vec![account_id.to_owned()],
            session_ids,
            output_dir: output_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::text_only(),
            cursor_path,
            cursor_out_path,
            since_timestamp: None,
        }
    }

    fn read_cursor_file_for_test(path: &str) -> ExportCursorFile {
        let text = must_ok(fs::read_to_string(path), "读取 cursor.json");
        must_ok(serde_json::from_str(&text), "反序列化 cursor.json")
    }

    fn write_v1_xor_synthetic_jpeg(source_account_dir: &Path) {
        let mut synthetic_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00];
        synthetic_jpeg.extend(std::iter::repeat_n(0x42_u8, 64));
        synthetic_jpeg.extend_from_slice(&[0xFF, 0xD9]);
        let v1_xor: Vec<u8> = synthetic_jpeg.into_iter().map(|b| b ^ 0x5A).collect();
        must_ok(
            fs::write(
                source_account_dir
                    .join("msg")
                    .join("attach")
                    .join("2026-11")
                    .join("synthetic_img.dat"),
                v1_xor,
            ),
            "写入 V1 XOR 合成图片",
        );
    }

    #[test]
    fn markdown_export_creates_readme_session_md_relative_assets_and_strips_aes_key() {
        let temp = must_ok(TempDir::new(), "创建 Markdown 导出测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_md_host"]);
        let synth = &synths[0];
        write_vault_with_source(
            &workspace_dir,
            &synth.account_id,
            &synth.wxid,
            &synth.source_account_dir,
            None,
        );
        write_v1_xor_synthetic_jpeg(&synth.source_account_dir);

        let msg_table = format!("Msg_{}", compute_md5_hex_for_test(&synth.direct_session_id));
        let row_sql = format!(
            "INSERT INTO \"{msg_table}\" VALUES (910, 91001, 3, 1, 1764321100, 0, CAST('<msg><img aeskey=\"TOP_SECRET_MD_HOST_AES\" md5=\"{img_md5}\" length=\"256\" /></msg>' AS BLOB), NULL);",
            img_md5 = synth.existing_image_md5,
        );
        inject_message_2_rows(
            &synth.decrypted_db_dir,
            &synth.wxid,
            &synth.direct_session_id,
            &row_sql,
        );

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let out_dir = temp.path().join("markdown_archive_out");
        let events = Arc::new(Mutex::new(Vec::<ExportProgressDto>::new()));
        let events_ref = Arc::clone(&events);

        let input = RunMarkdownExportInput {
            account_ids: vec![synth.account_id.clone()],
            session_ids: None,
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_timestamp: None,
            end_timestamp: None,
            media: MediaExportOptions::all(),
        };

        let report = must_ok(
            run_markdown_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &input,
                Some(&move |p: &ExportProgressDto| {
                    events_ref
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(p.clone());
                }),
            ),
            "执行 Markdown 导出",
        );

        assert!(!report.cancelled);
        assert_eq!(report.account_count, 1);
        assert!(report.session_count >= 2);
        assert!(report.total_messages >= 10);
        assert!(report.assets_written > 0);
        assert!(!export_state.is_running());

        let readme = must_ok(
            fs::read_to_string(Path::new(&report.readme_path)),
            "读取 README.md",
        );
        assert!(readme.contains(&synth.account_id));
        assert!(!readme.to_ascii_lowercase().contains("aes_key"));
        assert!(!readme.to_ascii_lowercase().contains("aeskey"));

        let mut md_files = Vec::new();
        collect_files_with_ext(&out_dir.join("accounts"), "md", &mut md_files);
        assert!(md_files.len() >= 2);
        let mut combined_md = String::new();
        for md_file in &md_files {
            let content = must_ok(fs::read_to_string(md_file), "读取会话 Markdown");
            assert!(!content.contains("TOP_SECRET_MD_HOST_AES"));
            assert!(!content.to_ascii_lowercase().contains("aes_key"));
            assert!(!content.to_ascii_lowercase().contains("aeskey"));
            combined_md.push_str(&content);
        }
        assert!(combined_md.contains("../../assets/"));

        let recorded_events = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for expected_phase in ["preparing", "exporting_messages", "writing_manifest", "completed"] {
            assert!(recorded_events.iter().any(|e| e.phase == expected_phase));
        }

        assert_eq!(viewer.active_reader_count(&synth.account_id), 0);
        let wg = must_ok(
            viewer.acquire_write_guard(&synth.account_id),
            "Markdown 导出结束后应立即释放读锁",
        );
        drop(wg);
    }

    fn find_session_watermark(cursor: &ExportCursorFile, session_id: &str) -> chatfolio_core_export::ExportSessionCursor {
        must_ok(
            cursor
                .sessions
                .values()
                .find(|w| w.session_id == session_id)
                .cloned()
                .ok_or("缺少目标会话游标水位"),
            "获取会话游标水位",
        )
    }

    #[test]
    fn json_export_two_round_incremental_cursor_and_zero_delta_stability() {
        let temp = must_ok(TempDir::new(), "创建 JSON 增量游标测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_json_host"]);
        let synth = &synths[0];
        write_vault_with_source(&workspace_dir, &synth.account_id, &synth.wxid, &synth.source_account_dir, None);

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let session_filter = Some(vec![synth.direct_session_id.clone()]);

        let out1 = temp.path().join("json_round1");
        let input1 = make_json_export_input(&synth.account_id, session_filter.clone(), &out1, None, None);
        let report1 = must_ok(
            run_json_export_with_paths(&paths, &export_state, &viewer, &input1, None),
            "执行第一轮 JSON 导出",
        );
        assert!(!report1.cancelled && report1.account_count == 1 && report1.session_count == 1);
        assert!(report1.total_messages > 0 && report1.skipped_by_cursor == 0);
        assert!(Path::new(&report1.manifest_path).is_file() && Path::new(&report1.cursor_out_path).is_file());

        let cursor1 = read_cursor_file_for_test(&report1.cursor_out_path);
        assert_eq!(cursor1.schema_version, 1);
        assert_eq!(cursor1.global_next_since, report1.global_next_since);
        let last_ts = find_session_watermark(&cursor1, &synth.direct_session_id).last_timestamp;
        let round1_count = report1.total_messages;

        let msg_table = format!("Msg_{}", compute_md5_hex_for_test(&synth.direct_session_id));
        let rows_sql = format!(
            "INSERT INTO \"{msg_table}\" VALUES (920, 92001, 1, 2, {last_ts}, 0, CAST('同秒新增增量消息' AS BLOB), NULL);
             INSERT INTO \"{msg_table}\" VALUES (921, 92002, 3, 1, {next_ts}, 0, CAST('<msg><img aeskey=\"TOP_SECRET_JSON_HOST_AES\" md5=\"{img_md5}\" length=\"300\" /></msg>' AS BLOB), NULL);",
            next_ts = last_ts + 60,
            img_md5 = synth.existing_image_md5,
        );
        inject_message_2_rows(&synth.decrypted_db_dir, &synth.wxid, &synth.direct_session_id, &rows_sql);

        let out2 = temp.path().join("json_round2");
        let custom_cursor2 = temp.path().join("cursors").join("round2_cursor.json");
        let input2 = make_json_export_input(
            &synth.account_id,
            session_filter.clone(),
            &out2,
            Some(report1.cursor_out_path),
            Some(custom_cursor2.to_string_lossy().into_owned()),
        );
        let report2 = must_ok(
            run_json_export_with_paths(&paths, &export_state, &viewer, &input2, None),
            "执行第二轮增量 JSON 导出",
        );
        assert!(!report2.cancelled && report2.total_messages == 2);
        assert_eq!(report2.skipped_by_cursor, round1_count);
        assert!(report2.skipped_by_cursor > 0 && custom_cursor2.is_file());
        assert_eq!(report2.global_next_since, Some(last_ts + 60));

        let mut json_files = Vec::new();
        collect_files_with_ext(&out2.join("accounts"), "json", &mut json_files);
        assert_eq!(json_files.len(), 1);
        let session_json2 = must_ok(fs::read_to_string(&json_files[0]), "读取第二轮会话 JSON");
        assert!(session_json2.contains("同秒新增增量消息"));
        assert!(!session_json2.contains("TOP_SECRET_JSON_HOST_AES"));
        assert!(!session_json2.to_ascii_lowercase().contains("aes_key"));
        assert!(!session_json2.to_ascii_lowercase().contains("aeskey"));

        let out3 = temp.path().join("json_round3");
        let input3 = make_json_export_input(
            &synth.account_id,
            session_filter,
            &out3,
            Some(report2.cursor_out_path),
            None,
        );
        let report3 = must_ok(
            run_json_export_with_paths(&paths, &export_state, &viewer, &input3, None),
            "执行第三轮空增量 JSON 导出",
        );
        assert!(!report3.cancelled && report3.total_messages == 0);
        assert_eq!(report3.skipped_by_cursor, round1_count + 2);
        assert_eq!(report3.global_next_since, Some(last_ts + 60));

        let cursor3 = read_cursor_file_for_test(&report3.cursor_out_path);
        let wm3 = find_session_watermark(&cursor3, &synth.direct_session_id);
        let expected_shard = format!("message_2.db::{msg_table}");
        assert_eq!(
            (wm3.last_timestamp, wm3.last_local_id, wm3.last_shard.as_str()),
            (last_ts + 60, 921, expected_shard.as_str())
        );
        assert_eq!(wm3.exported_count, u64::try_from(round1_count + 2).unwrap_or(u64::MAX));
        assert_eq!(viewer.active_reader_count(&synth.account_id), 0);
        drop(must_ok(viewer.acquire_write_guard(&synth.account_id), "JSON 导出结束后应立即释放读锁"));
    }

    fn assert_json_export_err_code(
        paths: &ConfigPaths,
        export_state: &ExportState,
        viewer: &ViewerState,
        input: &RunJsonExportInput,
        expected_code: &str,
        ctx: &str,
    ) {
        let err = must_err(run_json_export_with_paths(paths, export_state, viewer, input, None), ctx);
        assert_eq!(err.code, expected_code, "{ctx}");
    }

    #[test]
    fn json_export_rejects_missing_or_invalid_cursor_path_and_overlapping_cursor_out_path() {
        let temp = must_ok(TempDir::new(), "创建游标路径校验测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_cursor_guard"]);
        let synth = &synths[0];
        write_vault_with_source(&workspace_dir, &synth.account_id, &synth.wxid, &synth.source_account_dir, None);

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let valid_out = temp.path().join("json_guard_out");

        let missing_cursor = temp.path().join("missing_cursor.json");
        assert_json_export_err_code(
            &paths,
            &export_state,
            &viewer,
            &make_json_export_input(&synth.account_id, None, &valid_out, Some(missing_cursor.to_string_lossy().into_owned()), None),
            "INVALID_ARGUMENT",
            "缺失 cursor_path 必须明确报错",
        );

        let bad_cursor_file = temp.path().join("corrupt_cursor.json");
        must_ok(fs::write(&bad_cursor_file, "{not_valid_json"), "写入损坏游标");
        assert_json_export_err_code(
            &paths,
            &export_state,
            &viewer,
            &make_json_export_input(&synth.account_id, None, &valid_out, Some(bad_cursor_file.to_string_lossy().into_owned()), None),
            "JSON_ERROR",
            "损坏 cursor_path 必须返回结构化错误",
        );

        for bad_rel in ["", "relative_cursor.json", &format!("{}\\..\\evil_cursor.json", temp.path().display())] {
            assert_json_export_err_code(
                &paths,
                &export_state,
                &viewer,
                &make_json_export_input(&synth.account_id, None, &valid_out, Some(bad_rel.to_owned()), None),
                "INVALID_ARGUMENT",
                &format!("非法输入游标路径 `{bad_rel}` 必须拒绝"),
            );
            assert_json_export_err_code(
                &paths,
                &export_state,
                &viewer,
                &make_json_export_input(&synth.account_id, None, &valid_out, None, Some(bad_rel.to_owned())),
                "INVALID_ARGUMENT",
                &format!("非法输出游标路径 `{bad_rel}` 必须拒绝"),
            );
        }

        let conflict_cursors = [
            workspace_dir.join("accounts").join(&synth.account_id).join("db").join("cursor.json"),
            workspace_dir.join("accounts").join("cursor.json"),
            synth.source_account_dir.join("cursor.json"),
            temp.path().join("xwechat_files").join("cursor.json"),
        ];
        for bad_cursor_out in conflict_cursors {
            assert_json_export_err_code(
                &paths,
                &export_state,
                &viewer,
                &make_json_export_input(&synth.account_id, None, &valid_out, None, Some(bad_cursor_out.to_string_lossy().into_owned())),
                "EXPORT_CONFLICT",
                &format!("重叠输出游标路径 `{}` 必须拒绝", bad_cursor_out.display()),
            );
        }
        assert_eq!(viewer.active_reader_count(&synth.account_id), 0);
    }

    #[test]
    fn markdown_and_json_export_return_account_busy_when_write_guard_active() {
        let temp = must_ok(TempDir::new(), "创建写锁冲突测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_busy_md_json"]);
        let synth = &synths[0];

        let export_state = ExportState::default();
        let viewer = ViewerState::default();
        let _write_guard = must_ok(
            viewer.acquire_write_guard(&synth.account_id),
            "获取账号排他写守卫",
        );

        let md_err = must_err(
            run_markdown_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &RunMarkdownExportInput {
                    account_ids: vec![synth.account_id.clone()],
                    session_ids: None,
                    output_dir: temp.path().join("busy_md").to_string_lossy().into_owned(),
                    start_timestamp: None,
                    end_timestamp: None,
                    media: MediaExportOptions::text_only(),
                },
                None,
            ),
            "写锁活跃期间 Markdown 导出必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(md_err.code, "ACCOUNT_BUSY");
        assert!(!export_state.is_running());

        let json_err = must_err(
            run_json_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &RunJsonExportInput {
                    account_ids: vec![synth.account_id.clone()],
                    session_ids: None,
                    output_dir: temp.path().join("busy_json").to_string_lossy().into_owned(),
                    start_timestamp: None,
                    end_timestamp: None,
                    media: MediaExportOptions::text_only(),
                    cursor_path: None,
                    cursor_out_path: None,
                    since_timestamp: None,
                },
                None,
            ),
            "写锁活跃期间 JSON 导出必须返回 ACCOUNT_BUSY",
        );
        assert_eq!(json_err.code, "ACCOUNT_BUSY");
        assert!(!export_state.is_running());
    }

    #[test]
    fn prepare_export_sources_resolves_custom_sidecar_and_none_ffmpeg() {
        let temp = must_ok(TempDir::new(), "创建导出 ffmpeg 探测测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_export_ffmpeg"]);
        let synth = &synths[0];

        // 1. 无自定义且无 sidecar -> ffmpeg_path 为 None
        let empty_exe_dir = temp.path().join("empty_exe");
        must_ok(fs::create_dir_all(&empty_exe_dir), "创建空宿主目录");
        let viewer_none = ViewerState::with_ffmpeg_exe_dir(Some(empty_exe_dir));
        let prepared_none = must_ok(
            prepare_export_sources_with_paths(
                &paths,
                &viewer_none,
                std::slice::from_ref(&synth.account_id),
                MediaExportOptions::text_only(),
                false,
            ),
            "无 ffmpeg 装配导出源",
        );
        assert_eq!(prepared_none.sources.len(), 1);
        assert_eq!(prepared_none.sources[0].ffmpeg_path, None);
        close_and_drop_sources(prepared_none.sources);
        drop(prepared_none.read_guards);

        // 2. 无自定义但存在内置 sidecar -> 自动注入 sidecar 路径
        let sidecar_exe_dir = temp.path().join("sidecar_exe");
        let sidecar_bin = sidecar_exe_dir.join("ffmpeg.exe");
        must_ok(fs::create_dir_all(&sidecar_exe_dir), "创建 sidecar 宿主目录");
        must_ok(fs::write(&sidecar_bin, b"sidecar-stub"), "写入 sidecar 桩文件");
        let viewer_sidecar = ViewerState::with_ffmpeg_exe_dir(Some(sidecar_exe_dir));
        let prepared_sidecar = must_ok(
            prepare_export_sources_with_paths(
                &paths,
                &viewer_sidecar,
                std::slice::from_ref(&synth.account_id),
                MediaExportOptions::text_only(),
                false,
            ),
            "sidecar 装配导出源",
        );
        assert_eq!(
            prepared_sidecar.sources[0].ffmpeg_path.as_deref(),
            Some(sidecar_bin.as_path())
        );
        close_and_drop_sources(prepared_sidecar.sources);
        drop(prepared_sidecar.read_guards);

        // 3. 缺失自定义路径时自动回退至内置 sidecar
        let mut cfg = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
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
        let prepared_fallback = must_ok(
            prepare_export_sources_with_paths(
                &paths,
                &viewer_sidecar,
                std::slice::from_ref(&synth.account_id),
                MediaExportOptions::text_only(),
                false,
            ),
            "缺失自定义路径回退 sidecar",
        );
        assert_eq!(
            prepared_fallback.sources[0].ffmpeg_path.as_deref(),
            Some(sidecar_bin.as_path())
        );
        close_and_drop_sources(prepared_fallback.sources);
        drop(prepared_fallback.read_guards);

        // 4. 合法存在的自定义路径优先于内置 sidecar
        let custom_bin = temp.path().join("custom_tools").join("ffmpeg.exe");
        must_ok(
            fs::create_dir_all(temp.path().join("custom_tools")),
            "创建自定义工具目录",
        );
        must_ok(fs::write(&custom_bin, b"custom-stub"), "写入自定义桩文件");
        let mut cfg_custom = must_ok(config::load_global_config_with_paths(&paths), "加载配置");
        cfg_custom.ffmpeg_path = Some(custom_bin.to_string_lossy().into_owned());
        let _ = must_ok(
            config::save_global_config_with_paths(&paths, cfg_custom),
            "保存有效自定义路径",
        );
        let prepared_custom = must_ok(
            prepare_export_sources_with_paths(
                &paths,
                &viewer_sidecar,
                std::slice::from_ref(&synth.account_id),
                MediaExportOptions::text_only(),
                false,
            ),
            "自定义路径优先于 sidecar",
        );
        assert_eq!(
            prepared_custom.sources[0].ffmpeg_path.as_deref(),
            Some(custom_bin.as_path())
        );
        close_and_drop_sources(prepared_custom.sources);
        drop(prepared_custom.read_guards);
    }

    #[test]
    fn office_export_runs_under_exclusive_guard_and_produces_valid_files() {
        let temp = must_ok(TempDir::new(), "创建宿主办公导出测试目录");
        let (paths, _workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_office"]);
        let synth = &synths[0];

        let viewer = ViewerState::default();
        let state = ExportState::default();

        for format in [
            OfficeExportFormat::Csv,
            OfficeExportFormat::Xlsx,
            OfficeExportFormat::Docx,
            OfficeExportFormat::Txt,
            OfficeExportFormat::Contacts,
        ] {
            let out_dir = temp.path().join(format!("host_{}", format.as_str()));
            let rep = must_ok(
                run_office_export_with_paths(
                    &paths,
                    &state,
                    &viewer,
                    &RunOfficeExportInput {
                        format,
                        account_ids: vec![synth.account_id.clone()],
                        session_ids: None,
                        output_dir: out_dir.to_string_lossy().into_owned(),
                        start_timestamp: None,
                        end_timestamp: None,
                        media: MediaExportOptions::none(),
                    },
                    None,
                ),
                "执行宿主办公导出",
            );
            assert_eq!(rep.format, format);
            assert!(PathBuf::from(&rep.index_path).is_file());
        }

        // 写锁活跃时必须触发 ACCOUNT_BUSY 互斥保护
        let write_guard = must_ok(viewer.acquire_write_guard(&synth.account_id), "获取写锁");
        let busy_err = run_office_export_with_paths(
            &paths,
            &state,
            &viewer,
            &RunOfficeExportInput {
                format: OfficeExportFormat::Csv,
                account_ids: vec![synth.account_id.clone()],
                session_ids: None,
                output_dir: temp.path().join("host_busy").to_string_lossy().into_owned(),
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::none(),
            },
            None,
        )
        .err()
        .unwrap_or_else(|| panic!("active write guard must return ACCOUNT_BUSY"));
        assert_eq!(busy_err.code, "ACCOUNT_BUSY");
        drop(write_guard);
    }

    #[test]
    fn ai_corpus_preview_and_export_respect_guards_redaction_and_overlap() {
        let temp = must_ok(TempDir::new(), "创建宿主 AI 语料导出测试目录");
        let (paths, workspace_dir, synths) =
            setup_workspace_with_accounts(temp.path(), &["wxid_synthetic_ai"]);
        let synth = &synths[0];

        let viewer = ViewerState::default();
        let state = ExportState::default();

        let preview = must_ok(
            preview_ai_corpus_with_paths(
                &paths,
                &viewer,
                &PreviewAiCorpusInput {
                    account_ids: vec![synth.account_id.clone()],
                    session_ids: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    max_preview_windows: Some(3),
                    options: AiCorpusOptions::default(),
                },
            ),
            "执行宿主 AI 语料脱敏预览",
        );
        assert!(preview.total_windows >= 1);
        assert!(preview.estimated_tokens > 0);
        assert_ne!(preview.windows_preview.len(), 0);

        for format in [
            AiCorpusFormat::ChatMlJsonl,
            AiCorpusFormat::ShareGptJsonl,
            AiCorpusFormat::PromptBundle,
        ] {
            let out_dir = temp.path().join(format!("ai_{}", format.as_str()));
            let rep = must_ok(
                run_ai_corpus_export_with_paths(
                    &paths,
                    &state,
                    &viewer,
                    &RunAiCorpusExportInput {
                        account_ids: vec![synth.account_id.clone()],
                        session_ids: None,
                        output_dir: out_dir.to_string_lossy().into_owned(),
                        start_timestamp: None,
                        end_timestamp: None,
                        options: AiCorpusOptions {
                            format,
                            ..AiCorpusOptions::default()
                        },
                    },
                    None,
                ),
                "执行宿主 AI 语料导出",
            );
            assert_eq!(rep.format, format);
            assert!(PathBuf::from(&rep.primary_output_path).is_file());
            assert!(PathBuf::from(&rep.manifest_path).is_file());
        }

        let overlap_err = run_ai_corpus_export_with_paths(
            &paths,
            &state,
            &viewer,
            &RunAiCorpusExportInput {
                account_ids: vec![synth.account_id.clone()],
                session_ids: None,
                output_dir: workspace_dir
                    .join("accounts")
                    .join(&synth.account_id)
                    .join("ai_overlap")
                    .to_string_lossy()
                    .into_owned(),
                start_timestamp: None,
                end_timestamp: None,
                options: AiCorpusOptions::default(),
            },
            None,
        )
        .err()
        .unwrap_or_else(|| panic!("overlapping output dir must return EXPORT_CONFLICT"));
        assert_eq!(overlap_err.code, "EXPORT_CONFLICT");

        let write_guard = must_ok(viewer.acquire_write_guard(&synth.account_id), "获取写锁");
        let preview_busy = preview_ai_corpus_with_paths(
            &paths,
            &viewer,
            &PreviewAiCorpusInput {
                account_ids: vec![synth.account_id.clone()],
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                max_preview_windows: None,
                options: AiCorpusOptions::default(),
            },
        )
        .err()
        .unwrap_or_else(|| panic!("active write guard must block preview with ACCOUNT_BUSY"));
        assert_eq!(preview_busy.code, "ACCOUNT_BUSY");
        drop(write_guard);
    }
}
