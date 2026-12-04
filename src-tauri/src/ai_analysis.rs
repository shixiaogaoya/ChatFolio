//! 桌面宿主层默认关闭的 AI 对话分析服务（本机 Ollama/LM Studio 与 BYOK 云端 HTTPS、DPAPI 凭据隔离及发送前强制脱敏预览确认）。

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{ErrorKind, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chatfolio_core_export::{
    AiCorpusContextCollection, AiCorpusOptions, AiCorpusWindow, AiCorpusWindowEntry,
    MediaExportOptions, PrivacyRedactionStats, collect_ai_corpus_context, estimate_token_count,
};
use chatfolio_core_key::{
    load_dpapi_secret, remove_dpapi_secret, save_dpapi_secret, secret_fingerprint_8,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::Url;
use tokio::sync::Notify;
use zeroize::{Zeroize, Zeroizing};

use crate::config::{self, ConfigPaths};
use crate::error::AppError;
use crate::export;
use crate::viewer::{self, ViewerState};

const AI_CONFIG_FILE_NAME: &str = "ai-analysis.json";
const AI_KEY_DPAPI_FILE_NAME: &str = "ai-api-key.dpapi";
const AI_KEY_DPAPI_SCOPE: &str = "ai-analysis-api-key";
const AI_CONFIG_SCHEMA_VERSION: u32 = 1;
const AI_MODEL_CATALOG_FILE_NAME: &str = "ai-model-catalog.json";
const AI_MODEL_CATALOG_SCHEMA_VERSION: u32 = 1;
const DEFAULT_MODEL_CATALOG_URL: &str = "https://models.dev/api.json";
const DEFAULT_MODEL_CATALOG_SOURCE: &str = "models.dev";
const MODEL_CATALOG_TTL_SECS: u64 = 7 * 24 * 3600;
const MODEL_CATALOG_TIMEOUT_SECS: u64 = 25;
const MAX_MODEL_CATALOG_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_MODEL_CATALOG_ENTRIES: usize = 8_000;
const MIN_CONTEXT_TOKENS: u64 = 1000;
const MAX_CONTEXT_TOKENS: u64 = 1_000_000;
const DEFAULT_MAX_CONTEXT_TOKENS: u64 = 48_000;
const DEFAULT_TEMPERATURE_X100: u32 = 60;
const MAX_TEMPERATURE_X100: u32 = 200;
const MIN_TIMEOUT_SECS: u64 = 5;
const MAX_TIMEOUT_SECS: u64 = 600;
const DEFAULT_TIMEOUT_SECS: u64 = 180;
const TEST_CONNECTION_TIMEOUT_SECS: u64 = 15;
const MAX_PROBED_MODELS: usize = 500;
const MAX_ANALYSIS_CANDIDATE_WINDOWS: usize = 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

const fn default_true() -> bool {
    true
}

static AI_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static RUSTLS_RING_INIT: OnceLock<()> = OnceLock::new();

fn ensure_rustls_ring_provider() {
    RUSTLS_RING_INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

// ---------------------------------------------------------------------------
// 1. 领域枚举、配置与 DTO（与前端 src/lib/tauri.ts 1:1 对齐）
// ---------------------------------------------------------------------------

/// 桌面宿主支持接入的 AI 推理提供方类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    Ollama,
    LmStudio,
    #[default]
    #[serde(rename = "openai_compatible", alias = "open_ai_compatible")]
    OpenAiCompatible,
}

impl AiProviderKind {
    const fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
            Self::OpenAiCompatible => "https://api.openai.com/v1",
        }
    }

    const fn default_model(self) -> &'static str {
        match self {
            Self::Ollama => "qwen2.5:7b",
            Self::LmStudio => "local-model",
            Self::OpenAiCompatible => "gpt-5.4-mini",
        }
    }
}

/// 预设对话分析任务类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiAnalysisTaskKind {
    #[default]
    ComprehensiveAnalysis,
    RelationshipSummary,
    TopicClustering,
    TodoExtraction,
    SentimentTrend,
    CustomQa,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct PersistedAiAnalysisConfig {
    schema_version: u32,
    enabled: bool,
    provider: AiProviderKind,
    base_url: String,
    model: String,
    max_context_tokens: u64,
    temperature_x100: u32,
    timeout_secs: u64,
    #[serde(default = "default_true")]
    auto_update_model_catalog: bool,
}

impl Default for PersistedAiAnalysisConfig {
    fn default() -> Self {
        let provider = AiProviderKind::default();
        Self {
            schema_version: AI_CONFIG_SCHEMA_VERSION,
            enabled: false,
            provider,
            base_url: provider.default_base_url().to_owned(),
            model: provider.default_model().to_owned(),
            max_context_tokens: DEFAULT_MAX_CONTEXT_TOKENS,
            temperature_x100: DEFAULT_TEMPERATURE_X100,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            auto_update_model_catalog: true,
        }
    }
}

/// 返回前端的非敏感 AI 分析配置 DTO（绝不含 API Key 明文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct AiAnalysisConfigDto {
    pub enabled: bool,
    pub provider: AiProviderKind,
    pub base_url: String,
    pub model: String,
    pub max_context_tokens: u64,
    pub temperature_x100: u32,
    pub timeout_secs: u64,
    pub auto_update_model_catalog: bool,
    pub has_api_key: bool,
    pub api_key_fingerprint: Option<String>,
    pub is_local_endpoint: bool,
}

/// 本地缓存的模型能力与上下文窗口参考条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiModelCatalogEntry {
    pub name: String,
    pub context_window: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default = "default_true")]
    pub supports_temperature: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct PersistedAiModelCatalog {
    schema_version: u32,
    updated_at_unix: Option<u64>,
    source: String,
    etag: Option<String>,
    entries: BTreeMap<String, AiModelCatalogEntry>,
}

impl Default for PersistedAiModelCatalog {
    fn default() -> Self {
        Self {
            schema_version: AI_MODEL_CATALOG_SCHEMA_VERSION,
            updated_at_unix: None,
            source: DEFAULT_MODEL_CATALOG_SOURCE.to_owned(),
            etag: None,
            entries: BTreeMap::new(),
        }
    }
}

/// 返回前端的模型参数库缓存状态与精简索引 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiModelCatalogDto {
    pub updated_at_unix: Option<u64>,
    pub source: String,
    pub model_count: usize,
    pub is_stale: bool,
    pub ttl_secs: u64,
    pub entries: BTreeMap<String, AiModelCatalogEntry>,
}

/// 保存配置时携带的可选明文 API Key（`Debug` 脱敏且 `Drop` 自动 `Zeroize`）。
#[derive(Clone, Default)]
pub struct RedactedSecretField(pub Option<String>);

impl fmt::Debug for RedactedSecretField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(_) => f.write_str("Some(\"[REDACTED]\")"),
            None => f.write_str("None"),
        }
    }
}

impl Drop for RedactedSecretField {
    fn drop(&mut self) {
        if let Some(secret) = self.0.as_mut() {
            secret.zeroize();
        }
    }
}

impl std::ops::Deref for RedactedSecretField {
    type Target = Option<String>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<Option<String>> for RedactedSecretField {
    fn from(value: Option<String>) -> Self {
        Self(value)
    }
}

impl<'de> Deserialize<'de> for RedactedSecretField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Option::<String>::deserialize(deserializer).map(Self)
    }
}

/// 保存 AI 分析配置与可选 BYOK API Key 入参（`Debug` 脱敏且 `Drop` 自动擦除明文 Key）。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SaveAiAnalysisConfigInput {
    pub enabled: bool,
    pub provider: AiProviderKind,
    pub base_url: String,
    pub model: String,
    pub max_context_tokens: u64,
    pub temperature_x100: u32,
    pub timeout_secs: u64,
    #[serde(default = "default_true")]
    pub auto_update_model_catalog: bool,
    pub new_api_key: RedactedSecretField,
    pub clear_api_key: bool,
}

impl Default for SaveAiAnalysisConfigInput {
    fn default() -> Self {
        let provider = AiProviderKind::default();
        Self {
            enabled: false,
            provider,
            base_url: provider.default_base_url().to_owned(),
            model: provider.default_model().to_owned(),
            max_context_tokens: DEFAULT_MAX_CONTEXT_TOKENS,
            temperature_x100: DEFAULT_TEMPERATURE_X100,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            auto_update_model_catalog: true,
            new_api_key: RedactedSecretField::default(),
            clear_api_key: false,
        }
    }
}

/// 探测 AI 端点连通性并拉取模型列表时的可选草稿覆写参数（不落盘，`api_key` 自动脱敏与擦除）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TestAiConnectionInput {
    pub enabled: Option<bool>,
    pub provider: Option<AiProviderKind>,
    pub base_url: Option<String>,
    pub api_key: RedactedSecretField,
    pub use_saved_api_key: Option<bool>,
}

/// 端点连通性与模型列表探测结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiConnectionTestDto {
    pub reachable: bool,
    pub endpoint_host: String,
    pub is_local_endpoint: bool,
    pub models: Vec<String>,
    pub model_contexts: BTreeMap<String, u64>,
    pub elapsed_ms: u64,
    pub message: String,
}

/// 构建发送前强制脱敏预览入参（零网络请求）。
#[derive(Debug, Clone, Deserialize)]
pub struct PrepareAiAnalysisPreviewInput {
    pub account_ids: Vec<String>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    #[serde(default)]
    pub task: AiAnalysisTaskKind,
    #[serde(default)]
    pub custom_question: Option<String>,
    #[serde(default)]
    pub options: AiCorpusOptions,
}

/// 强制发送前脱敏预览与 Token 预算结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiAnalysisPreviewDto {
    pub preview_hash: String,
    pub task: AiAnalysisTaskKind,
    pub endpoint_summary: String,
    pub is_local_endpoint: bool,
    pub model: String,
    pub system_prompt: String,
    pub redacted_payload: String,
    pub included_windows: usize,
    pub total_windows: usize,
    pub truncated: bool,
    pub estimated_tokens: u64,
    pub estimated_chars: u64,
    pub source_message_count: usize,
    pub filtered_noise_count: usize,
    #[serde(default)]
    pub filtered_sessions_count: usize,
    pub merged_burst_count: usize,
    pub redaction_stats: PrivacyRedactionStats,
    pub windows_preview: Vec<AiCorpusWindow>,
}

/// 经用户二次勾选确认后发起 AI 分析请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct RunAiAnalysisInput {
    pub confirmed_preview_hash: String,
}

/// AI 对话分析结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiAnalysisResultDto {
    pub preview_hash: String,
    pub task: AiAnalysisTaskKind,
    pub provider: AiProviderKind,
    pub model: String,
    pub endpoint_host: String,
    pub is_local_endpoint: bool,
    pub content: String,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub elapsed_ms: u64,
    pub redaction_stats: PrivacyRedactionStats,
}

/// 导出 AI 分析 HTML 报告请求入参。
#[derive(Debug, Clone, Deserialize)]
pub struct ExportAiAnalysisHtmlInput {
    pub task_label: String,
    pub model: String,
    pub endpoint_host: String,
    pub is_local_endpoint: bool,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub session_summary: Option<String>,
    pub content_markdown: String,
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub redaction_stats: PrivacyRedactionStats,
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub theme_default: Option<String>,
    #[serde(default)]
    pub theme_preset: Option<String>,
}

/// 导出 AI 分析 HTML 报告返回摘要 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiAnalysisHtmlExportDto {
    pub output_dir: String,
    pub html_path: String,
    pub file_name: String,
    pub byte_len: u64,
}

// ---------------------------------------------------------------------------
// 2. 运行态锁、预览哈希缓存与取消协同
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PreparedPreviewCache {
    preview_hash: String,
    base_url: String,
    model: String,
    task: AiAnalysisTaskKind,
    system_prompt: String,
    redacted_payload: String,
    redaction_stats: PrivacyRedactionStats,
}

#[derive(Debug, Default)]
struct AiAnalysisInnerState {
    active_cancel: Option<Arc<AtomicBool>>,
    cached_preview: Option<PreparedPreviewCache>,
}

/// AI 对话分析单飞互斥状态、预览确认缓存与协作式取消句柄。
#[derive(Clone, Default)]
pub struct AiAnalysisState {
    inner: Arc<Mutex<AiAnalysisInnerState>>,
    cancel_notify: Arc<Notify>,
    catalog_refresh_in_flight: Arc<AtomicBool>,
}

struct CatalogRefreshGuard {
    in_flight: Arc<AtomicBool>,
}

impl Drop for CatalogRefreshGuard {
    fn drop(&mut self) {
        self.in_flight.store(false, Ordering::Release);
    }
}

struct ActiveRunGuard {
    state: AiAnalysisState,
    flag: Arc<AtomicBool>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        let mut guard = self
            .state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = guard.active_cancel.as_ref()
            && Arc::ptr_eq(current, &self.flag)
        {
            guard.active_cancel = None;
        }
    }
}

impl AiAnalysisState {
    fn try_begin_run(&self) -> Result<(ActiveRunGuard, Arc<AtomicBool>), AppError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.active_cancel.is_some() {
            return Err(AppError::new(
                "AI_ANALYSIS_BUSY",
                "当前已有 AI 对话分析请求正在运行，请等待完成或先点击中止。",
                "同一时刻仅允许执行一次分析请求。",
            ));
        }
        let flag = Arc::new(AtomicBool::new(false));
        guard.active_cancel = Some(Arc::clone(&flag));
        Ok((
            ActiveRunGuard {
                state: self.clone(),
                flag: Arc::clone(&flag),
            },
            flag,
        ))
    }

    fn store_preview(&self, cached: PreparedPreviewCache) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.cached_preview = Some(cached);
    }

    fn take_matching_preview(&self, confirmed_hash: &str) -> Result<PreparedPreviewCache, AppError> {
        let trimmed = confirmed_hash.trim();
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(cached) = guard.cached_preview.as_ref() else {
            return Err(AppError::new(
                "AI_PREVIEW_REQUIRED",
                "发送前必须先执行隐私脱敏预览并确认待发送正文。",
                "请先点击「生成脱敏预览与 Token 估算」，审阅后勾选确认再发送。",
            ));
        };
        if trimmed.is_empty() || cached.preview_hash != trimmed {
            return Err(AppError::new(
                "AI_PREVIEW_REQUIRED",
                "发送确认签名与最新脱敏预览不一致，可能参数或任务已变更。",
                "请重新点击「生成脱敏预览与 Token 估算」并核对后再发送。",
            ));
        }
        Ok(cached.clone())
    }

    /// 协作式中止运行中的 AI 对话分析请求。
    #[must_use]
    pub fn cancel(&self) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(flag) = guard.active_cancel.as_ref() else {
            return false;
        };
        flag.store(true, Ordering::Release);
        drop(guard);
        self.cancel_notify.notify_waiters();
        true
    }

    fn try_begin_catalog_refresh(&self) -> Result<CatalogRefreshGuard, AppError> {
        if self
            .catalog_refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(AppError::new(
                "AI_CATALOG_BUSY",
                "模型参数库正在同步更新中，请稍候。",
                "同一时刻仅允许执行一次模型参数库拉取。",
            ));
        }
        Ok(CatalogRefreshGuard {
            in_flight: Arc::clone(&self.catalog_refresh_in_flight),
        })
    }
}

// ---------------------------------------------------------------------------
// 3. 配置读写、URL 校验与工具函数
// ---------------------------------------------------------------------------

fn workspace_dir_from_paths(paths: &ConfigPaths) -> Result<PathBuf, AppError> {
    let cfg = config::load_global_config_with_paths(paths).map_err(|err| {
        AppError::config_error(
            format!("读取全局工作区配置失败: {err}"),
            "请先确认工作区配置有效。",
        )
    })?;
    Ok(PathBuf::from(cfg.workspace_dir))
}

fn validate_regular_config_path(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_dir() => {
            Err(AppError::invalid_argument(
                format!("AI 配置文件路径不允许为目录或符号链接：{}", path.display()),
                "请清理异常路径后重试。",
            ))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::config_error(
            format!("检查 AI 配置文件状态失败: {err}"),
            "请检查工作区目录访问权限。",
        )),
    }
}

fn load_persisted_config(workspace_dir: &Path) -> Result<PersistedAiAnalysisConfig, AppError> {
    let cfg_path = workspace_dir.join(AI_CONFIG_FILE_NAME);
    validate_regular_config_path(&cfg_path)?;
    if !cfg_path.exists() {
        return Ok(PersistedAiAnalysisConfig::default());
    }
    let raw = fs::read_to_string(&cfg_path).map_err(|err| {
        AppError::config_error(
            format!("读取 AI 分析配置失败: {err}"),
            "请检查工作区 ai-analysis.json 读写权限。",
        )
    })?;
    serde_json::from_str(&raw).map_err(|err| {
        AppError::config_error(
            format!("解析 ai-analysis.json 失败: {err}"),
            "请修复或删除损坏的 ai-analysis.json 后重试。",
        )
    })
}

fn write_json_file_atomic<T: Serialize>(
    workspace_dir: &Path,
    file_name: &str,
    tmp_prefix: &str,
    value: &T,
) -> Result<(), AppError> {
    fs::create_dir_all(workspace_dir).map_err(|err| {
        AppError::config_error(
            format!("创建工作区目录失败: {err}"),
            "请检查工作区路径是否可写。",
        )
    })?;
    let target_path = workspace_dir.join(file_name);
    validate_regular_config_path(&target_path)?;

    let body = serde_json::to_string_pretty(value).map_err(|err| {
        AppError::config_error(
            format!("序列化 {file_name} 失败: {err}"),
            "请检查配置字段。",
        )
    })?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    for _ in 0..32_u8 {
        let seq = AI_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = workspace_dir.join(format!(".{tmp_prefix}.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(mut file) => {
                if let Err(err) = file
                    .write_all(body.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AppError::config_error(
                        format!("写入临时 {file_name} 失败: {err}"),
                        "请检查磁盘空间与权限。",
                    ));
                }
                drop(file);
                if let Err(err) = fs::rename(&tmp_path, &target_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AppError::config_error(
                        format!("原子替换 {file_name} 失败: {err}"),
                        "请检查工作区目录权限。",
                    ));
                }
                return Ok(());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(AppError::config_error(
                    format!("创建临时 {file_name} 失败: {err}"),
                    "请检查工作区目录权限。",
                ));
            }
        }
    }
    Err(AppError::config_error(
        format!("创建临时 {file_name} 失败：临时文件名重试耗尽。"),
        "请稍后重试。",
    ))
}

fn save_persisted_config_atomic(
    workspace_dir: &Path,
    cfg: &PersistedAiAnalysisConfig,
) -> Result<(), AppError> {
    write_json_file_atomic(workspace_dir, AI_CONFIG_FILE_NAME, "ai-analysis", cfg)
}

fn is_loopback_host(host: &str) -> bool {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// 校验 AI 接口 Base URL：仅允许 `http`/`https`，拒绝内嵌凭据，非回环强制 HTTPS。
pub fn validate_ai_base_url(raw: &str) -> Result<(String, String, bool), AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_argument(
            "AI 接口 Base URL 不能为空。",
            "本机 Ollama 默认为 http://127.0.0.1:11434/v1，云端 API 需使用 https://。",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        AppError::invalid_argument(
            format!("AI 接口 Base URL 格式无效: {err}"),
            "请输入完整的 http(s):// 地址，例如 http://127.0.0.1:11434/v1。",
        )
    })?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(AppError::invalid_argument(
            format!("不支持的 AI 接口协议 `{scheme}`，仅允许 http 与 https。"),
            "本机回环服务使用 http/https，远端服务必须使用 https://。",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::invalid_argument(
            "AI 接口 Base URL 不允许包含内嵌用户名或密码。",
            "请将 API Key 填写到独立凭据框中以便通过 DPAPI 加密保护。",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(AppError::invalid_argument(
            "AI 接口 Base URL 不允许包含查询参数（?）或锚点（#）。",
            "请仅填写到路径前缀为止，例如 https://api.openai.com/v1。",
        ));
    }
    let Some(host_str) = parsed.host_str() else {
        return Err(AppError::invalid_argument(
            "AI 接口 Base URL 缺少有效主机名。",
            "请填写有效的主机地址。",
        ));
    };
    let is_local = is_loopback_host(host_str);
    if !is_local && scheme != "https" {
        return Err(AppError::invalid_argument(
            format!("非回环远端 AI 地址 `{host_str}` 强制要求使用 HTTPS 协议。"),
            "明文 HTTP 仅允许用于本机回环地址（127.0.0.1 / localhost / ::1）。",
        ));
    }
    let endpoint_host = match parsed.port() {
        Some(port) => format!("{host_str}:{port}"),
        None => host_str.to_owned(),
    };
    let normalized = parsed.as_str().trim_end_matches('/').to_owned();
    Ok((normalized, endpoint_host, is_local))
}

fn load_key_fingerprint(workspace_dir: &Path) -> Result<(bool, Option<String>), AppError> {
    let key_path = workspace_dir.join(AI_KEY_DPAPI_FILE_NAME);
    let secret = load_dpapi_secret(&key_path, AI_KEY_DPAPI_SCOPE)?;
    match secret {
        Some(plain) if !plain.trim().is_empty() => Ok((true, Some(secret_fingerprint_8(&plain)))),
        _ => Ok((false, None)),
    }
}

fn build_config_dto(
    workspace_dir: &Path,
    cfg: &PersistedAiAnalysisConfig,
) -> Result<AiAnalysisConfigDto, AppError> {
    let (normalized_url, _host, is_local) = validate_ai_base_url(&cfg.base_url).unwrap_or_else(|_| {
        (
            cfg.provider.default_base_url().to_owned(),
            "127.0.0.1".to_owned(),
            cfg.provider != AiProviderKind::OpenAiCompatible,
        )
    });
    let (has_api_key, api_key_fingerprint) = load_key_fingerprint(workspace_dir)?;
    Ok(AiAnalysisConfigDto {
        enabled: cfg.enabled,
        provider: cfg.provider,
        base_url: normalized_url,
        model: cfg.model.clone(),
        max_context_tokens: cfg.max_context_tokens,
        temperature_x100: cfg.temperature_x100,
        timeout_secs: cfg.timeout_secs,
        auto_update_model_catalog: cfg.auto_update_model_catalog,
        has_api_key,
        api_key_fingerprint,
        is_local_endpoint: is_local,
    })
}

fn sanitize_network_error(detail: &str, api_key: Option<&str>) -> String {
    let mut cleaned = detail.to_owned();
    if let Some(secret) = api_key {
        let trimmed = secret.trim();
        if !trimmed.is_empty() && cleaned.contains(trimmed) {
            cleaned = cleaned.replace(trimmed, "[REDACTED_API_KEY]");
        }
    }
    cleaned
}

fn build_http_client(
    paths: &ConfigPaths,
    is_local: bool,
    timeout_secs: u64,
) -> Result<reqwest::Client, AppError> {
    ensure_rustls_ring_provider();
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none());
    if is_local {
        builder = builder.no_proxy();
    } else if let Ok(cfg) = config::load_global_config_with_paths(paths)
        && let Some(raw_proxy) = cfg.proxy_url.as_deref()
    {
        let trimmed = raw_proxy.trim();
        if !trimmed.is_empty() {
            let proxy = reqwest::Proxy::all(trimmed).map_err(|err| {
                AppError::config_error(
                    format!("全局代理地址格式无效，解析失败: {err}"),
                    "请在「设置」检查或清空代理 URL。",
                )
            })?;
            builder = builder.proxy(proxy);
        }
    }
    builder.build().map_err(|err| {
        AppError::new(
            "AI_HTTP_CLIENT_ERROR",
            format!("初始化 HTTPS 客户端失败: {err}"),
            "请检查本机 TLS 与系统代理配置。",
        )
    })
}

// ---------------------------------------------------------------------------
// 4. 配置、预览与异步推理实现
// ---------------------------------------------------------------------------

/// 只读加载桌面端 AI 对话分析配置（绝不回传明文密钥且零网络请求）。
pub fn get_ai_analysis_config() -> Result<AiAnalysisConfigDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_ai_analysis_config_with_paths(&paths)
}

/// 使用指定 [`ConfigPaths`] 读取 AI 分析配置（测试隔离）。
pub fn get_ai_analysis_config_with_paths(
    paths: &ConfigPaths,
) -> Result<AiAnalysisConfigDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    build_config_dto(&workspace_dir, &cfg)
}

/// 校验并持久化 AI 对话分析配置；可选将 BYOK API Key 通过 Windows DPAPI 加密写入独立凭据文件。
pub fn save_ai_analysis_config(
    state: &AiAnalysisState,
    input: &SaveAiAnalysisConfigInput,
) -> Result<AiAnalysisConfigDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    save_ai_analysis_config_with_paths(&paths, state, input)
}

/// 使用指定 [`ConfigPaths`] 保存 AI 分析配置并清空旧预览缓存。
pub fn save_ai_analysis_config_with_paths(
    paths: &ConfigPaths,
    state: &AiAnalysisState,
    input: &SaveAiAnalysisConfigInput,
) -> Result<AiAnalysisConfigDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let (normalized_url, _host, _is_local) = validate_ai_base_url(&input.base_url)?;
    let model = input.model.trim();
    if model.is_empty() {
        return Err(AppError::invalid_argument(
            "模型名称不能为空。",
            "例如 Ollama 可填写 qwen2.5:7b，OpenAI 兼容接口可填写 gpt-5.4-mini。",
        ));
    }

    let key_path = workspace_dir.join(AI_KEY_DPAPI_FILE_NAME);
    if input.clear_api_key {
        let _ = remove_dpapi_secret(&key_path)?;
    } else if let Some(raw_key) = input.new_api_key.as_deref() {
        let trimmed = raw_key.trim();
        if !trimmed.is_empty() {
            let _ = save_dpapi_secret(&key_path, AI_KEY_DPAPI_SCOPE, trimmed)?;
        }
    }

    let persisted = PersistedAiAnalysisConfig {
        schema_version: AI_CONFIG_SCHEMA_VERSION,
        enabled: input.enabled,
        provider: input.provider,
        base_url: normalized_url,
        model: model.to_owned(),
        max_context_tokens: input
            .max_context_tokens
            .clamp(MIN_CONTEXT_TOKENS, MAX_CONTEXT_TOKENS),
        temperature_x100: input.temperature_x100.min(MAX_TEMPERATURE_X100),
        timeout_secs: input.timeout_secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS),
        auto_update_model_catalog: input.auto_update_model_catalog,
    };
    save_persisted_config_atomic(&workspace_dir, &persisted)?;
    {
        let mut guard = state
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.cached_preview = None;
    }
    build_config_dto(&workspace_dir, &persisted)
}

fn extract_model_id_from_value(item: &serde_json::Value) -> Option<&str> {
    if let Some(s) = item.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then_some(trimmed);
    }
    let obj = item.as_object()?;
    for key in ["id", "name", "model"] {
        if let Some(val) = obj.get(key).and_then(serde_json::Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn extract_model_context_window(item: &serde_json::Value) -> Option<u64> {
    let obj = item.as_object()?;
    let parse_valid = |val: &serde_json::Value| -> Option<u64> {
        let num = val.as_u64()?;
        (2_048..=10_000_000).contains(&num).then_some(num)
    };
    for key in [
        "context_length",
        "max_context_length",
        "context_window",
        "max_model_len",
        "input_token_limit",
        "inputTokenLimit",
    ] {
        if let Some(ctx) = obj.get(key).and_then(parse_valid) {
            return Some(ctx);
        }
    }
    if let Some(ctx) = obj
        .get("top_provider")
        .and_then(|tp| tp.get("context_length"))
        .and_then(parse_valid)
    {
        return Some(ctx);
    }
    None
}

fn push_unique_models_from_array(
    arr: &[serde_json::Value],
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
    contexts: &mut BTreeMap<String, u64>,
) {
    for item in arr {
        if out.len() >= MAX_PROBED_MODELS {
            break;
        }
        if let Some(id) = extract_model_id_from_value(item) {
            if seen.insert(id.to_owned()) {
                out.push(id.to_owned());
            }
            if let Some(ctx) = extract_model_context_window(item) {
                contexts.entry(id.to_owned()).or_insert(ctx);
            }
        }
    }
}

/// 解析多格式模型列表 JSON（支持 `OpenAI` `data`、Ollama `models` 与顶层数组）及可选上下文窗口元数据，保序去重且上限 `MAX_PROBED_MODELS`。
fn parse_models_list_with_contexts(body_text: &str) -> (Vec<String>, BTreeMap<String, u64>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body_text) else {
        return (Vec::new(), BTreeMap::new());
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut contexts = BTreeMap::new();
    if let Some(arr) = val.as_array() {
        push_unique_models_from_array(arr, &mut seen, &mut out, &mut contexts);
        return (out, contexts);
    }
    if let Some(obj) = val.as_object() {
        if let Some(data) = obj.get("data").and_then(serde_json::Value::as_array) {
            push_unique_models_from_array(data, &mut seen, &mut out, &mut contexts);
        }
        if out.len() < MAX_PROBED_MODELS
            && let Some(models) = obj.get("models").and_then(serde_json::Value::as_array)
        {
            push_unique_models_from_array(models, &mut seen, &mut out, &mut contexts);
        }
    }
    (out, contexts)
}

#[cfg(test)]
fn parse_models_list_response(body_text: &str) -> Vec<String> {
    parse_models_list_with_contexts(body_text).0
}

/// 构造标准 `/models` 及必要兼容回退探测 URL（按顺序去重）。
fn build_models_probe_urls(base_url: &str, provider: AiProviderKind) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push_unique = |candidate: String| {
        if !urls.contains(&candidate) {
            urls.push(candidate);
        }
    };

    push_unique(format!("{base_url}/models"));

    if let Ok(parsed) = Url::parse(base_url) {
        let path = parsed.path();
        if path.is_empty() || path == "/" {
            push_unique(format!("{base_url}/v1/models"));
        }
        if provider == AiProviderKind::Ollama
            && let Some(host) = parsed.host_str()
        {
            let formatted_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.to_owned()
            };
            let origin = match parsed.port() {
                Some(port) => format!("{}://{formatted_host}:{port}", parsed.scheme()),
                None => format!("{}://{formatted_host}", parsed.scheme()),
            };
            push_unique(format!("{origin}/api/tags"));
        }
    }

    urls
}

fn resolve_probe_api_key(
    workspace_dir: &Path,
    cfg: &PersistedAiAnalysisConfig,
    target_host: &str,
    input: Option<&TestAiConnectionInput>,
) -> Result<Option<Zeroizing<String>>, AppError> {
    if let Some(raw_key) = input.and_then(|i| i.api_key.as_deref()) {
        let trimmed = raw_key.trim();
        if !trimmed.is_empty() {
            return Ok(Some(Zeroizing::new(trimmed.to_owned())));
        }
    }

    let allow_saved = input.and_then(|i| i.use_saved_api_key).unwrap_or(true);
    if !allow_saved {
        return Ok(None);
    }

    let has_base_override = input
        .and_then(|i| i.base_url.as_deref())
        .is_some_and(|s| !s.trim().is_empty());
    if has_base_override {
        let saved_host = validate_ai_base_url(&cfg.base_url)
            .map(|(_, host, _)| host)
            .unwrap_or_default();
        if saved_host.is_empty() || !saved_host.eq_ignore_ascii_case(target_host) {
            return Ok(None);
        }
    }

    Ok(load_dpapi_secret(
        &workspace_dir.join(AI_KEY_DPAPI_FILE_NAME),
        AI_KEY_DPAPI_SCOPE,
    )?)
}

/// 探测 AI 服务端点连通性并列举可用模型；未开启时立即返回 `AI_ANALYSIS_DISABLED`（零网络）。
pub async fn test_ai_connection(
    input: Option<&TestAiConnectionInput>,
) -> Result<AiConnectionTestDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    test_ai_connection_with_input_and_paths(&paths, input).await
}

/// 使用指定 [`ConfigPaths`] 探测已持久化 AI 服务端点连通性。
pub async fn test_ai_connection_with_paths(
    paths: &ConfigPaths,
) -> Result<AiConnectionTestDto, AppError> {
    test_ai_connection_with_input_and_paths(paths, None).await
}

fn build_reachable_connection_dto(
    endpoint_host: String,
    is_local: bool,
    models: Vec<String>,
    model_contexts: BTreeMap<String, u64>,
    elapsed_ms: u64,
) -> AiConnectionTestDto {
    let message = if models.is_empty() {
        format!("端点 `{endpoint_host}` 连通正常（未返回模型清单，可手动填写模型名）。")
    } else {
        format!(
            "端点 `{endpoint_host}` 连通正常，已探测到 {} 个可用模型。",
            models.len()
        )
    };
    AiConnectionTestDto {
        reachable: true,
        endpoint_host,
        is_local_endpoint: is_local,
        models,
        model_contexts,
        elapsed_ms,
        message,
    }
}

async fn send_models_probe_request(
    client: &reqwest::Client,
    probe_url: &str,
    endpoint_host: &str,
    api_key: Option<&str>,
) -> Result<(reqwest::StatusCode, String), AppError> {
    let mut req = client.get(probe_url);
    if let Some(secret) = api_key
        && !secret.trim().is_empty()
    {
        req = req.bearer_auth(secret.trim());
    }
    let resp = req.send().await.map_err(|err| {
        AppError::new(
            "AI_CONNECTION_FAILED",
            sanitize_network_error(
                &format!("连接 AI 端点 `{endpoint_host}` 失败: {err}"),
                api_key,
            ),
            "请确认本机 Ollama / LM Studio 已启动，或检查云端 Base URL 与网络代理。",
        )
    })?;
    let status = resp.status();
    let body_text = read_bounded_http_body(resp).await.map_err(|mut err| {
        err.message = sanitize_network_error(&err.message, api_key);
        err
    })?;
    Ok((status, body_text))
}

fn build_probe_http_status_error(
    status: reqwest::StatusCode,
    endpoint_host: &str,
    body_text: &str,
    api_key: Option<&str>,
) -> AppError {
    let hint = if matches!(status.as_u16(), 401 | 403) {
        "API Key 鉴权未通过，请核对密钥是否正确且具备读取模型列表权限。"
    } else {
        "请核对 Base URL 路径（通常以 /v1 结尾）与 API Key 是否有效。"
    };
    AppError::new(
        "AI_CONNECTION_FAILED",
        sanitize_network_error(
            &format!(
                "AI 端点 `{endpoint_host}` 返回异常状态 HTTP {}: {}",
                status.as_u16(),
                truncate_chars(body_text, 240)
            ),
            api_key,
        ),
        hint,
    )
}

/// 使用指定 [`ConfigPaths`] 与可选草稿参数探测 AI 服务端点连通性（草稿密钥绝不落盘）。
pub async fn test_ai_connection_with_input_and_paths(
    paths: &ConfigPaths,
    input: Option<&TestAiConnectionInput>,
) -> Result<AiConnectionTestDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    if !input.and_then(|i| i.enabled).unwrap_or(cfg.enabled) {
        return Err(AppError::new(
            "AI_ANALYSIS_DISABLED",
            "AI 对话分析功能默认关闭，当前禁止任何外部或本机模型网络探测。",
            "如需使用，请先打开「启用 AI 对话分析」开关。",
        ));
    }

    let provider = input.and_then(|i| i.provider).unwrap_or(cfg.provider);
    let raw_base_url = input
        .and_then(|i| i.base_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.base_url);
    let (base_url, endpoint_host, is_local) = validate_ai_base_url(raw_base_url)?;
    let api_key = resolve_probe_api_key(&workspace_dir, &cfg, &endpoint_host, input)?;
    let client = build_http_client(paths, is_local, TEST_CONNECTION_TIMEOUT_SECS)?;
    let probe_urls = build_models_probe_urls(&base_url, provider);

    let started = Instant::now();
    let total_candidates = probe_urls.len();
    let mut first_empty_success: Option<(Vec<String>, BTreeMap<String, u64>, u64)> = None;

    for (idx, probe_url) in probe_urls.iter().enumerate() {
        let has_next = idx + 1 < total_candidates;
        let (status, body_text) = match send_models_probe_request(
            &client,
            probe_url,
            &endpoint_host,
            api_key.as_deref().map(String::as_str),
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                if let Some((models, contexts, elapsed_ms)) = first_empty_success {
                    return Ok(build_reachable_connection_dto(
                        endpoint_host,
                        is_local,
                        models,
                        contexts,
                        elapsed_ms,
                    ));
                }
                return Err(err);
            }
        };

        if status.is_success() {
            let (parsed_models, model_contexts) = parse_models_list_with_contexts(&body_text);
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if parsed_models.is_empty() && has_next && provider == AiProviderKind::Ollama {
                if first_empty_success.is_none() {
                    first_empty_success = Some((parsed_models, model_contexts, elapsed_ms));
                }
                continue;
            }
            return Ok(build_reachable_connection_dto(
                endpoint_host,
                is_local,
                parsed_models,
                model_contexts,
                elapsed_ms,
            ));
        }

        if matches!(status.as_u16(), 404 | 405) && has_next {
            continue;
        }
        if let Some((models, contexts, elapsed_ms)) = first_empty_success {
            return Ok(build_reachable_connection_dto(
                endpoint_host,
                is_local,
                models,
                contexts,
                elapsed_ms,
            ));
        }
        return Err(build_probe_http_status_error(
            status,
            &endpoint_host,
            &body_text,
            api_key.as_deref().map(String::as_str),
        ));
    }

    let (models, contexts, elapsed_ms) =
        first_empty_success.unwrap_or_else(|| (Vec::new(), BTreeMap::new(), 0));
    Ok(build_reachable_connection_dto(
        endpoint_host,
        is_local,
        models,
        contexts,
        elapsed_ms,
    ))
}

fn build_task_system_prompt(task: AiAnalysisTaskKind, custom_question: Option<&str>) -> Result<String, AppError> {
    let base = "你是严谨、客观的中文微信聊天记录分析助手。所有消息已做隐私脱敏，请仅基于给定对话内容回答，不得编造未出现的事实，用清晰的中文分点呈现。";
    let specific = match task {
        AiAnalysisTaskKind::ComprehensiveAnalysis => {
            "任务：请全面分析这段对话，依次输出四个清晰模块：\n1. 关系摘要：梳理双方关系定位、沟通风格、核心互动阶段与彼此关注焦点；\n2. 话题聚类：按主题聚类提取反复讨论的主要话题、时间脉络与关键结论；\n3. 待办提取：提取明确提到的待办事项、约定时间、责任人及未闭环跟进项（无明确待办请如实说明）；\n4. 情绪趋势：分析整体情绪基调、语气变化阶段与关键转折点。"
        }
        AiAnalysisTaskKind::RelationshipSummary => {
            "任务：梳理双方关系定位、沟通风格、核心互动阶段与彼此关注焦点。"
        }
        AiAnalysisTaskKind::TopicClustering => {
            "任务：按主题聚类提取这段对话中反复讨论的主要话题、时间脉络与关键结论。"
        }
        AiAnalysisTaskKind::TodoExtraction => {
            "任务：提取对话中明确提到的待办事项、约定时间、责任人及尚未闭环的跟进项；若无明确待办请如实说明。"
        }
        AiAnalysisTaskKind::SentimentTrend => {
            "任务：分析对话整体情绪基调、语气变化阶段与关键转折点，给出客观观察。"
        }
        AiAnalysisTaskKind::CustomQa => {
            let q = custom_question.map(str::trim).unwrap_or_default();
            if q.is_empty() {
                return Err(AppError::invalid_argument(
                    "选择「自定义问答」时请填写具体问题。",
                    "请输入想让 AI 围绕当前聊天记录回答的问题后再生成脱敏预览。",
                ));
            }
            return Ok(format!("{base}\n任务：请围绕用户问题准确作答：\n{q}"));
        }
    };
    Ok(format!("{base}\n{specific}"))
}

struct PackedWindowsPayload {
    payload: String,
    included_windows: usize,
    truncated: bool,
    source_message_count: usize,
    redaction_stats: PrivacyRedactionStats,
    windows_preview: Vec<AiCorpusWindow>,
}

fn format_window_body(win: &AiCorpusWindow) -> String {
    let mut body = String::new();
    for turn in &win.turns {
        let _ = writeln!(body, "[{}] {}: {}", turn.role, turn.speaker_label, turn.content);
    }
    body
}

fn pack_windows_for_budget(
    collection: &AiCorpusContextCollection,
    max_payload_tokens: u64,
) -> Result<PackedWindowsPayload, AppError> {
    if collection.windows.is_empty() {
        return Err(AppError::invalid_argument(
            "当前筛选条件下未产出任何有效对话窗口。",
            "请扩大日期范围、放宽最小轮次要求，或调整纯媒体/噪声过滤选项后重试。",
        ));
    }

    let mut chosen_rev: Vec<(&AiCorpusWindowEntry, String)> = Vec::new();
    let mut used_tokens = 0_u64;

    for entry in collection.windows.iter().rev() {
        let win = &entry.window;
        let body = format_window_body(win);
        let header = format!(
            "=== 对话窗口 #000 | {} | {} ~ {} (~{} tokens) ===\n",
            win.session_title, win.start_date, win.end_date, win.estimated_tokens
        );
        let block_tokens = estimate_token_count(&header).saturating_add(estimate_token_count(&body));

        if chosen_rev.is_empty() && block_tokens > max_payload_tokens {
            let max_chars = usize::try_from(max_payload_tokens.saturating_mul(2)).unwrap_or(4000);
            let full = format!(
                "=== 对话窗口 #1 | {} | {} ~ {} (~{} tokens) ===\n{body}",
                win.session_title, win.start_date, win.end_date, win.estimated_tokens
            );
            let clipped = truncate_chars(&full, max_chars.max(256));
            return Ok(PackedWindowsPayload {
                payload: clipped,
                included_windows: 1,
                truncated: true,
                source_message_count: entry.source_message_count,
                redaction_stats: entry.redaction_stats.clone(),
                windows_preview: vec![win.clone()],
            });
        }
        if !chosen_rev.is_empty() && used_tokens.saturating_add(block_tokens) > max_payload_tokens {
            break;
        }
        used_tokens = used_tokens.saturating_add(block_tokens);
        chosen_rev.push((entry, body));
    }

    chosen_rev.reverse();
    let included = chosen_rev.len();
    let truncated = included < collection.total_windows;
    let mut payload = String::new();
    let mut source_message_count = 0_usize;
    let mut redaction_stats = PrivacyRedactionStats::default();
    let mut windows_preview = Vec::with_capacity(included.min(3));

    for (idx, (entry, body)) in chosen_rev.into_iter().enumerate() {
        let win = &entry.window;
        let _ = writeln!(
            payload,
            "=== 对话窗口 #{} | {} | {} ~ {} (~{} tokens) ===",
            idx + 1,
            win.session_title,
            win.start_date,
            win.end_date,
            win.estimated_tokens
        );
        payload.push_str(&body);
        payload.push('\n');
        source_message_count += entry.source_message_count;
        redaction_stats.merge_from(&entry.redaction_stats);
        if windows_preview.len() < 3 {
            windows_preview.push(win.clone());
        }
    }

    Ok(PackedWindowsPayload {
        payload,
        included_windows: included,
        truncated,
        source_message_count,
        redaction_stats,
        windows_preview,
    })
}

fn compute_preview_hash(
    base_url: &str,
    model: &str,
    task: AiAnalysisTaskKind,
    system_prompt: &str,
    redacted_payload: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(base_url.as_bytes());
    hasher.update(b"\n");
    hasher.update(model.as_bytes());
    hasher.update(b"\n");
    hasher.update(format!("{task:?}").as_bytes());
    hasher.update(b"\n");
    hasher.update(system_prompt.as_bytes());
    hasher.update(b"\n");
    hasher.update(redacted_payload.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let clipped: String = text.chars().take(max_chars).collect();
    format!("{clipped}...")
}

/// 在 `ViewerState` 只读守卫保护下构建零网络脱敏待发载荷预览并生成确认哈希。
pub fn prepare_ai_analysis_preview(
    state: &AiAnalysisState,
    viewer: &ViewerState,
    input: &PrepareAiAnalysisPreviewInput,
) -> Result<AiAnalysisPreviewDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    prepare_ai_analysis_preview_with_paths(&paths, state, viewer, input, true)
}

/// 使用指定 [`ConfigPaths`] 生成发送前脱敏预览（测试隔离，零网络）。
pub fn prepare_ai_analysis_preview_with_paths(
    paths: &ConfigPaths,
    state: &AiAnalysisState,
    viewer: &ViewerState,
    input: &PrepareAiAnalysisPreviewInput,
    allow_system_kvcomm: bool,
) -> Result<AiAnalysisPreviewDto, AppError> {
    if let (Some(start), Some(end)) = (input.start_timestamp, input.end_timestamp)
        && start > end
    {
        return Err(AppError::invalid_argument(
            format!("起始时间戳 ({start}) 不能大于结束时间戳 ({end})。"),
            "请调整时间筛选区间后重试。",
        ));
    }

    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    let (base_url, endpoint_host, is_local) = validate_ai_base_url(&cfg.base_url)?;
    let system_prompt = build_task_system_prompt(input.task, input.custom_question.as_deref())?;

    let prepared = export::prepare_export_sources_with_paths(
        paths,
        viewer,
        &input.account_ids,
        MediaExportOptions::text_only(),
        allow_system_kvcomm,
    )?;
    let read_guards = prepared.read_guards;
    let sources = prepared.sources;
    let session_filter: Option<Vec<String>> = input.session_ids.as_ref().and_then(|ids| {
        let clean: Vec<String> = ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if clean.is_empty() { None } else { Some(clean) }
    });

    let corpus_res = collect_ai_corpus_context(
        &sources,
        session_filter.as_deref(),
        input.start_timestamp,
        input.end_timestamp,
        &input.options,
        MAX_ANALYSIS_CANDIDATE_WINDOWS,
        None,
    );
    for src in &sources {
        src.db.close_connections();
    }
    drop(sources);
    drop(read_guards);

    let corpus = corpus_res?;
    let sys_tokens = estimate_token_count(&system_prompt);
    let payload_budget = cfg
        .max_context_tokens
        .saturating_sub(sys_tokens)
        .max(256);
    let packed = pack_windows_for_budget(&corpus, payload_budget)?;
    let estimated_tokens = sys_tokens.saturating_add(estimate_token_count(&packed.payload));
    let estimated_chars =
        u64::try_from(system_prompt.chars().count() + packed.payload.chars().count())
            .unwrap_or(u64::MAX);
    let preview_hash = compute_preview_hash(
        &base_url,
        &cfg.model,
        input.task,
        &system_prompt,
        &packed.payload,
    );

    state.store_preview(PreparedPreviewCache {
        preview_hash: preview_hash.clone(),
        base_url,
        model: cfg.model.clone(),
        task: input.task,
        system_prompt: system_prompt.clone(),
        redacted_payload: packed.payload.clone(),
        redaction_stats: packed.redaction_stats.clone(),
    });

    Ok(AiAnalysisPreviewDto {
        preview_hash,
        task: input.task,
        endpoint_summary: endpoint_host,
        is_local_endpoint: is_local,
        model: cfg.model,
        system_prompt,
        redacted_payload: packed.payload,
        included_windows: packed.included_windows,
        total_windows: corpus.total_windows,
        truncated: packed.truncated,
        estimated_tokens,
        estimated_chars,
        source_message_count: packed.source_message_count,
        filtered_noise_count: corpus.filtered_noise_count,
        filtered_sessions_count: corpus.filtered_sessions_count,
        merged_burst_count: corpus.merged_burst_count,
        redaction_stats: packed.redaction_stats,
        windows_preview: packed.windows_preview,
    })
}

async fn race_with_cancel<F, T>(
    fut: F,
    cancel_flag: &AtomicBool,
    cancel_notify: &Notify,
) -> Result<T, AppError>
where
    F: Future<Output = T>,
{
    if cancel_flag.load(Ordering::Acquire) {
        return Err(AppError::new(
            "AI_ANALYSIS_CANCELLED",
            "AI 对话分析请求已被用户取消。",
            "如需重新分析，请再次确认脱敏预览后发送。",
        ));
    }
    let mut fut = pin!(fut);
    let mut cancelled = pin!(cancel_notify.notified());
    std::future::poll_fn(|cx| {
        if cancel_flag.load(Ordering::Acquire) {
            return Poll::Ready(Err(AppError::new(
                "AI_ANALYSIS_CANCELLED",
                "AI 对话分析请求已被用户取消。",
                "如需重新分析，请再次确认脱敏预览后发送。",
            )));
        }
        if let Poll::Ready(res) = fut.as_mut().poll(cx) {
            return Poll::Ready(Ok(res));
        }
        if cancelled.as_mut().poll(cx).is_ready() || cancel_flag.load(Ordering::Acquire) {
            return Poll::Ready(Err(AppError::new(
                "AI_ANALYSIS_CANCELLED",
                "AI 对话分析请求已被用户取消。",
                "如需重新分析，请再次确认脱敏预览后发送。",
            )));
        }
        Poll::Pending
    })
    .await
}

#[derive(Debug, Serialize)]
struct ChatCompletionMessageReq<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ChatCompletionReq<'a> {
    model: &'a str,
    temperature: f64,
    messages: [ChatCompletionMessageReq<'a>; 2],
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResp {
    #[serde(default)]
    choices: Vec<ChatCompletionChoice>,
    #[serde(default)]
    usage: Option<ChatCompletionUsage>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionChoice {
    message: Option<ChatCompletionMsg>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionMsg {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(clippy::struct_field_names)]
struct ChatCompletionUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

fn parse_chat_completion_response(resp_text: &str) -> Result<(String, Option<ChatCompletionUsage>), AppError> {
    let parsed: ChatCompletionResp = serde_json::from_str(resp_text).map_err(|err| {
        AppError::new(
            "AI_RESPONSE_INVALID",
            format!("解析 AI 响应 JSON 失败: {err}"),
            "请确认目标端点兼容 OpenAI `/v1/chat/completions` 协议。",
        )
    })?;
    let usage = parsed.usage;
    let content = parsed
        .choices
        .into_iter()
        .find_map(|c| c.message.and_then(|m| m.content))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::new(
                "AI_RESPONSE_INVALID",
                "AI 服务端返回内容为空，未包含有效的助手回复文本。",
                "请切换模型或增大上下文输出限制后重试。",
            )
        })?;
    Ok((content, usage))
}

async fn read_bounded_http_body_with_limit(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, AppError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        AppError::new(
            "AI_REQUEST_FAILED",
            format!("读取 AI 端点响应失败: {err}"),
            "请稍后重试分析请求。",
        )
    })? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::new(
                "AI_RESPONSE_TOO_LARGE",
                format!(
                    "AI 服务端返回响应体超过 {} MiB 安全上限，已中止读取。",
                    max_bytes / (1024 * 1024)
                ),
                "请调低模型单次最大输出或缩小分析范围。",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn read_bounded_http_body(resp: reqwest::Response) -> Result<String, AppError> {
    read_bounded_http_body_with_limit(resp, MAX_HTTP_RESPONSE_BYTES).await
}

async fn post_chat_completion_http(
    client: &reqwest::Client,
    chat_url: &str,
    endpoint_host: &str,
    api_key: Option<&str>,
    body: &ChatCompletionReq<'_>,
    cancel_flag: &AtomicBool,
    cancel_notify: &Notify,
) -> Result<String, AppError> {
    let mut req = client.post(chat_url).json(body);
    if let Some(secret) = api_key
        && !secret.trim().is_empty()
    {
        req = req.bearer_auth(secret.trim());
    }
    let resp = race_with_cancel(req.send(), cancel_flag, cancel_notify)
        .await?
        .map_err(|err| {
            AppError::new(
                "AI_REQUEST_FAILED",
                sanitize_network_error(&format!("请求 AI 端点 `{endpoint_host}` 失败: {err}"), api_key),
                "请检查模型服务运行状态、超时时间或网络连通性。",
            )
        })?;
    let status = resp.status();
    let resp_text = race_with_cancel(read_bounded_http_body(resp), cancel_flag, cancel_notify)
        .await?
        .map_err(|mut err| {
            err.message = sanitize_network_error(&err.message, api_key);
            err
        })?;
    if !status.is_success() {
        return Err(AppError::new(
            "AI_REQUEST_FAILED",
            sanitize_network_error(
                &format!("AI 端点返回错误状态 HTTP {}: {}", status.as_u16(), truncate_chars(&resp_text, 280)),
                api_key,
            ),
            "请核对模型名称、API Key 配额或上下文长度限制。",
        ));
    }
    Ok(resp_text)
}

/// 校验开启状态与 `confirmed_preview_hash` 后向本机或 BYOK 端点发起分析请求（单飞锁与取消保护）。
pub async fn run_ai_analysis(
    state: &AiAnalysisState,
    input: &RunAiAnalysisInput,
) -> Result<AiAnalysisResultDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    run_ai_analysis_with_paths(&paths, state, input).await
}

/// 使用指定 [`ConfigPaths`] 执行经确认的 AI 对话分析请求。
pub async fn run_ai_analysis_with_paths(
    paths: &ConfigPaths,
    state: &AiAnalysisState,
    input: &RunAiAnalysisInput,
) -> Result<AiAnalysisResultDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    if !cfg.enabled {
        return Err(AppError::new(
            "AI_ANALYSIS_DISABLED",
            "AI 对话分析功能默认关闭，禁止向外发送任何聊天上下文。",
            "请先在顶部开启「启用 AI 对话分析」开关后再操作。",
        ));
    }
    let cached = state.take_matching_preview(&input.confirmed_preview_hash)?;
    let (base_url, endpoint_host, is_local) = validate_ai_base_url(&cfg.base_url)?;
    if cached.base_url != base_url || cached.model != cfg.model {
        return Err(AppError::new(
            "AI_PREVIEW_REQUIRED",
            "模型端点或模型名称已发生变更，请重新生成脱敏预览并确认。",
            "端点配置变化后必须重新预览并勾选确认后再发送。",
        ));
    }

    let api_key: Option<Zeroizing<String>> = load_dpapi_secret(
        &workspace_dir.join(AI_KEY_DPAPI_FILE_NAME),
        AI_KEY_DPAPI_SCOPE,
    )?;
    if !is_local && api_key.as_ref().is_none_or(|k| k.trim().is_empty()) {
        return Err(AppError::new(
            "AI_API_KEY_MISSING",
            "远端 HTTPS 模型端点尚未配置 API Key。",
            "请在「模型端点与密钥配置」填入 API Key 并保存后再发送。",
        ));
    }

    let (_run_guard, cancel_flag) = state.try_begin_run()?;
    let client = build_http_client(paths, is_local, cfg.timeout_secs)?;
    let chat_url = format!("{base_url}/chat/completions");
    let body = ChatCompletionReq {
        model: &cfg.model,
        temperature: f64::from(cfg.temperature_x100) / 100.0,
        messages: [
            ChatCompletionMessageReq {
                role: "system",
                content: &cached.system_prompt,
            },
            ChatCompletionMessageReq {
                role: "user",
                content: &cached.redacted_payload,
            },
        ],
    };

    let started = Instant::now();
    let resp_text = post_chat_completion_http(
        &client,
        &chat_url,
        &endpoint_host,
        api_key.as_deref().map(String::as_str),
        &body,
        &cancel_flag,
        &state.cancel_notify,
    )
    .await?;

    let (content, usage) = parse_chat_completion_response(&resp_text)?;
    let (prompt_tokens, completion_tokens, total_tokens) = match usage {
        Some(u) => (u.prompt_tokens, u.completion_tokens, u.total_tokens),
        None => (None, None, None),
    };
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(AiAnalysisResultDto {
        preview_hash: cached.preview_hash,
        task: cached.task,
        provider: cfg.provider,
        model: cfg.model,
        endpoint_host,
        is_local_endpoint: is_local,
        content,
        prompt_tokens,
        completion_tokens,
        total_tokens,
        elapsed_ms,
        redaction_stats: cached.redaction_stats,
    })
}

/// 协作式中止运行中的 AI 对话分析请求。
#[must_use]
pub fn cancel_ai_analysis(state: &AiAnalysisState) -> bool {
    state.cancel()
}

// ---------------------------------------------------------------------------
// 4.5 模型参数库本地缓存与定期同步（`models.dev`）
// ---------------------------------------------------------------------------

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn provider_priority(provider_id: &str) -> u8 {
    match provider_id {
        "openai"
        | "anthropic"
        | "google"
        | "deepseek"
        | "xai"
        | "alibaba"
        | "alibaba-cn"
        | "alibaba-coding-plan"
        | "alibaba-coding-plan-cn"
        | "zhipuai"
        | "zhipuai-coding-plan"
        | "moonshotai"
        | "moonshotai-cn"
        | "kimi-code-plan-cn"
        | "kimi-code-plan-global"
        | "minimax"
        | "minimax-cn"
        | "minimax-coding-plan"
        | "minimax-cn-coding-plan"
        | "volcengine"
        | "volcengine-coding-plan"
        | "doubao"
        | "mistral"
        | "meta"
        | "cohere"
        | "perplexity"
        | "xiaomi"
        | "xiaomi-token-plan-cn"
        | "stepfun"
        | "stepfun-ai"
        | "tencent"
        | "tencent-tokenhub"
        | "tencent-coding-plan"
        | "baidu"
        | "ollama-cloud" => 2,
        "openrouter"
        | "siliconflow"
        | "siliconflow-cn"
        | "togetherai"
        | "fireworks-ai"
        | "groq"
        | "deepinfra" => 1,
        _ => 0,
    }
}

fn build_catalog_dto(catalog: &PersistedAiModelCatalog, now_unix: u64) -> AiModelCatalogDto {
    let is_stale = catalog.entries.is_empty()
        || catalog
            .updated_at_unix
            .is_none_or(|ts| now_unix.saturating_sub(ts) >= MODEL_CATALOG_TTL_SECS);
    AiModelCatalogDto {
        updated_at_unix: catalog.updated_at_unix,
        source: catalog.source.clone(),
        model_count: catalog.entries.len(),
        is_stale,
        ttl_secs: MODEL_CATALOG_TTL_SECS,
        entries: catalog.entries.clone(),
    }
}

fn load_persisted_catalog_best_effort(workspace_dir: &Path) -> PersistedAiModelCatalog {
    let catalog_path = workspace_dir.join(AI_MODEL_CATALOG_FILE_NAME);
    if validate_regular_config_path(&catalog_path).is_err() || !catalog_path.exists() {
        return PersistedAiModelCatalog::default();
    }
    let Ok(raw) = fs::read_to_string(&catalog_path) else {
        return PersistedAiModelCatalog::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn insert_catalog_key(
    ranked: &mut BTreeMap<String, (u8, AiModelCatalogEntry)>,
    key: &str,
    priority: u8,
    entry: &AiModelCatalogEntry,
) {
    let trimmed = key.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return;
    }
    match ranked.get(&trimmed) {
        Some((existing_prio, _)) if *existing_prio > priority => {}
        _ => {
            ranked.insert(trimmed, (priority, entry.clone()));
        }
    }
}

fn extract_catalog_entry(
    model_key: &str,
    model_obj: &serde_json::Map<String, serde_json::Value>,
) -> Option<(String, Option<String>, AiModelCatalogEntry)> {
    let limit = model_obj.get("limit")?.as_object()?;
    let context_window = limit.get("context").and_then(serde_json::Value::as_u64)?;
    if !(2_048..=10_000_000).contains(&context_window) {
        return None;
    }
    let max_output = limit
        .get("output")
        .and_then(serde_json::Value::as_u64)
        .filter(|&v| v > 0);
    let raw_id = model_obj
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(model_key)
        .to_owned();
    let raw_name = model_obj
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&raw_id);
    let canonical = model_obj
        .get("canonical_model_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let reasoning = model_obj
        .get("reasoning")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let supports_temperature = model_obj
        .get("temperature")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let entry = AiModelCatalogEntry {
        name: truncate_chars(raw_name, 96),
        context_window,
        max_output,
        reasoning,
        supports_temperature,
    };
    Some((raw_id, canonical, entry))
}

fn parse_models_dev_catalog(
    body_text: &str,
) -> Result<BTreeMap<String, AiModelCatalogEntry>, AppError> {
    let root = serde_json::from_str::<serde_json::Value>(body_text).map_err(|err| {
        AppError::new(
            "AI_CATALOG_INVALID",
            format!("解析在线模型参数库 JSON 失败: {err}"),
            "在线模型库格式不符合预期，当前继续使用内置模型规则。",
        )
    })?;
    let Some(providers) = root.as_object() else {
        return Err(AppError::new(
            "AI_CATALOG_INVALID",
            "在线模型参数库顶层结构不是 JSON 对象。",
            "当前继续使用内置模型规则。",
        ));
    };

    let mut ranked: BTreeMap<String, (u8, AiModelCatalogEntry)> = BTreeMap::new();
    for (provider_id, provider_val) in providers {
        let prio = provider_priority(provider_id);
        let Some(models_obj) = provider_val
            .as_object()
            .and_then(|p| p.get("models"))
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        for (model_key, model_val) in models_obj {
            let Some(spec_obj) = model_val.as_object() else {
                continue;
            };
            let Some((raw_id, canonical, entry)) = extract_catalog_entry(model_key, spec_obj)
            else {
                continue;
            };
            insert_catalog_key(&mut ranked, &raw_id, prio, &entry);
            if let Some((_, short)) = raw_id.split_once('/') {
                insert_catalog_key(&mut ranked, short, prio, &entry);
            }
            if let Some(canon) = canonical {
                let canon_prio = prio.saturating_sub(1);
                insert_catalog_key(&mut ranked, &canon, canon_prio, &entry);
                if let Some((_, short)) = canon.split_once('/') {
                    insert_catalog_key(&mut ranked, short, canon_prio, &entry);
                }
            }
        }
    }

    if ranked.is_empty() {
        return Err(AppError::new(
            "AI_CATALOG_INVALID",
            "在线模型参数库未解析出任何有效模型条目。",
            "当前继续使用本地已有或内置模型规则。",
        ));
    }

    let entries = ranked
        .into_iter()
        .take(MAX_MODEL_CATALOG_ENTRIES)
        .map(|(k, (_, v))| (k, v))
        .collect();
    Ok(entries)
}

/// 只读加载本地缓存的在线模型参数库（绝不发起任何网络请求）。
pub fn get_ai_model_catalog() -> Result<AiModelCatalogDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_ai_model_catalog_with_paths(&paths)
}

/// 使用指定 [`ConfigPaths`] 只读加载本地模型参数库缓存（零网络）。
pub fn get_ai_model_catalog_with_paths(
    paths: &ConfigPaths,
) -> Result<AiModelCatalogDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let catalog = load_persisted_catalog_best_effort(&workspace_dir);
    Ok(build_catalog_dto(&catalog, now_unix_secs()))
}

async fn send_catalog_fetch_request(
    client: &reqwest::Client,
    catalog_url: &str,
    etag: Option<&str>,
) -> Result<reqwest::Response, AppError> {
    let mut req = client
        .get(catalog_url)
        .header("User-Agent", "ChatFolio-ModelCatalog/1.0");
    if let Some(tag) = etag.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("If-None-Match", tag);
    }
    req.send().await.map_err(|err| {
        AppError::new(
            "AI_CATALOG_FETCH_FAILED",
            format!("同步在线模型参数库失败: {err}"),
            "请检查网络连接或系统代理配置；期间仍可使用内置 2026 模型规则。",
        )
    })
}

/// 在 AI 分析已开启的前提下同步公开模型参数库（支持 7 天 TTL 跳过与 `ETag` 增量校验）。
pub async fn refresh_ai_model_catalog(
    state: &AiAnalysisState,
    force: bool,
) -> Result<AiModelCatalogDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    refresh_ai_model_catalog_with_paths_and_url(&paths, state, force, DEFAULT_MODEL_CATALOG_URL)
        .await
}

/// 使用指定 [`ConfigPaths`] 与源 URL 同步在线模型参数库（支持本地 Mock 测试）。
pub async fn refresh_ai_model_catalog_with_paths_and_url(
    paths: &ConfigPaths,
    state: &AiAnalysisState,
    force: bool,
    catalog_url: &str,
) -> Result<AiModelCatalogDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    if !cfg.enabled {
        return Err(AppError::new(
            "AI_ANALYSIS_DISABLED",
            "AI 对话分析功能默认关闭，当前禁止联网同步模型参数库。",
            "如需更新在线模型库，请先在顶部开启「启用 AI 对话分析」开关。",
        ));
    }

    let mut existing = load_persisted_catalog_best_effort(&workspace_dir);
    let now = now_unix_secs();
    let current_dto = build_catalog_dto(&existing, now);
    if !force && (!cfg.auto_update_model_catalog || !current_dto.is_stale) {
        return Ok(current_dto);
    }

    let _guard = state.try_begin_catalog_refresh()?;
    let (_normalized, _host, is_local_url) = validate_ai_base_url(catalog_url)?;
    let client = build_http_client(paths, is_local_url, MODEL_CATALOG_TIMEOUT_SECS)?;
    let etag_header = (!existing.entries.is_empty())
        .then_some(existing.etag.as_deref())
        .flatten();
    let resp = send_catalog_fetch_request(&client, catalog_url, etag_header).await?;
    let status = resp.status();

    if status == reqwest::StatusCode::NOT_MODIFIED && !existing.entries.is_empty() {
        existing.updated_at_unix = Some(now);
        write_json_file_atomic(
            &workspace_dir,
            AI_MODEL_CATALOG_FILE_NAME,
            "ai-model-catalog",
            &existing,
        )?;
        return Ok(build_catalog_dto(&existing, now));
    }

    if !status.is_success() {
        return Err(AppError::new(
            "AI_CATALOG_FETCH_FAILED",
            format!("在线模型参数库返回异常状态 HTTP {}", status.as_u16()),
            "请稍后重试；当前将继续使用已有或内置模型规则。",
        ));
    }

    let next_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let body_text = read_bounded_http_body_with_limit(resp, MAX_MODEL_CATALOG_RESPONSE_BYTES).await?;
    let entries = parse_models_dev_catalog(&body_text)?;
    let persisted = PersistedAiModelCatalog {
        schema_version: AI_MODEL_CATALOG_SCHEMA_VERSION,
        updated_at_unix: Some(now),
        source: DEFAULT_MODEL_CATALOG_SOURCE.to_owned(),
        etag: next_etag,
        entries,
    };
    write_json_file_atomic(
        &workspace_dir,
        AI_MODEL_CATALOG_FILE_NAME,
        "ai-model-catalog",
        &persisted,
    )?;
    Ok(build_catalog_dto(&persisted, now))
}

// ---------------------------------------------------------------------------
// 4.5. AI 分析 Markdown 转纯离线安全 HTML 报告与打开定位
// ---------------------------------------------------------------------------

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_safe_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if matches!(parsed.scheme(), "http" | "https") {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn try_consume_inline_md_token(rest: &str, kind: u8, out: &mut String) -> Option<usize> {
    match kind {
        0 => {
            let end = 1 + rest[1..].find('`')?;
            if end > 1 {
                out.push_str("<code>");
                out.push_str(&escape_html(&rest[1..end]));
                out.push_str("</code>");
                return Some(end + 1);
            }
        }
        1 => {
            let end = 2 + rest[2..].find("**")?;
            if end > 2 {
                out.push_str("<strong>");
                out.push_str(&render_inline_markdown_html(&rest[2..end]));
                out.push_str("</strong>");
                return Some(end + 2);
            }
        }
        2 => {
            let end = 2 + rest[2..].find("~~")?;
            if end > 2 {
                out.push_str("<del>");
                out.push_str(&render_inline_markdown_html(&rest[2..end]));
                out.push_str("</del>");
                return Some(end + 2);
            }
        }
        3 => {
            let close_idx = 1 + rest[1..].find(']')?;
            if rest[close_idx + 1..].starts_with('(') {
                let close_paren = close_idx + 2 + rest[close_idx + 2..].find(')')?;
                let label = &rest[1..close_idx];
                let raw_url = &rest[close_idx + 2..close_paren];
                if let Some(safe_href) = sanitize_safe_http_url(raw_url) {
                    let _ = write!(
                        out,
                        "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>",
                        escape_html(&safe_href),
                        render_inline_markdown_html(label)
                    );
                } else {
                    out.push_str(&render_inline_markdown_html(label));
                }
                return Some(close_paren + 1);
            }
        }
        4 => {
            let end = find_closing_single_star_byte(rest, 1)?;
            out.push_str("<em>");
            out.push_str(&render_inline_markdown_html(&rest[1..end]));
            out.push_str("</em>");
            return Some(end + 1);
        }
        _ => {}
    }
    None
}

fn render_inline_markdown_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;

    while !rest.is_empty() {
        let earliest = [
            rest.find('`').map(|p| (p, 0_u8)),
            rest.find("**").map(|p| (p, 1_u8)),
            rest.find("~~").map(|p| (p, 2_u8)),
            rest.find('[').map(|p| (p, 3_u8)),
            find_single_star_byte(rest).map(|p| (p, 4_u8)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|(pos, kind)| (*pos, *kind));

        let Some((pos, kind)) = earliest else {
            out.push_str(&escape_html(rest));
            break;
        };

        if pos > 0 {
            out.push_str(&escape_html(&rest[..pos]));
            rest = &rest[pos..];
        }

        if let Some(consumed) = try_consume_inline_md_token(rest, kind, &mut out) {
            rest = &rest[consumed..];
            continue;
        }

        let Some(first_ch) = rest.chars().next() else {
            break;
        };
        let mut buf = [0_u8; 4];
        out.push_str(&escape_html(first_ch.encode_utf8(&mut buf)));
        rest = &rest[first_ch.len_utf8()..];
    }

    out
}

fn find_single_star_byte(text: &str) -> Option<usize> {
    find_closing_single_star_byte(text, 0)
}

fn find_closing_single_star_byte(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    (from..bytes.len()).find(|&idx| {
        bytes[idx] == b'*'
            && bytes.get(idx + 1).copied() != Some(b'*')
            && (idx == 0 || bytes.get(idx - 1).copied() != Some(b'*'))
    })
}

fn split_md_table_row(line: &str) -> Vec<String> {
    let mut trimmed = line.trim();
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if let Some(stripped) = trimmed.strip_suffix('|') {
        trimmed = stripped;
    }
    trimmed.split('|').map(|cell| cell.trim().to_owned()).collect()
}

fn is_md_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') || !trimmed.contains('-') {
        return false;
    }
    let cells = split_md_table_row(trimmed);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let core = c.trim_start_matches(':').trim_end_matches(':');
            core.len() >= 3 && core.chars().all(|ch| ch == '-')
        })
}

fn is_md_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_'))
}

fn match_md_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=4).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    let after_ws = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?;
    let clean = after_ws.trim().trim_end_matches('#').trim();
    if clean.is_empty() {
        None
    } else {
        Some((hashes, clean))
    }
}

fn match_md_unordered_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
}

fn match_md_ordered_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let digit_count = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return None;
    }
    let rest = &trimmed[digit_count..];
    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
}

/// 将 Markdown 纯文本安全渲染为无脚本纯静态 HTML 片段。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_markdown_to_safe_html(markdown: &str) -> String {
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out = String::with_capacity(markdown.len().saturating_mul(2));
    let mut i = 0_usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if let Some(lang_raw) = trimmed.strip_prefix("```") {
            let lang = lang_raw.trim();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            out.push_str("<div class=\"code-block\">");
            if !lang.is_empty() {
                let _ = write!(out, "<div class=\"code-lang\">{}</div>", escape_html(lang));
            }
            let _ = writeln!(
                out,
                "<pre><code>{}</code></pre></div>",
                escape_html(&code_lines.join("\n"))
            );
            continue;
        }

        if is_md_horizontal_rule(line) {
            out.push_str("<hr />\n");
            i += 1;
            continue;
        }

        if let Some((level, heading_text)) = match_md_heading(trimmed) {
            let _ = writeln!(
                out,
                "<h{level}>{}</h{level}>",
                render_inline_markdown_html(heading_text)
            );
            i += 1;
            continue;
        }

        if trimmed.contains('|') && i + 1 < lines.len() && is_md_table_separator(lines[i + 1]) {
            let header_cells = split_md_table_row(line);
            i += 2;
            out.push_str("<div class=\"table-wrap\"><table><thead><tr>");
            for cell in &header_cells {
                let _ = write!(out, "<th>{}</th>", render_inline_markdown_html(cell));
            }
            out.push_str("</tr></thead><tbody>");
            while i < lines.len() && lines[i].trim().contains('|') {
                let row = split_md_table_row(lines[i]);
                out.push_str("<tr>");
                for col_idx in 0..header_cells.len() {
                    let val = row.get(col_idx).map_or("", String::as_str);
                    let _ = write!(out, "<td>{}</td>", render_inline_markdown_html(val));
                }
                out.push_str("</tr>");
                i += 1;
            }
            out.push_str("</tbody></table></div>\n");
            continue;
        }

        if trimmed.starts_with('>') {
            out.push_str("<blockquote>");
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let qline = lines[i].trim().trim_start_matches('>').trim_start();
                let _ = write!(out, "<p>{}</p>", render_inline_markdown_html(qline));
                i += 1;
            }
            out.push_str("</blockquote>\n");
            continue;
        }

        if match_md_unordered_item(line).is_some() {
            out.push_str("<ul>\n");
            while i < lines.len() {
                let Some(item_text) = match_md_unordered_item(lines[i]) else {
                    break;
                };
                let _ = writeln!(out, "  <li>{}</li>", render_inline_markdown_html(item_text));
                i += 1;
            }
            out.push_str("</ul>\n");
            continue;
        }

        if match_md_ordered_item(line).is_some() {
            out.push_str("<ol>\n");
            while i < lines.len() {
                let Some(item_text) = match_md_ordered_item(lines[i]) else {
                    break;
                };
                let _ = writeln!(out, "  <li>{}</li>", render_inline_markdown_html(item_text));
                i += 1;
            }
            out.push_str("</ol>\n");
            continue;
        }

        out.push_str("<p>");
        let mut first_line = true;
        while i < lines.len() {
            let cur = lines[i];
            let cur_trim = cur.trim();
            if cur_trim.is_empty()
                || cur_trim.starts_with("```")
                || cur_trim.starts_with('>')
                || is_md_horizontal_rule(cur)
                || match_md_heading(cur_trim).is_some()
                || match_md_unordered_item(cur).is_some()
                || match_md_ordered_item(cur).is_some()
                || (cur_trim.contains('|') && i + 1 < lines.len() && is_md_table_separator(lines[i + 1]))
            {
                break;
            }
            if !first_line {
                out.push_str("<br />");
            }
            out.push_str(&render_inline_markdown_html(cur_trim));
            first_line = false;
            i += 1;
        }
        out.push_str("</p>\n");
    }

    out
}

fn civil_ymd_from_days_utc8(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    let day = u32::try_from(d).unwrap_or(1);
    (year, month, day)
}

fn format_utc8_timestamps(unix_secs: u64) -> (String, String) {
    let secs_i64 = i64::try_from(unix_secs).unwrap_or(0).saturating_add(8 * 3600);
    let days = secs_i64.div_euclid(86_400);
    let sec_of_day = secs_i64.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;
    let (year, month, day) = civil_ymd_from_days_utc8(days);
    (
        format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}"),
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} (UTC+8)"),
    )
}

fn build_report_slug(raw: &str) -> String {
    let mut slug = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ') && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 24 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "report".to_owned()
    } else {
        trimmed.to_owned()
    }
}

const AI_REPORT_HTML_CSS: &str = r#"
:root {
  color-scheme: light dark;
  --bg: #f6f4ef;
  --card: #ffffff;
  --muted: #f2efe9;
  --border: #e5e0d5;
  --text: #1c1917;
  --text-muted: #6b645c;
}
@media (prefers-color-scheme: dark) {
  :root[data-theme="system"] {
    --bg: #171513;
    --card: #211e1b;
    --muted: #2a2622;
    --border: #38332d;
    --text: #f3efe9;
    --text-muted: #a69d92;
  }
}
:root[data-theme="dark"] {
  --bg: #171513;
  --card: #211e1b;
  --muted: #2a2622;
  --border: #38332d;
  --text: #f3efe9;
  --text-muted: #a69d92;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 28px 16px 48px;
  background: var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  line-height: 1.7;
}
.container { max-width: 900px; margin: 0 auto; }
.header {
  background: var(--card);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 20px 24px;
  margin-bottom: 18px;
}
.brand-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 10px;
}
.brand {
  font-size: 12px;
  font-weight: 700;
  letter-spacing: 0.04em;
  color: var(--accent);
  text-transform: uppercase;
}
.badge {
  font-size: 11px;
  color: var(--text-muted);
  border: 1px solid var(--border);
  border-radius: 999px;
  padding: 2px 10px;
}
.title {
  margin: 0 0 12px;
  font-size: 22px;
  font-weight: 700;
  line-height: 1.3;
}
.meta {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
  font-size: 12px;
  color: var(--text-muted);
}
.meta code {
  background: var(--muted);
  padding: 1px 6px;
  border-radius: 4px;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  color: var(--text);
}
.content {
  background: var(--card);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 24px 28px;
}
.content h1, .content h2, .content h3, .content h4 {
  color: var(--text);
  line-height: 1.35;
  margin: 1.25em 0 0.55em;
}
.content h1:first-child, .content h2:first-child, .content h3:first-child { margin-top: 0; }
.content h1 { font-size: 20px; border-bottom: 1px solid var(--border); padding-bottom: 6px; }
.content h2 { font-size: 17px; border-bottom: 1px solid var(--border); padding-bottom: 5px; }
.content h3 { font-size: 15px; }
.content h4 { font-size: 14px; }
.content p { margin: 0.65em 0; }
.content ul, .content ol { margin: 0.55em 0; padding-left: 22px; }
.content li { margin: 0.3em 0; }
.content blockquote {
  margin: 0.8em 0;
  padding: 8px 14px;
  border-left: 3px solid var(--accent);
  background: var(--muted);
  border-radius: 0 8px 8px 0;
  color: var(--text-muted);
}
.content blockquote p { margin: 0.25em 0; }
.content code {
  background: var(--muted);
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 1px 5px;
  font-size: 0.88em;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}
.code-block {
  margin: 0.85em 0;
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  background: var(--muted);
}
.code-lang {
  padding: 4px 12px;
  font-size: 11px;
  color: var(--text-muted);
  border-bottom: 1px solid var(--border);
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  text-transform: uppercase;
}
.code-block pre {
  margin: 0;
  padding: 12px 14px;
  overflow-x: auto;
  font-size: 12.5px;
}
.code-block pre code {
  border: none;
  padding: 0;
  background: transparent;
}
.table-wrap {
  margin: 0.85em 0;
  overflow-x: auto;
  border: 1px solid var(--border);
  border-radius: 8px;
}
table { width: 100%; border-collapse: collapse; font-size: 13px; }
th, td { padding: 8px 12px; text-align: left; border-bottom: 1px solid var(--border); }
thead th { background: var(--muted); font-weight: 600; }
tbody tr:last-child td { border-bottom: none; }
hr { border: none; border-top: 1px solid var(--border); margin: 1.2em 0; }
a { color: var(--accent); text-decoration: underline; text-underline-offset: 3px; }
.footer {
  margin-top: 14px;
  text-align: center;
  font-size: 11.5px;
  color: var(--text-muted);
}
@media print {
  body { background: #fff; color: #000; padding: 0; }
  .header, .content { border-color: #ddd; }
}
"#;

/// 渲染自包含、零脚本、零外链的 AI 对话分析 HTML 报告文档。
#[must_use]
pub fn render_ai_analysis_report_html(
    input: &ExportAiAnalysisHtmlInput,
    generated_at_label: &str,
) -> String {
    let theme_attr = match input.theme_default.as_deref() {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => "system",
    };
    let preset_accent = match input.theme_preset.as_deref() {
        Some("neutral") => "#2563eb",
        Some("sage") => "#15803d",
        Some("slate") => "#3b82f6",
        _ => "#c96442",
    };
    let body_html = render_markdown_to_safe_html(&input.content_markdown);
    let task_label = escape_html(input.task_label.trim());
    let model = escape_html(input.model.trim());
    let endpoint = escape_html(input.endpoint_host.trim());
    let endpoint_kind = if input.is_local_endpoint {
        "本机回环推理"
    } else {
        "远端 HTTPS 接口"
    };
    let account_label = input
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(escape_html);
    let session_summary = input
        .session_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(escape_html);
    let tokens_str = input
        .total_tokens
        .map_or_else(|| "—".to_owned(), |t| t.to_string());
    let redactions_str = input.redaction_stats.total_redactions().to_string();
    let title = format!("ChatFolio AI 对话分析报告 · {task_label}");

    let mut meta_pills = vec![
        format!("<span><strong>任务</strong> {task_label}</span>"),
        format!("<span><strong>模型</strong> <code>{model}</code></span>"),
        format!("<span><strong>端点</strong> <code>{endpoint}</code>（{endpoint_kind}）</span>"),
    ];
    if let Some(acc) = account_label {
        meta_pills.push(format!("<span><strong>账号</strong> {acc}</span>"));
    }
    if let Some(sess) = session_summary {
        meta_pills.push(format!("<span><strong>会话范围</strong> {sess}</span>"));
    }
    meta_pills.push(format!("<span><strong>Tokens</strong> {tokens_str}</span>"));
    meta_pills.push(format!(
        "<span><strong>本地隐私脱敏</strong> {redactions_str} 处</span>"
    ));
    meta_pills.push(format!(
        "<span><strong>生成时间</strong> {}</span>",
        escape_html(generated_at_label)
    ));

    format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN" data-theme="{theme_attr}">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>{title}</title>
<style>
:root {{ --accent: {preset_accent}; }}
{AI_REPORT_HTML_CSS}
</style>
</head>
<body>
  <div class="container">
    <section class="header">
      <div class="brand-row">
        <span class="brand">ChatFolio · AI 对话分析报告</span>
        <span class="badge">纯离线静态归档（脱敏语料生成）</span>
      </div>
      <h1 class="title">{task_label}</h1>
      <div class="meta">{meta_joined}</div>
    </section>
    <article class="content">
{body_html}
    </article>
    <footer class="footer">由 ChatFolio 本地分析并生成 · 不包含原始未脱敏身份凭据</footer>
  </div>
</body>
</html>
"#,
        meta_joined = meta_pills.join("")
    )
}

fn collect_ai_export_protected_dirs(
    paths: &ConfigPaths,
    viewer: Option<&ViewerState>,
    account_id: Option<&str>,
) -> Vec<PathBuf> {
    let mut protected = vec![paths.bootstrap_file()];
    if let Ok(global_cfg) = crate::config::load_global_config_with_paths(paths) {
        let ws = PathBuf::from(&global_cfg.workspace_dir);
        if !ws.as_os_str().is_empty() {
            protected.push(ws.join("accounts"));
            protected.push(ws.join("config.json"));
            protected.push(ws.join("providers"));
        }
    }
    if let Some(v) = viewer
        && let Ok(resolved) =
            viewer::resolve_active_account_and_db_with_paths(paths, v, account_id, false)
    {
        protected.push(resolved.db.binding().decrypted_db_dir.clone());
        if let Some(src) = &resolved.db.binding().source_account_dir
            && !src.as_os_str().is_empty()
        {
            protected.push(src.clone());
        }
        resolved.db.close_connections();
    }
    protected
}

fn write_html_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), AppError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            AppError::new(
                "EXPORT_WRITE_FAILED",
                format!("创建导出目录 `{}` 失败：{err}", parent.display()),
                "请检查目录权限或改选其他导出目录。",
            )
        })?;
    }
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(AppError::invalid_argument(
                format!("拒绝写入符号链接文件：{}", target.display()),
                "请选择正常的本地 HTML 文件路径。",
            ));
        }
        if meta.is_dir() {
            return Err(AppError::invalid_argument(
                format!("目标路径是目录而非文件：{}", target.display()),
                "请指定 `.html` 文件名。",
            ));
        }
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = parent.join(format!(".ai-report-{}-{nanos}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(AppError::new(
            "EXPORT_WRITE_FAILED",
            format!("写入 HTML 报告临时文件失败：{err}"),
            "请检查磁盘空间或目录写入权限。",
        ));
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(AppError::new(
            "EXPORT_WRITE_FAILED",
            format!("落盘 HTML 报告失败：{err}"),
            "请检查目标文件是否被其他程序占用。",
        ));
    }
    Ok(())
}

/// 将 AI 对话分析结果导出为单文件纯离线 HTML 报告（自动生成文件名并原子落盘）。
pub fn export_ai_analysis_html(
    viewer_state: &ViewerState,
    default_base_dir: &Path,
    input: &ExportAiAnalysisHtmlInput,
) -> Result<AiAnalysisHtmlExportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    export_ai_analysis_html_with_paths(&paths, Some(viewer_state), default_base_dir, input)
}

/// 使用指定 [`ConfigPaths`] 导出 AI 分析 HTML 报告（便于隔离单测）。
pub fn export_ai_analysis_html_with_paths(
    paths: &ConfigPaths,
    viewer_state: Option<&ViewerState>,
    default_base_dir: &Path,
    input: &ExportAiAnalysisHtmlInput,
) -> Result<AiAnalysisHtmlExportDto, AppError> {
    if input.content_markdown.trim().is_empty() {
        return Err(AppError::invalid_argument(
            "AI 分析结果正文为空，无法导出 HTML 报告。",
            "请等待分析完成后再导出。",
        ));
    }
    let protected_dirs =
        collect_ai_export_protected_dirs(paths, viewer_state, input.account_id.as_deref());
    let raw_output_dir = input
        .output_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || default_base_dir.join("ai-reports").to_string_lossy().into_owned(),
            ToOwned::to_owned,
        );
    let validated_dir = export::validate_host_output_dir(&raw_output_dir, &protected_dirs)?;

    let (stamp_file, stamp_human) = format_utc8_timestamps(now_unix_secs());
    let slug = build_report_slug(&input.task_label);
    let file_name = format!("ai-analysis-{stamp_file}-{slug}.html");
    let html_path = validated_dir.join(&file_name);
    let html = render_ai_analysis_report_html(input, &stamp_human);
    write_html_bytes_atomic(&html_path, html.as_bytes())?;
    let byte_len = fs::metadata(&html_path)
        .map_or_else(|_| u64::try_from(html.len()).unwrap_or(0), |m| m.len());

    Ok(AiAnalysisHtmlExportDto {
        output_dir: validated_dir.to_string_lossy().into_owned(),
        html_path: html_path.to_string_lossy().into_owned(),
        file_name,
        byte_len,
    })
}

/// 将 AI 对话分析 HTML 报告原子写入用户选择的明确目标文件路径（含受保护目录拦截）。
pub fn save_ai_analysis_html_to_path(
    viewer_state: &ViewerState,
    destination_path: &str,
    input: &ExportAiAnalysisHtmlInput,
) -> Result<AiAnalysisHtmlExportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    save_ai_analysis_html_to_path_with_paths(&paths, Some(viewer_state), destination_path, input)
}

pub(crate) fn save_ai_analysis_html_to_path_with_paths(
    paths: &ConfigPaths,
    viewer_state: Option<&ViewerState>,
    destination_path: &str,
    input: &ExportAiAnalysisHtmlInput,
) -> Result<AiAnalysisHtmlExportDto, AppError> {
    if input.content_markdown.trim().is_empty() {
        return Err(AppError::invalid_argument(
            "AI 分析结果正文为空，无法导出 HTML 报告。",
            "请等待分析完成后再导出。",
        ));
    }
    let trimmed = destination_path.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid_argument(
            "目标文件路径不能为空。",
            "请选择有效的 `.html` 保存位置。",
        ));
    }
    let target = PathBuf::from(trimmed);
    if !target.is_absolute() {
        return Err(AppError::invalid_argument(
            "导出路径必须为绝对路径。",
            "请使用文件选择器重新选择保存位置。",
        ));
    }
    let Some(parent) = target.parent() else {
        return Err(AppError::invalid_argument(
            "目标路径缺少父目录。",
            "请选择有效文件夹下的 `.html` 文件。",
        ));
    };
    let protected_dirs =
        collect_ai_export_protected_dirs(paths, viewer_state, input.account_id.as_deref());
    let validated_dir =
        export::validate_host_output_dir(&parent.to_string_lossy(), &protected_dirs)?;
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ai-analysis-report.html")
        .to_owned();
    let final_path = validated_dir.join(&file_name);

    let (_, stamp_human) = format_utc8_timestamps(now_unix_secs());
    let html = render_ai_analysis_report_html(input, &stamp_human);
    write_html_bytes_atomic(&final_path, html.as_bytes())?;
    let byte_len = fs::metadata(&final_path)
        .map_or_else(|_| u64::try_from(html.len()).unwrap_or(0), |m| m.len());

    Ok(AiAnalysisHtmlExportDto {
        output_dir: validated_dir.to_string_lossy().into_owned(),
        html_path: final_path.to_string_lossy().into_owned(),
        file_name,
        byte_len,
    })
}

/// 在系统默认浏览器或文件管理器中打开/定位已导出的 HTML 分析报告。
pub fn open_ai_analysis_report(html_path: &str, reveal_only: bool) -> Result<(), AppError> {
    let trimmed = html_path.trim();
    if trimmed.is_empty() || trimmed.contains(['"', '\'', '\n', '\r', '\0']) {
        return Err(AppError::invalid_argument(
            "报告路径包含非法字符或为空。",
            "请重新导出后再尝试打开。",
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(AppError::invalid_argument(
            "报告路径必须为绝对路径。",
            "请重新导出后再尝试打开。",
        ));
    }
    let meta = fs::symlink_metadata(&path).map_err(|err| {
        AppError::new(
            "EXPORT_FILE_MISSING",
            format!("未能找到已导出的 HTML 报告：{err}"),
            "文件可能已被移动或删除，请重新导出。",
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(AppError::invalid_argument(
            "安全拦截：目标报告必须为普通 `.html` 文件，禁止打开符号链接或目录。",
            "请重新导出后再试。",
        ));
    }
    let ext_ok = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if !ext_ok {
        return Err(AppError::invalid_argument(
            "仅允许打开 `.html` / `.htm` 格式的分析报告。",
            "请重新导出 HTML 报告。",
        ));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        if reveal_only {
            let mut cmd = std::process::Command::new("explorer.exe");
            cmd.raw_arg(format!("/select,\"{}\"", path.display()));
            cmd.spawn().map(|_| ()).map_err(|err| {
                AppError::new(
                    "OPEN_REPORT_FAILED",
                    format!("打开报告所在文件夹失败：{err}"),
                    "请手动前往导出目录查看。",
                )
            })
        } else {
            std::process::Command::new("explorer.exe")
                .arg(&path)
                .spawn()
                .map(|_| ())
                .map_err(|err| {
                    AppError::new(
                        "OPEN_REPORT_FAILED",
                        format!("打开 HTML 报告失败：{err}"),
                        "请手动在文件管理器中双击打开该 HTML 文件。",
                    )
                })
        }
    }
    #[cfg(not(windows))]
    {
        let target = if reveal_only {
            path.parent().unwrap_or(&path)
        } else {
            path.as_path()
        };
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|err| {
                AppError::new(
                    "OPEN_REPORT_FAILED",
                    format!("打开 HTML 报告失败：{err}"),
                    "请手动前往导出目录查看。",
                )
            })
    }
}

// ---------------------------------------------------------------------------
// 5. 单元测试（全本地零外网）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GlobalConfig;
    use chatfolio_core_db::synthetic::generate_synthetic_account;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn setup_paths_and_account(root: &Path) -> (ConfigPaths, String) {
        let app_data_dir = root.join("app_data");
        let workspace_dir = root.join("workspace");
        let paths = ConfigPaths {
            app_data_dir,
            default_workspace_dir: workspace_dir.clone(),
        };
        let seed = root.join("seed");
        let synth = must_ok(generate_synthetic_account(&seed), "生成合成账号");
        let target_db = workspace_dir
            .join("accounts")
            .join(&synth.account_id)
            .join("db");
        must_ok(fs::create_dir_all(&target_db), "创建测试 db 目录");
        for entry in must_ok(fs::read_dir(&synth.decrypted_db_dir), "读取 db").flatten() {
            if entry.path().is_file() {
                must_ok(
                    fs::copy(entry.path(), target_db.join(entry.file_name())),
                    "复制合成 db",
                );
            }
        }
        let cfg = GlobalConfig {
            workspace_dir: workspace_dir.to_string_lossy().into_owned(),
            active_account_id: Some(synth.account_id.clone()),
            ..GlobalConfig::default()
        };
        must_ok(
            config::save_global_config_with_paths(&paths, cfg),
            "写入测试配置",
        );
        (paths, synth.account_id)
    }

    #[test]
    fn disabled_by_default_url_validation_and_dpapi_key_redaction() {
        let temp = must_ok(TempDir::new(), "创建临时目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let state = AiAnalysisState::default();

        let initial = must_ok(get_ai_analysis_config_with_paths(&paths), "读取默认配置");
        assert!(!initial.enabled);
        assert!(!initial.has_api_key);
        assert_eq!(initial.provider, AiProviderKind::OpenAiCompatible);
        assert!(!initial.is_local_endpoint);
        assert_eq!(initial.model, "gpt-5.4-mini");
        assert_eq!(initial.max_context_tokens, DEFAULT_MAX_CONTEXT_TOKENS);

        // 默认关闭时 test_ai_connection 立即拒绝且零网络
        let rt = must_ok(tokio::runtime::Runtime::new(), "构建 tokio runtime");
        let Err(disabled_err) = rt.block_on(test_ai_connection_with_paths(&paths)) else {
            panic!("默认关闭时必须拦截连通测试");
        };
        assert_eq!(disabled_err.code, "AI_ANALYSIS_DISABLED");

        // 非法协议 / 非回环 HTTP / 内嵌凭据 / 查询参数或锚点全部拒绝
        assert!(validate_ai_base_url("ftp://127.0.0.1/v1").is_err());
        assert!(validate_ai_base_url("http://api.example.invalid/v1").is_err());
        assert!(validate_ai_base_url("https://user:pass@api.example.invalid/v1").is_err());
        assert!(validate_ai_base_url("https://api.example.invalid/v1?token=1").is_err());
        assert!(validate_ai_base_url("https://api.example.invalid/v1#frag").is_err());
        assert!(validate_ai_base_url("http://127.0.0.1:11434/v1/").is_ok());

        // AiProviderKind JSON 序列化与别名校验 + SaveAiAnalysisConfigInput Debug 脱敏
        assert_eq!(
            must_ok(serde_json::to_string(&AiProviderKind::OpenAiCompatible), "serialize openai"),
            "\"openai_compatible\""
        );
        assert_eq!(
            must_ok(
                serde_json::from_str::<AiProviderKind>("\"open_ai_compatible\""),
                "parse legacy alias"
            ),
            AiProviderKind::OpenAiCompatible
        );
        let dbg_input = SaveAiAnalysisConfigInput {
            new_api_key: Some("secret-raw-token-999".to_owned()).into(),
            ..SaveAiAnalysisConfigInput::default()
        };
        let dbg_str = format!("{dbg_input:?}");
        assert!(!dbg_str.contains("secret-raw-token-999"));
        assert!(dbg_str.contains("[REDACTED]"));

        // 保存 BYOK API Key 后，ai-analysis.json 绝不含明文，且仅返回 8 位指纹
        let synth_key = ["sk-synth-", "secret-998877"].concat();
        let saved = must_ok(
            save_ai_analysis_config_with_paths(
                &paths,
                &state,
                &SaveAiAnalysisConfigInput {
                    enabled: true,
                    provider: AiProviderKind::OpenAiCompatible,
                    base_url: "https://api.example.invalid/v1/".to_owned(),
                    model: "gpt-5.4-mini".to_owned(),
                    max_context_tokens: 8000,
                    temperature_x100: 25,
                    timeout_secs: 60,
                    auto_update_model_catalog: true,
                    new_api_key: Some(synth_key.clone()).into(),
                    clear_api_key: false,
                },
            ),
            "保存 BYOK 配置",
        );
        assert!(saved.enabled);
        assert!(saved.has_api_key);
        assert!(!saved.is_local_endpoint);
        assert_eq!(
            saved.api_key_fingerprint.as_deref(),
            Some(secret_fingerprint_8(&synth_key).as_str())
        );

        let raw_cfg = must_ok(
            fs::read_to_string(paths.default_workspace_dir.join(AI_CONFIG_FILE_NAME)),
            "读取 ai-analysis.json",
        );
        assert!(!raw_cfg.contains(&synth_key));
        assert!(paths.default_workspace_dir.join(AI_KEY_DPAPI_FILE_NAME).is_file());

        // clear_api_key 清除凭据文件
        let cleared = must_ok(
            save_ai_analysis_config_with_paths(
                &paths,
                &state,
                &SaveAiAnalysisConfigInput {
                    enabled: true,
                    provider: AiProviderKind::Ollama,
                    base_url: "http://127.0.0.1:11434/v1".to_owned(),
                    model: "qwen2.5:7b".to_owned(),
                    clear_api_key: true,
                    ..SaveAiAnalysisConfigInput::default()
                },
            ),
            "清除 BYOK Key",
        );
        assert!(!cleared.has_api_key);
        assert!(cleared.api_key_fingerprint.is_none());
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        let mut content_len = 0_usize;
        let mut header_end = None;
        loop {
            let n = must_ok(stream.read(&mut chunk).await, "读取 mock 请求");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let head = String::from_utf8_lossy(&buf[..pos]);
                for line in head.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse::<usize>().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && buf.len() >= end + content_len
            {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn spawn_mock_openai_server() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let listener = must_ok(TcpListener::bind("127.0.0.1:0").await, "绑定 loopback 端口");
        let addr = must_ok(listener.local_addr(), "获取端口");
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured_clone = Arc::clone(&captured);
        let task = tokio::spawn(async move {
            for _ in 0..2_u8 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let req = read_http_request(&mut stream).await;
                let json_body = if req.starts_with("GET /v1/models") {
                    r#"{"data":[{"id":"qwen2.5:7b"},{"id":"llama3.2"}]}"#
                } else {
                    if let Some((_, body)) = req.split_once("\r\n\r\n") {
                        captured_clone
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(body.to_owned());
                    }
                    r#"{"choices":[{"message":{"content":"关系摘要：双方围绕测试协作展开高频交流。"}}],"usage":{"prompt_tokens":42,"completion_tokens":18,"total_tokens":60}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json_body.len(),
                    json_body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (addr, task, captured)
    }

    #[test]
    fn preview_confirmation_write_guard_and_loopback_mock_end_to_end() {
        let temp = must_ok(TempDir::new(), "创建 Mock 测试目录");
        let (paths, account_id) = setup_paths_and_account(temp.path());
        let viewer = ViewerState::default();
        let state = AiAnalysisState::default();
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");

        let (addr, server_task, captured_bodies) = rt.block_on(spawn_mock_openai_server());

        let _ = must_ok(
            save_ai_analysis_config_with_paths(
                &paths,
                &state,
                &SaveAiAnalysisConfigInput {
                    enabled: true,
                    provider: AiProviderKind::Ollama,
                    base_url: format!("http://{addr}/v1"),
                    model: "qwen2.5:7b".to_owned(),
                    ..SaveAiAnalysisConfigInput::default()
                },
            ),
            "启用 loopback 测试端点",
        );

        // 1. 未经预览直接运行必须拦截 AI_PREVIEW_REQUIRED
        let Err(unconfirmed) = rt.block_on(run_ai_analysis_with_paths(
            &paths,
            &state,
            &RunAiAnalysisInput {
                confirmed_preview_hash: "deadbeef".to_owned(),
            },
        )) else {
            panic!("未确认预览必须返回 AI_PREVIEW_REQUIRED");
        };
        assert_eq!(unconfirmed.code, "AI_PREVIEW_REQUIRED");

        // 2. 活跃写锁必须阻断预览构建（ACCOUNT_BUSY）
        let write_guard = must_ok(viewer.acquire_write_guard(&account_id), "获取写锁");
        let Err(busy) = prepare_ai_analysis_preview_with_paths(
            &paths,
            &state,
            &viewer,
            &PrepareAiAnalysisPreviewInput {
                account_ids: vec![account_id.clone()],
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                task: AiAnalysisTaskKind::RelationshipSummary,
                custom_question: None,
                options: AiCorpusOptions::default(),
            },
            false,
        ) else {
            panic!("写锁活跃时预览必须返回 ACCOUNT_BUSY");
        };
        assert_eq!(busy.code, "ACCOUNT_BUSY");
        drop(write_guard);

        // 3. 连通性探测 + 预览确认 + 发送并核验结果
        let conn_res = must_ok(rt.block_on(test_ai_connection_with_paths(&paths)), "测试 /v1/models");
        assert!(conn_res.reachable);
        assert_eq!(conn_res.models, vec!["qwen2.5:7b", "llama3.2"]);

        let preview = must_ok(
            prepare_ai_analysis_preview_with_paths(
                &paths,
                &state,
                &viewer,
                &PrepareAiAnalysisPreviewInput {
                    account_ids: vec![account_id],
                    session_ids: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    task: AiAnalysisTaskKind::RelationshipSummary,
                    custom_question: None,
                    options: AiCorpusOptions::default(),
                },
                false,
            ),
            "生成脱敏预览",
        );
        let result = must_ok(
            rt.block_on(run_ai_analysis_with_paths(
                &paths,
                &state,
                &RunAiAnalysisInput {
                    confirmed_preview_hash: preview.preview_hash.clone(),
                },
            )),
            "发送并接收分析结果",
        );
        assert!(result.content.contains("关系摘要"));
        assert_eq!(result.total_tokens, Some(60));
        let sent = captured_bodies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].contains("aeskey"));
        rt.block_on(async {
            let _ = server_task.await;
        });
    }

    #[test]
    fn pack_windows_prefers_newest_windows_when_exceeding_limit() {
        let many_windows: Vec<AiCorpusWindowEntry> = (1..=25)
            .map(|idx| {
                let ts = 1_764_316_800 + i64::from(idx) * 3600;
                AiCorpusWindowEntry {
                    window: AiCorpusWindow {
                        account_id: "acc_test".to_owned(),
                        session_id: "sess_test".to_owned(),
                        session_title: "窗口精选测试".to_owned(),
                        is_group: false,
                        start_date: format!("2025-11-{idx:02}"),
                        end_date: format!("2025-11-{idx:02}"),
                        turns: vec![chatfolio_core_export::AiCorpusTurn {
                            role: "user".to_owned(),
                            speaker_label: "[参与者A]".to_owned(),
                            content: format!("第 {idx} 个对话窗口核心内容"),
                            start_timestamp: ts,
                            end_timestamp: ts + 30,
                            merged_count: 1,
                        }],
                        estimated_tokens: 20,
                    },
                    source_message_count: 1,
                    redaction_stats: PrivacyRedactionStats {
                        phones_redacted: u64::from(idx > 20),
                        ..PrivacyRedactionStats::default()
                    },
                }
            })
            .collect();
        let mock_collection = AiCorpusContextCollection {
            windows: many_windows,
            total_windows: 25,
            total_turns: 25,
            total_source_messages: 25,
            filtered_noise_count: 0,
            filtered_sessions_count: 0,
            merged_burst_count: 0,
            cancelled: false,
        };
        let packed = must_ok(pack_windows_for_budget(&mock_collection, 180), "打包精选窗口");
        assert!(packed.truncated);
        assert!(packed.included_windows < 25);
        assert!(packed.payload.contains("第 25 个对话窗口核心内容"));
        assert!(!packed.payload.contains("第 1 个对话窗口核心内容"));
        assert_eq!(packed.source_message_count, packed.included_windows);
    }

    fn spawn_capture_server(
        rt_handle: &tokio::runtime::Handle,
        max_requests: u8,
        responder: fn(&str) -> (&'static str, &'static str),
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let listener = must_ok(
            rt_handle.block_on(TcpListener::bind("127.0.0.1:0")),
            "绑定测试端口",
        );
        let addr = must_ok(listener.local_addr(), "获取测试端口");
        let reqs = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&reqs);
        let task = rt_handle.spawn(async move {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let req = read_http_request(&mut stream).await;
                let (status_line, json_body) = responder(&req);
                reqs_clone
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(req);
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json_body.len(),
                    json_body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (addr, task, reqs)
    }

    #[test]
    fn test_ai_connection_draft_override_works_without_saving() {
        let temp = must_ok(TempDir::new(), "创建草稿探测测试目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");

        let draft_secret = ["sk-synth-", "draft-probe-1122"].concat();
        let probe_dbg = format!(
            "{:?}",
            TestAiConnectionInput {
                enabled: Some(true),
                provider: Some(AiProviderKind::OpenAiCompatible),
                base_url: Some("http://127.0.0.1:11434/v1".to_owned()),
                api_key: Some(draft_secret.clone()).into(),
                use_saved_api_key: Some(true),
            }
        );
        assert!(!probe_dbg.contains(&draft_secret));
        assert!(probe_dbg.contains("[REDACTED]"));

        let Err(disabled_err) = rt.block_on(test_ai_connection_with_input_and_paths(
            &paths,
            Some(&TestAiConnectionInput {
                enabled: Some(false),
                base_url: Some("http://127.0.0.1:11434/v1".to_owned()),
                ..TestAiConnectionInput::default()
            }),
        )) else {
            panic!("草稿关闭态必须返回 AI_ANALYSIS_DISABLED");
        };
        assert_eq!(disabled_err.code, "AI_ANALYSIS_DISABLED");

        let (addr1, server1, captured_reqs) = spawn_capture_server(rt.handle(), 1, |_| {
            ("200 OK", r#"{"data":[{"id":"deepseek-chat"},{"id":"deepseek-reasoner"}]}"#)
        });
        let draft_res = must_ok(
            rt.block_on(test_ai_connection_with_input_and_paths(
                &paths,
                Some(&TestAiConnectionInput {
                    enabled: Some(true),
                    provider: Some(AiProviderKind::OpenAiCompatible),
                    base_url: Some(format!("http://{addr1}/v1")),
                    api_key: Some(draft_secret.clone()).into(),
                    use_saved_api_key: Some(true),
                }),
            )),
            "草稿直连探测模型",
        );
        assert_eq!(draft_res.models, vec!["deepseek-chat", "deepseek-reasoner"]);
        assert!(!paths.default_workspace_dir.join(AI_CONFIG_FILE_NAME).exists());
        assert!(!paths.default_workspace_dir.join(AI_KEY_DPAPI_FILE_NAME).exists());
        rt.block_on(async {
            let _ = server1.await;
        });
        let req_text = must_ok(
            captured_reqs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .cloned()
                .ok_or("未捕获到探测请求"),
            "读取请求",
        );
        assert!(
            req_text.contains(&format!("authorization: Bearer {draft_secret}"))
                || req_text.contains(&format!("Authorization: Bearer {draft_secret}"))
        );
    }

    #[test]
    fn test_ai_connection_isolates_saved_dpapi_key_across_hosts() {
        let temp = must_ok(TempDir::new(), "创建跨主机隔离测试目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let state = AiAnalysisState::default();
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");

        let saved_secret = ["sk-synth-", "saved-host1-secret"].concat();
        let _ = must_ok(
            save_ai_analysis_config_with_paths(
                &paths,
                &state,
                &SaveAiAnalysisConfigInput {
                    enabled: true,
                    provider: AiProviderKind::OpenAiCompatible,
                    base_url: "https://host1.example.invalid/v1".to_owned(),
                    model: "deepseek-chat".to_owned(),
                    new_api_key: Some(saved_secret.clone()).into(),
                    ..SaveAiAnalysisConfigInput::default()
                },
            ),
            "保存端点1密钥",
        );

        let (addr2, server2, cross_host_reqs) =
            spawn_capture_server(rt.handle(), 1, |_| ("200 OK", r#"{"data":[{"id":"other-model"}]}"#));
        let cross_res = must_ok(
            rt.block_on(test_ai_connection_with_input_and_paths(
                &paths,
                Some(&TestAiConnectionInput {
                    enabled: Some(true),
                    provider: Some(AiProviderKind::OpenAiCompatible),
                    base_url: Some(format!("http://{addr2}/v1")),
                    api_key: None.into(),
                    use_saved_api_key: Some(true),
                }),
            )),
            "探测另一主机端口2",
        );
        assert_eq!(cross_res.models, vec!["other-model"]);
        rt.block_on(async {
            let _ = server2.await;
        });
        let req2 = must_ok(
            cross_host_reqs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .cloned()
                .ok_or("未捕获到跨主机探测请求"),
            "读取跨主机请求",
        );
        assert!(!req2.contains(&saved_secret));
    }

    #[test]
    fn models_probe_fallback_and_multi_format_parsing() {
        assert_eq!(
            parse_models_list_response(
                r#"{"data":[{"id":"m-b"},{"id":"m-a"},{"id":"m-b"},{"name":"m-c"}]}"#
            ),
            vec!["m-b", "m-a", "m-c"]
        );
        assert_eq!(
            parse_models_list_response(
                r#"{"models":[{"name":"qwen2.5:7b"},{"model":"llama3.2"},"phi4"]}"#
            ),
            vec!["qwen2.5:7b", "llama3.2", "phi4"]
        );
        assert_eq!(
            parse_models_list_response(r#"[{"id":"arr-1"},"arr-2",{"name":"arr-1"}]"#),
            vec!["arr-1", "arr-2"]
        );
        let (ctx_models, ctx_map) = parse_models_list_with_contexts(
            r#"{"data":[{"id":"glm-5","context_length":500000},{"id":"vllm-qwen","max_model_len":131072},{"id":"gemini-2.5-pro","inputTokenLimit":1000000},{"id":"router-m","top_provider":{"context_length":200000}},{"id":"bad-ctx","context_length":64}]}"#,
        );
        assert_eq!(
            ctx_models,
            vec!["glm-5", "vllm-qwen", "gemini-2.5-pro", "router-m", "bad-ctx"]
        );
        assert_eq!(ctx_map.get("glm-5").copied(), Some(500_000));
        assert_eq!(ctx_map.get("vllm-qwen").copied(), Some(131_072));
        assert_eq!(ctx_map.get("gemini-2.5-pro").copied(), Some(1_000_000));
        assert_eq!(ctx_map.get("router-m").copied(), Some(200_000));
        assert!(!ctx_map.contains_key("bad-ctx"));

        let temp = must_ok(TempDir::new(), "创建回退探测测试目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");

        let (ollama_addr, ollama_server, _) =
            spawn_capture_server(rt.handle(), 2, |req| {
                if req.starts_with("GET /api/tags") {
                    ("200 OK", r#"{"models":[{"name":"qwen2.5:7b"},{"name":"qwen3:8b"}]}"#)
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#)
                }
            });
        let ollama_res = must_ok(
            rt.block_on(test_ai_connection_with_input_and_paths(
                &paths,
                Some(&TestAiConnectionInput {
                    enabled: Some(true),
                    provider: Some(AiProviderKind::Ollama),
                    base_url: Some(format!("http://{ollama_addr}/v1")),
                    ..TestAiConnectionInput::default()
                }),
            )),
            "Ollama /api/tags 自动回退",
        );
        assert_eq!(ollama_res.models, vec!["qwen2.5:7b", "qwen3:8b"]);
        rt.block_on(async {
            let _ = ollama_server.await;
        });

        let (root_addr, root_server, _) =
            spawn_capture_server(rt.handle(), 2, |req| {
                if req.starts_with("GET /v1/models") {
                    ("200 OK", r#"{"data":[{"id":"gpt-4o-mini"}]}"#)
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#)
                }
            });
        let root_res = must_ok(
            rt.block_on(test_ai_connection_with_input_and_paths(
                &paths,
                Some(&TestAiConnectionInput {
                    enabled: Some(true),
                    provider: Some(AiProviderKind::OpenAiCompatible),
                    base_url: Some(format!("http://{root_addr}")),
                    ..TestAiConnectionInput::default()
                }),
            )),
            "根地址 /v1/models 自动回退",
        );
        assert_eq!(root_res.models, vec!["gpt-4o-mini"]);
        rt.block_on(async {
            let _ = root_server.await;
        });
    }

    async fn spawn_catalog_mock_server() -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        Arc<Mutex<Vec<String>>>,
    ) {
        let listener = must_ok(TcpListener::bind("127.0.0.1:0").await, "绑定 catalog 端口");
        let addr = must_ok(listener.local_addr(), "获取 catalog 端口");
        let reqs = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = Arc::clone(&reqs);
        let task = tokio::spawn(async move {
            let sample_catalog = r#"{
                "openrouter": {
                    "models": {
                        "deepseek/deepseek-v4": {
                            "id": "deepseek/deepseek-v4",
                            "name": "DeepSeek V4 (OpenRouter)",
                            "reasoning": false,
                            "temperature": true,
                            "limit": { "context": 500000, "output": 32000 }
                        }
                    }
                },
                "deepseek": {
                    "models": {
                        "deepseek-v4": {
                            "id": "deepseek-v4",
                            "name": "DeepSeek V4",
                            "canonical_model_id": "deepseek/deepseek-v4-official",
                            "reasoning": true,
                            "temperature": true,
                            "limit": { "context": 1000000, "output": 64000 }
                        }
                    }
                },
                "openai": {
                    "models": {
                        "o4-mini": {
                            "id": "o4-mini",
                            "name": "OpenAI o4-mini",
                            "reasoning": true,
                            "temperature": false,
                            "limit": { "context": 200000, "output": 100000 }
                        }
                    }
                }
            }"#;
            for _ in 0..2_u8 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let req = read_http_request(&mut stream).await;
                let has_etag = req.contains("if-none-match: \"v1\"") || req.contains("If-None-Match: \"v1\"");
                reqs_clone
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(req);
                let resp = if has_etag {
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sample_catalog.len(),
                        sample_catalog
                    )
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (addr, task, reqs)
    }

    #[test]
    fn model_catalog_disabled_blocks_network_and_reads_empty_offline() {
        let temp = must_ok(TempDir::new(), "创建模型库关闭拦截目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let state = AiAnalysisState::default();
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");

        let empty = must_ok(get_ai_model_catalog_with_paths(&paths), "离线读空缓存");
        assert_eq!(empty.model_count, 0);
        assert!(empty.is_stale);

        let Err(disabled) = rt.block_on(refresh_ai_model_catalog_with_paths_and_url(
            &paths,
            &state,
            true,
            "http://127.0.0.1:9/api.json",
        )) else {
            panic!("关闭态刷新模型库必须拦截");
        };
        assert_eq!(disabled.code, "AI_ANALYSIS_DISABLED");
    }

    #[test]
    fn model_catalog_parses_models_dev_and_respects_ttl_and_etag_304() {
        let temp = must_ok(TempDir::new(), "创建模型库同步测试目录");
        let (paths, _account_id) = setup_paths_and_account(temp.path());
        let state = AiAnalysisState::default();
        let rt = must_ok(tokio::runtime::Runtime::new(), "创建 tokio runtime");
        let (addr, server_task, reqs) = rt.block_on(spawn_catalog_mock_server());
        let url = format!("http://{addr}/api.json");

        let _ = must_ok(
            save_ai_analysis_config_with_paths(
                &paths,
                &state,
                &SaveAiAnalysisConfigInput {
                    enabled: true,
                    ..SaveAiAnalysisConfigInput::default()
                },
            ),
            "启用 AI 分析",
        );

        let first = must_ok(
            rt.block_on(refresh_ai_model_catalog_with_paths_and_url(&paths, &state, false, &url)),
            "首次拉取模型库",
        );
        assert!(!first.is_stale);
        assert_eq!(
            first.entries.get("deepseek-v4").map(|e| e.context_window),
            Some(1_000_000)
        );
        assert_eq!(
            first.entries.get("o4-mini").map(|e| e.supports_temperature),
            Some(false)
        );

        // TTL 未过期且 force=false 时应直接命中磁盘缓存（零网络）
        let cached = must_ok(
            rt.block_on(refresh_ai_model_catalog_with_paths_and_url(&paths, &state, false, &url)),
            "TTL 内复用缓存",
        );
        assert_eq!(cached.model_count, first.model_count);
        assert_eq!(
            reqs.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1
        );

        // force=true 携带 If-None-Match 命中 304 保留缓存
        let refreshed = must_ok(
            rt.block_on(refresh_ai_model_catalog_with_paths_and_url(&paths, &state, true, &url)),
            "force 触发 304 校验",
        );
        assert!(!refreshed.is_stale);
        assert_eq!(refreshed.model_count, first.model_count);
        assert_eq!(
            reqs.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            2
        );
        rt.block_on(async {
            let _ = server_task.await;
        });
    }

    #[test]
    fn comprehensive_analysis_is_default_and_covers_all_dimensions() {
        assert_eq!(
            AiAnalysisTaskKind::default(),
            AiAnalysisTaskKind::ComprehensiveAnalysis
        );
        let prompt = build_task_system_prompt(AiAnalysisTaskKind::ComprehensiveAnalysis, None)
            .unwrap_or_else(|err| panic!("构建全面分析提示词失败: {err:?}"));
        assert!(prompt.contains("关系摘要"));
        assert!(prompt.contains("话题聚类"));
        assert!(prompt.contains("待办提取"));
        assert!(prompt.contains("情绪趋势"));
    }

    #[test]
    fn ai_analysis_html_export_escapes_xss_renders_markdown_and_blocks_protected_dirs() {
        let temp = must_ok(TempDir::new(), "创建 HTML 报告导出测试目录");
        let (paths, account_id) = setup_paths_and_account(temp.path());
        let viewer = ViewerState::default();
        let export_root = temp.path().join("exports");

        let input = ExportAiAnalysisHtmlInput {
            task_label: "全面分析".to_owned(),
            model: "deepseek-v4".to_owned(),
            endpoint_host: "127.0.0.1:11434".to_owned(),
            is_local_endpoint: true,
            account_id: Some(account_id.clone()),
            account_label: Some("演示账号".to_owned()),
            session_summary: Some("全部主要会话".to_owned()),
            content_markdown: "## 1. 核心摘要\n\n- **重点** [安全链接](https://example.invalid) 与 [危险脚本](javascript:alert(1))\n\n| 指标 | 数值 |\n| --- | --- |\n| 消息 | 42 |\n\n<script>alert('xss')</script>".to_owned(),
            prompt_tokens: Some(120),
            completion_tokens: Some(80),
            total_tokens: Some(200),
            elapsed_ms: 450,
            redaction_stats: PrivacyRedactionStats::default(),
            output_dir: Some(export_root.to_string_lossy().into_owned()),
            theme_default: Some("dark".to_owned()),
            theme_preset: Some("slate".to_owned()),
        };

        let dto = must_ok(
            export_ai_analysis_html_with_paths(&paths, Some(&viewer), &export_root, &input),
            "导出 AI 分析 HTML 报告",
        );
        let html_file = PathBuf::from(&dto.html_path);
        assert!(html_file.is_file());
        let html = must_ok(fs::read_to_string(&html_file), "读取导出的 HTML");
        assert!(html.contains("<h2>1. 核心摘要</h2>"));
        assert!(html.contains("<strong>重点</strong>"));
        assert!(html.contains("<table>"));
        assert!(html.contains("https://example.invalid"));
        assert!(!html.contains("<script>alert('xss')</script>"));
        assert!(!html.contains("javascript:alert(1)"));
        assert!(html.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"));

        let protected_dir = paths
            .default_workspace_dir
            .join("accounts")
            .join(&account_id);
        let overlap_input = ExportAiAnalysisHtmlInput {
            output_dir: Some(protected_dir.to_string_lossy().into_owned()),
            ..input
        };
        let Err(err) =
            export_ai_analysis_html_with_paths(&paths, Some(&viewer), &export_root, &overlap_input)
        else {
            panic!("写入工作区受保护目录必须被拦截");
        };
        assert_eq!(err.code, "EXPORT_CONFLICT");
    }
}
