//! 桌面宿主层默认关闭的 AI 对话分析服务（本机 Ollama/LM Studio 与 BYOK 云端 HTTPS、DPAPI 凭据隔离及发送前强制脱敏预览确认）。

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
const MIN_CONTEXT_TOKENS: u64 = 1000;
const MAX_CONTEXT_TOKENS: u64 = 128_000;
const DEFAULT_MAX_CONTEXT_TOKENS: u64 = 12_000;
const DEFAULT_TEMPERATURE_X100: u32 = 30;
const MAX_TEMPERATURE_X100: u32 = 200;
const MIN_TIMEOUT_SECS: u64 = 5;
const MAX_TIMEOUT_SECS: u64 = 600;
const DEFAULT_TIMEOUT_SECS: u64 = 90;
const TEST_CONNECTION_TIMEOUT_SECS: u64 = 15;
const MAX_ANALYSIS_CANDIDATE_WINDOWS: usize = 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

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
    #[default]
    Ollama,
    LmStudio,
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
            Self::OpenAiCompatible => "gpt-4o-mini",
        }
    }
}

/// 预设对话分析任务类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiAnalysisTaskKind {
    #[default]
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
}

impl Default for PersistedAiAnalysisConfig {
    fn default() -> Self {
        Self {
            schema_version: AI_CONFIG_SCHEMA_VERSION,
            enabled: false,
            provider: AiProviderKind::Ollama,
            base_url: AiProviderKind::Ollama.default_base_url().to_owned(),
            model: AiProviderKind::Ollama.default_model().to_owned(),
            max_context_tokens: DEFAULT_MAX_CONTEXT_TOKENS,
            temperature_x100: DEFAULT_TEMPERATURE_X100,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

/// 返回前端的非敏感 AI 分析配置 DTO（绝不含 API Key 明文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiAnalysisConfigDto {
    pub enabled: bool,
    pub provider: AiProviderKind,
    pub base_url: String,
    pub model: String,
    pub max_context_tokens: u64,
    pub temperature_x100: u32,
    pub timeout_secs: u64,
    pub has_api_key: bool,
    pub api_key_fingerprint: Option<String>,
    pub is_local_endpoint: bool,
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
    pub new_api_key: RedactedSecretField,
    pub clear_api_key: bool,
}

impl Default for SaveAiAnalysisConfigInput {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProviderKind::Ollama,
            base_url: AiProviderKind::Ollama.default_base_url().to_owned(),
            model: AiProviderKind::Ollama.default_model().to_owned(),
            max_context_tokens: DEFAULT_MAX_CONTEXT_TOKENS,
            temperature_x100: DEFAULT_TEMPERATURE_X100,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            new_api_key: RedactedSecretField::default(),
            clear_api_key: false,
        }
    }
}

/// 端点连通性与模型列表探测结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiConnectionTestDto {
    pub reachable: bool,
    pub endpoint_host: String,
    pub is_local_endpoint: bool,
    pub models: Vec<String>,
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

fn save_persisted_config_atomic(
    workspace_dir: &Path,
    cfg: &PersistedAiAnalysisConfig,
) -> Result<(), AppError> {
    fs::create_dir_all(workspace_dir).map_err(|err| {
        AppError::config_error(
            format!("创建工作区目录失败: {err}"),
            "请检查工作区路径是否可写。",
        )
    })?;
    let cfg_path = workspace_dir.join(AI_CONFIG_FILE_NAME);
    validate_regular_config_path(&cfg_path)?;

    let body = serde_json::to_string_pretty(cfg).map_err(|err| {
        AppError::config_error(format!("序列化 AI 分析配置失败: {err}"), "请检查配置字段。")
    })?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    for _ in 0..32_u8 {
        let seq = AI_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = workspace_dir.join(format!(".ai-analysis.{pid}.{seq}.{nanos}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(mut file) => {
                if let Err(err) = file
                    .write_all(body.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AppError::config_error(
                        format!("写入临时 AI 分析配置失败: {err}"),
                        "请检查磁盘空间与权限。",
                    ));
                }
                drop(file);
                if let Err(err) = fs::rename(&tmp_path, &cfg_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(AppError::config_error(
                        format!("原子替换 ai-analysis.json 失败: {err}"),
                        "请检查工作区目录权限。",
                    ));
                }
                return Ok(());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(AppError::config_error(
                    format!("创建临时 AI 分析配置失败: {err}"),
                    "请检查工作区目录权限。",
                ));
            }
        }
    }
    Err(AppError::config_error(
        "创建临时 AI 分析配置失败：临时文件名重试耗尽。",
        "请稍后重试。",
    ))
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
            "例如 Ollama 可填写 qwen2.5:7b，OpenAI 兼容接口可填写 gpt-4o-mini。",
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

#[derive(Debug, Deserialize)]
struct ModelsListResponse {
    #[serde(default)]
    data: Vec<ModelItem>,
}

#[derive(Debug, Deserialize)]
struct ModelItem {
    id: String,
}

/// 探测 AI 服务端点连通性并列举可用模型；未开启时立即返回 `AI_ANALYSIS_DISABLED`（零网络）。
pub async fn test_ai_connection() -> Result<AiConnectionTestDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    test_ai_connection_with_paths(&paths).await
}

/// 使用指定 [`ConfigPaths`] 探测 AI 服务端点连通性。
pub async fn test_ai_connection_with_paths(
    paths: &ConfigPaths,
) -> Result<AiConnectionTestDto, AppError> {
    let workspace_dir = workspace_dir_from_paths(paths)?;
    let cfg = load_persisted_config(&workspace_dir)?;
    if !cfg.enabled {
        return Err(AppError::new(
            "AI_ANALYSIS_DISABLED",
            "AI 对话分析功能默认关闭，当前禁止任何外部或本机模型网络探测。",
            "如需使用，请先打开「启用 AI 对话分析」开关并保存配置。",
        ));
    }

    let (base_url, endpoint_host, is_local) = validate_ai_base_url(&cfg.base_url)?;
    let api_key: Option<Zeroizing<String>> =
        load_dpapi_secret(&workspace_dir.join(AI_KEY_DPAPI_FILE_NAME), AI_KEY_DPAPI_SCOPE)?;
    let client = build_http_client(paths, is_local, TEST_CONNECTION_TIMEOUT_SECS)?;
    let models_url = format!("{base_url}/models");

    let started = Instant::now();
    let mut req = client.get(&models_url);
    if let Some(secret) = api_key.as_ref()
        && !secret.trim().is_empty()
    {
        req = req.bearer_auth(secret.trim());
    }

    let resp = req.send().await.map_err(|err| {
        AppError::new(
            "AI_CONNECTION_FAILED",
            sanitize_network_error(
                &format!("连接 AI 端点 `{endpoint_host}` 失败: {err}"),
                api_key.as_deref().map(String::as_str),
            ),
            "请确认本机 Ollama / LM Studio 已启动，或检查云端 Base URL 与网络代理。",
        )
    })?;
    let status = resp.status();
    let body_text = read_bounded_http_body(resp).await.map_err(|mut err| {
        err.message = sanitize_network_error(&err.message, api_key.as_deref().map(String::as_str));
        err
    })?;
    if !status.is_success() {
        return Err(AppError::new(
            "AI_CONNECTION_FAILED",
            sanitize_network_error(
                &format!(
                    "AI 端点 `{endpoint_host}` 返回异常状态 HTTP {}: {}",
                    status.as_u16(),
                    truncate_chars(&body_text, 240)
                ),
                api_key.as_deref().map(String::as_str),
            ),
            "请核对 Base URL 路径（通常以 /v1 结尾）与 API Key 是否有效。",
        ));
    }

    let parsed_models: Vec<String> = serde_json::from_str::<ModelsListResponse>(&body_text)
        .map(|list| list.data.into_iter().map(|m| m.id).take(32).collect())
        .unwrap_or_default();
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let message = if parsed_models.is_empty() {
        format!("端点 `{endpoint_host}` 连通正常（未返回模型清单，可手动填写模型名）。")
    } else {
        format!(
            "端点 `{endpoint_host}` 连通正常，已探测到 {} 个可用模型。",
            parsed_models.len()
        )
    };
    Ok(AiConnectionTestDto {
        reachable: true,
        endpoint_host,
        is_local_endpoint: is_local,
        models: parsed_models,
        elapsed_ms,
        message,
    })
}

fn build_task_system_prompt(task: AiAnalysisTaskKind, custom_question: Option<&str>) -> Result<String, AppError> {
    let base = "你是严谨、客观的中文微信聊天记录分析助手。所有消息已做隐私脱敏，请仅基于给定对话内容回答，不得编造未出现的事实，用清晰的中文分点呈现。";
    let specific = match task {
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

async fn read_bounded_http_body(mut resp: reqwest::Response) -> Result<String, AppError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        AppError::new(
            "AI_REQUEST_FAILED",
            format!("读取 AI 端点响应失败: {err}"),
            "请稍后重试分析请求。",
        )
    })? {
        if buf.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
            return Err(AppError::new(
                "AI_RESPONSE_TOO_LARGE",
                format!(
                    "AI 服务端返回响应体超过 {} MiB 安全上限，已中止读取。",
                    MAX_HTTP_RESPONSE_BYTES / (1024 * 1024)
                ),
                "请调低模型单次最大输出或缩小分析范围。",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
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
            "请在配置卡片开启「启用 AI 对话分析」并保存后再操作。",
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

    let api_key: Option<Zeroizing<String>> =
        load_dpapi_secret(&workspace_dir.join(AI_KEY_DPAPI_FILE_NAME), AI_KEY_DPAPI_SCOPE)?;
    if !is_local && api_key.as_ref().is_none_or(|k| k.trim().is_empty()) {
        return Err(AppError::new(
            "AI_API_KEY_MISSING",
            "远端 HTTPS 模型端点尚未配置 BYOK API Key。",
            "请在「模型端点与 BYOK 凭据」填入 API Key 并保存后再发送。",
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
        assert!(initial.is_local_endpoint);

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
                    model: "gpt-4o-mini".to_owned(),
                    max_context_tokens: 8000,
                    temperature_x100: 25,
                    timeout_secs: 60,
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
}
