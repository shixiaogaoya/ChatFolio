//! `add-auto-updater` 桌面宿主签名自更新状态管理、配置校验、代理脱敏、便携模式拦截与 IPC 服务。
//!
//! 严格遵循红线 1：网络更新能力仅存在于 `src-tauri` 桌面宿主层，绝不向 `crates/core-*` 引入任何网络依赖；
//! 绝不跳过 `minisign` 签名校验，未配置正式发布公钥与 HTTPS 端点时安全降级，绝不阻塞应用启动。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::config::{self, ConfigPaths, GlobalConfig};
use crate::error::AppError;
use crate::portable::{self, RuntimeMode};

/// 更新进度事件通道名称（与前端 `listenUpdateProgress` 严格对齐）。
pub const UPDATER_PROGRESS_EVENT: &str = "updater://progress";

/// 便携模式标记文件名（复用 `portable::PORTABLE_MARKER_FILE`）。
pub use crate::portable::PORTABLE_MARKER_FILE;

const UPDATER_CHECK_TIMEOUT_SECS: u64 = 30;
const PROGRESS_EMIT_BYTE_STEP: u64 = 64 * 1024;
const ALLOWED_PROXY_SCHEMES: &[&str] = &["http", "https", "socks5", "socks5h"];
const PLACEHOLDER_TOKENS: &[&str] = &[
    "REPLACE_ME",
    "PLACEHOLDER",
    "YOUR_PUBKEY",
    "YOUR_PUBLIC_KEY",
    "CHANGEME",
    "TODO",
];

// ---------------------------------------------------------------------------
// 1. 安全插件包装（确保未配置 plugins.updater 时桌面宿主照常启动不崩溃）
// ---------------------------------------------------------------------------

struct SafeUpdaterPlugin<R: Runtime> {
    inner: tauri::plugin::TauriPlugin<R, tauri_plugin_updater::Config>,
}

fn fallback_empty_updater_plugin_config() -> serde_json::Value {
    serde_json::json!({
        "pubkey": "",
        "endpoints": [],
    })
}

impl<R: Runtime> tauri::plugin::Plugin<R> for SafeUpdaterPlugin<R> {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn initialize(
        &mut self,
        app: &AppHandle<R>,
        config: serde_json::Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let effective =
            if serde_json::from_value::<tauri_plugin_updater::Config>(config.clone()).is_ok() {
                config
            } else {
                fallback_empty_updater_plugin_config()
            };
        self.inner.initialize(app, effective)
    }

    fn extend_api(&mut self, invoke: tauri::ipc::Invoke<R>) -> bool {
        self.inner.extend_api(invoke)
    }
}

/// 构建带缺失配置安全回退的 `tauri-plugin-updater` 插件实例。
///
/// 当 `tauri.conf.json` 未配置 `plugins.updater`（如源码开发构建或未注入发布公钥时），
/// 回退为空配置以保证应用正常启动且不崩溃；真正发起检查/安装前由本模块严格校验公钥与 HTTPS 端点。
#[must_use]
pub fn build_updater_plugin<R: Runtime>() -> impl tauri::plugin::Plugin<R> {
    SafeUpdaterPlugin {
        inner: tauri_plugin_updater::Builder::new().build(),
    }
}

// ---------------------------------------------------------------------------
// 2. 前后端 1:1 对齐 DTO（与 src/lib/tauri.ts 严格一致）
// ---------------------------------------------------------------------------

/// 构建变体类型（由编译期环境变量 `CHATFOLIO_BUILD_FLAVOR` 决定：`full` 默认含内置 `FFmpeg`，`lite` 纯净版）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildFlavor {
    #[default]
    Full,
    Lite,
}

/// 解析构建变体字符串（忽略首尾空白与大小写，仅 `"lite"` 解析为 [`BuildFlavor::Lite`]，其余回落 [`BuildFlavor::Full`]）。
#[must_use]
pub fn parse_build_flavor(raw: Option<&str>) -> BuildFlavor {
    match raw.map(str::trim) {
        Some(val) if val.eq_ignore_ascii_case("lite") => BuildFlavor::Lite,
        _ => BuildFlavor::Full,
    }
}

/// 返回当前编译期绑定的构建变体（默认 [`BuildFlavor::Full`]）。
#[must_use]
pub fn current_build_flavor() -> BuildFlavor {
    parse_build_flavor(option_env!("CHATFOLIO_BUILD_FLAVOR"))
}

fn normalize_updater_os(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("macos") || trimmed.eq_ignore_ascii_case("darwin") {
        return Some("darwin");
    }
    if trimmed.eq_ignore_ascii_case("windows") {
        return Some("windows");
    }
    if trimmed.eq_ignore_ascii_case("linux") {
        return Some("linux");
    }
    Some(trimmed)
}

fn normalize_updater_arch(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("x86") {
        return Some("i686");
    }
    if trimmed.eq_ignore_ascii_case("arm") {
        return Some("armv7");
    }
    Some(trimmed)
}

/// 根据构建变体与平台标识计算 `tauri-plugin-updater` 的目标键覆写：
/// - `Full`：返回 `None`（沿用默认目标键 `windows-x86_64` 以向后兼容既有安装）；
/// - `Lite`：返回 `Some("windows-x86_64-lite")` 等独立轨道键，避免纯净版被自更新覆回完整版。
#[must_use]
pub fn updater_target_for_flavor(flavor: BuildFlavor, os: &str, arch: &str) -> Option<String> {
    match flavor {
        BuildFlavor::Full => None,
        BuildFlavor::Lite => {
            let os_norm = normalize_updater_os(os)?;
            let arch_norm = normalize_updater_arch(arch)?;
            Some(format!(
                "{}-{}-lite",
                os_norm.to_ascii_lowercase(),
                arch_norm.to_ascii_lowercase()
            ))
        }
    }
}

/// 返回当前构建变体对应的更新器目标键覆写（仅 `Lite` 显式覆写为 `*-lite`）。
#[must_use]
pub fn current_updater_target_override() -> Option<String> {
    updater_target_for_flavor(
        current_build_flavor(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// 当前自更新器只读状态汇总 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct UpdaterStatusDto {
    pub current_version: String,
    pub build_flavor: BuildFlavor,
    pub configured: bool,
    pub pubkey_source: String,
    pub endpoints_count: usize,
    pub update_check_enabled: bool,
    pub proxy_configured: bool,
    pub proxy_display: Option<String>,
    pub portable_mode: bool,
    pub can_auto_install: bool,
    pub has_pending_update: bool,
    pub pending_version: Option<String>,
    pub busy: bool,
}

/// 检查更新命令入参。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CheckUpdateInput {
    #[serde(default)]
    pub manual: bool,
}

/// 检查更新结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateCheckResultDto {
    pub status: String,
    pub current_version: String,
    pub available_version: Option<String>,
    pub pub_date: Option<String>,
    pub notes: Option<String>,
    pub portable_mode: bool,
    pub can_auto_install: bool,
    pub message: String,
}

/// 下载并安装更新命令入参。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InstallUpdateInput {
    #[serde(default)]
    pub expected_version: Option<String>,
}

/// 下载并安装更新结果 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInstallResultDto {
    pub status: String,
    pub installed_version: Option<String>,
    pub restart_recommended: bool,
    pub message: String,
}

/// 实时更新进度事件载荷 DTO（事件名 `"updater://progress"`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateProgressDto {
    pub phase: String,
    pub version: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// 3. UpdaterState：并发互斥锁、取消标志与最近一次待安装更新缓存
// ---------------------------------------------------------------------------

struct PendingUpdate {
    version: String,
    update: Update,
    #[allow(dead_code)]
    checked_proxy: Option<String>,
}

#[derive(Default)]
struct UpdaterStateInner {
    busy: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
    active_abort: Option<Box<dyn FnOnce() + Send>>,
    pending: Option<PendingUpdate>,
}

/// 桌面宿主托管的自更新并发状态与取消句柄。
#[derive(Clone, Default)]
pub struct UpdaterState {
    inner: Arc<Mutex<UpdaterStateInner>>,
}

/// 自更新并发操作 `RAII` 守卫，析构时自动复位 `busy`、取消标志与中止回调。
pub struct UpdaterOpGuard {
    inner: Arc<Mutex<UpdaterStateInner>>,
    cancel_flag: Arc<AtomicBool>,
}

impl core::fmt::Debug for UpdaterOpGuard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UpdaterOpGuard").finish_non_exhaustive()
    }
}

impl Drop for UpdaterOpGuard {
    fn drop(&mut self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.busy = false;
        guard.active_abort = None;
        if guard
            .cancel_flag
            .as_ref()
            .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel_flag))
        {
            guard.cancel_flag = None;
        }
    }
}

impl UpdaterState {
    fn lock_inner(&self) -> MutexGuard<'_, UpdaterStateInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 申请独占更新操作槽位；若当前已有任务运行则返回 `UPDATER_BUSY`。
    pub fn begin_operation(&self) -> Result<UpdaterOpGuard, AppError> {
        let mut guard = self.lock_inner();
        if guard.busy {
            return Err(AppError::updater_busy());
        }
        let flag = Arc::new(AtomicBool::new(false));
        guard.busy = true;
        guard.cancel_flag = Some(Arc::clone(&flag));
        guard.active_abort = None;
        Ok(UpdaterOpGuard {
            inner: Arc::clone(&self.inner),
            cancel_flag: flag,
        })
    }

    /// 注册当前下载任务的中止闭包（若已提前请求取消则在锁外立即触发）。
    fn register_abort(&self, abort_fn: Box<dyn FnOnce() + Send>) {
        let immediate_abort = {
            let mut guard = self.lock_inner();
            let cancelled = guard
                .cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst));
            if cancelled {
                guard.active_abort = None;
                Some(abort_fn)
            } else {
                guard.active_abort = Some(abort_fn);
                None
            }
        };
        if let Some(abort) = immediate_abort {
            abort();
        }
    }

    fn clear_abort(&self) {
        let mut guard = self.lock_inner();
        guard.active_abort = None;
    }

    /// 协作式取消正在进行的更新下载；空闲时返回 `false`。
    #[must_use]
    pub fn cancel(&self) -> bool {
        let (was_busy, abort_fn) = {
            let mut guard = self.lock_inner();
            if !guard.busy {
                return false;
            }
            if let Some(flag) = guard.cancel_flag.as_ref() {
                flag.store(true, Ordering::SeqCst);
            }
            (true, guard.active_abort.take())
        };
        if let Some(abort) = abort_fn {
            abort();
        }
        was_busy
    }

    /// 返回当前是否有更新任务在运行。
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.lock_inner().busy
    }

    /// 返回缓存的待安装版本号（如有）。
    #[must_use]
    pub fn pending_version(&self) -> Option<String> {
        self.lock_inner()
            .pending
            .as_ref()
            .map(|item| item.version.clone())
    }

    fn set_pending(&self, pending: Option<PendingUpdate>) {
        self.lock_inner().pending = pending;
    }

    fn take_matching_pending_clone(
        &self,
        expected_version: Option<&str>,
    ) -> Result<(String, Update), AppError> {
        let guard = self.lock_inner();
        let Some(pending) = guard.pending.as_ref() else {
            return Err(AppError::updater_no_pending_update(
                "当前没有已检查缓存的待安装更新版本。",
            ));
        };
        if let Some(expected) = expected_version.map(str::trim).filter(|s| !s.is_empty())
            && pending.version != expected
        {
            return Err(AppError::updater_no_pending_update(format!(
                "待安装版本已变更为 v{}，与请求的 v{expected} 不一致，请重新检查更新。",
                pending.version
            )));
        }
        Ok((pending.version.clone(), pending.update.clone()))
    }
}

// ---------------------------------------------------------------------------
// 4. minisign 公钥解析、HTTPS 端点校验、代理校验与脱敏、便携模式检测
// ---------------------------------------------------------------------------

/// 解析后的生效更新配置（仅当具备合法 `minisign` 公钥与至少一个 HTTPS 端点时 `configured = true`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUpdaterConfig {
    pub configured: bool,
    pub pubkey_source: String,
    pub pubkey: Option<String>,
    pub endpoints: Vec<Url>,
}

/// 检测当前宿主是否处于便携模式（统一委托 `crate::portable::detect_runtime_mode`）。
#[must_use]
pub fn is_portable_mode() -> bool {
    portable::detect_runtime_mode() == RuntimeMode::Portable
}

/// 在指定宿主目录中检测便携模式标记 `.chatfolio-portable`（统一委托 `crate::portable::detect_runtime_mode_in_dir`）。
#[must_use]
pub fn is_portable_mode_in_dir(exe_dir: &Path) -> bool {
    portable::detect_runtime_mode_in_dir(Some(exe_dir)) == RuntimeMode::Portable
}

/// 校验 Tauri 更新器 `minisign` 公钥格式：
/// - 拒绝空值、明显占位符（`REPLACE_ME` / `<` / `>` / `PLACEHOLDER` 等）；
/// - 外层必须是合法标准 Base64 编码的 UTF-8 文本；
/// - 解码后的两行文本中第 1 行为 `untrusted comment:`，第 2 行为合法标准 Base64 编码的 42 字节
///   `minisign` 公钥（前 2 字节算法标识为 `Ed` 或 `ED`，后 32 字节公钥不全为零）。
#[must_use]
pub fn is_valid_minisign_pubkey(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('<') || trimmed.contains('>') {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    if PLACEHOLDER_TOKENS.iter().any(|tok| upper.contains(tok)) {
        return false;
    }

    let Some(outer_bytes) = decode_standard_base64(trimmed) else {
        return false;
    };
    let Ok(decoded_text) = std::str::from_utf8(&outer_bytes) else {
        return false;
    };

    let mut lines = decoded_text.lines();
    let Some(comment_line) = lines.next() else {
        return false;
    };
    let Some(key_b64_line) = lines.next() else {
        return false;
    };
    if !comment_line.starts_with("untrusted comment:") {
        return false;
    }
    let comment_upper = comment_line.to_ascii_uppercase();
    if PLACEHOLDER_TOKENS
        .iter()
        .any(|tok| comment_upper.contains(tok))
    {
        return false;
    }

    let Some(key_bytes) = decode_standard_base64(key_b64_line.trim()) else {
        return false;
    };
    if key_bytes.len() != 42 {
        return false;
    }
    let alg = (key_bytes[0], key_bytes[1]);
    if !matches!(alg, (0x45, 0x64 | 0x44)) {
        return false;
    }
    // 拒绝全零 32 字节公钥
    key_bytes[10..42].iter().any(|&b| b != 0)
}

fn decode_standard_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let mut idx = 0_usize;
    while idx < bytes.len() {
        let b0 = bytes[idx];
        let b1 = bytes[idx + 1];
        let b2 = bytes[idx + 2];
        let b3 = bytes[idx + 3];
        let is_last = idx + 4 == bytes.len();

        let v0 = b64_val(b0)?;
        let v1 = b64_val(b1)?;

        match (b2, b3) {
            (b'=', b'=') => {
                if !is_last || (v1 & 0x0f) != 0 {
                    return None;
                }
                out.push((v0 << 2) | (v1 >> 4));
            }
            (c2, b'=') => {
                if !is_last {
                    return None;
                }
                let v2 = b64_val(c2)?;
                if (v2 & 0x03) != 0 {
                    return None;
                }
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
            }
            (b'=', _) => return None,
            (c2, c3) => {
                let v2 = b64_val(c2)?;
                let v3 = b64_val(c3)?;
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
                out.push((v2 << 6) | v3);
            }
        }
        idx += 4;
    }
    Some(out)
}

const fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn parse_https_endpoint(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('<') || trimmed.contains('>') {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    url.host_str().filter(|host| !host.is_empty())?;
    Some(url)
}

/// 按“先 `tauri.conf.json` 的 `plugins.updater`，后编译期 `CHATFOLIO_UPDATER_PUBKEY`”规则解析更新配置。
#[must_use]
pub fn resolve_updater_config_from_parts(
    tauri_plugin_updater_json: Option<&serde_json::Value>,
    compile_env_pubkey: Option<&str>,
    compile_env_endpoints: Option<&str>,
) -> ResolvedUpdaterConfig {
    let config_pubkey = tauri_plugin_updater_json
        .and_then(|val| val.get("pubkey"))
        .and_then(serde_json::Value::as_str);

    let (pubkey, pubkey_source) = match config_pubkey {
        Some(raw) if is_valid_minisign_pubkey(raw) => {
            (Some(raw.trim().to_owned()), "tauri_config".to_owned())
        }
        _ => match compile_env_pubkey {
            Some(raw) if is_valid_minisign_pubkey(raw) => {
                (Some(raw.trim().to_owned()), "compile_env".to_owned())
            }
            _ => (None, "none".to_owned()),
        },
    };

    let mut endpoints: Vec<Url> = tauri_plugin_updater_json
        .and_then(|val| val.get("endpoints"))
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(parse_https_endpoint)
                .collect()
        })
        .unwrap_or_default();

    if endpoints.is_empty()
        && let Some(raw_list) = compile_env_endpoints
    {
        endpoints = raw_list
            .split([',', ';'])
            .filter_map(parse_https_endpoint)
            .collect();
    }

    let configured = pubkey.is_some() && !endpoints.is_empty();

    ResolvedUpdaterConfig {
        configured,
        pubkey_source,
        pubkey,
        endpoints,
    }
}

fn resolve_updater_config_from_app<R: Runtime>(app: &AppHandle<R>) -> ResolvedUpdaterConfig {
    let plugin_json = app.config().plugins.0.get("updater");
    resolve_updater_config_from_parts(
        plugin_json,
        option_env!("CHATFOLIO_UPDATER_PUBKEY"),
        option_env!("CHATFOLIO_UPDATER_ENDPOINTS"),
    )
}

/// 校验代理地址：仅允许 `http` / `https` / `socks5` / `socks5h`，且必须含非空主机名。
///
/// 报错信息绝不回显原始用户名或密码凭据。
pub fn validate_proxy_url(raw: &str) -> Result<Url, AppError> {
    if raw.chars().any(char::is_control) {
        return Err(AppError::updater_invalid_proxy(
            "代理地址包含非法控制字符或换行符。",
            "请检查代理设置并移除换行、制表符或不可见控制字符。",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::updater_invalid_proxy(
            "代理地址不能为空。",
            "如需直连请将代理地址留空；如需代理请填写 http/https/socks5/socks5h 地址。",
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(AppError::updater_invalid_proxy(
            "代理地址包含空白字符。",
            "请检查代理设置并移除多余空格。",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        AppError::updater_invalid_proxy(
            "代理地址格式无效，无法解析为合法 URL。",
            "请使用形如 http://127.0.0.1:7897 或 socks5h://127.0.0.1:1080 的代理地址。",
        )
    })?;

    if !ALLOWED_PROXY_SCHEMES.contains(&parsed.scheme()) {
        return Err(AppError::updater_invalid_proxy(
            format!("不支持的代理协议 `{}`。", parsed.scheme()),
            "仅允许 http、https、socks5 或 socks5h 代理协议。",
        ));
    }

    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(AppError::updater_invalid_proxy(
            "代理地址缺少有效主机名。",
            "请填写包含主机地址与端口的代理 URL（例如 http://127.0.0.1:7897）。",
        ));
    }

    Ok(parsed)
}

/// 对代理地址做严格脱敏，剥离 `username:password@`、路径与查询参数，仅保留 `scheme://host[:port]`。
#[must_use]
pub fn redact_proxy_url(raw: &str) -> Option<String> {
    let parsed = validate_proxy_url(raw).ok()?;
    Some(format_redacted_url(&parsed))
}

fn format_redacted_url(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

/// 清理错误消息中可能携带的代理凭据（`user:pass@` 或明文账号密码），严禁通过 IPC 或事件回传前端。
#[must_use]
pub fn redact_credentials_in_text(text: &str, proxy_url: Option<&Url>) -> String {
    let mut sanitized = text.to_owned();
    if let Some(url) = proxy_url {
        let redacted = format_redacted_url(url);
        let full = url.as_str();
        if !full.is_empty() {
            sanitized = sanitized.replace(full, &redacted);
        }
        let full_no_slash = full.trim_end_matches('/');
        if !full_no_slash.is_empty() {
            sanitized = sanitized.replace(full_no_slash, &redacted);
        }
        if let Some(pwd) = url.password().filter(|p| !p.is_empty()) {
            sanitized = sanitized.replace(pwd, "***");
        }
        if !url.username().is_empty() {
            sanitized = sanitized.replace(url.username(), "***");
        }
    }
    redact_inline_url_userinfo(&sanitized)
}

fn redact_inline_url_userinfo(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0_usize;

    while let Some(rel_sep) = input[cursor..].find("://") {
        let authority_start = cursor + rel_sep + 3;
        result.push_str(&input[cursor..authority_start]);

        let rest = &input[authority_start..];
        let authority_end_rel = rest
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '"' | '\'' | ')'))
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end_rel];

        if let Some(at_pos) = authority.rfind('@') {
            result.push_str("***@");
            result.push_str(&authority[at_pos + 1..]);
        } else {
            result.push_str(authority);
        }

        cursor = authority_start + authority_end_rel;
    }

    result.push_str(&input[cursor..]);
    result
}

fn compute_percent(downloaded: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|&t| t > 0)?;
    let clamped = downloaded.min(total);
    let pct = (u128::from(clamped) * 100) / u128::from(total);
    u8::try_from(pct.min(100)).ok()
}

fn is_signature_error(err: &tauri_plugin_updater::Error) -> bool {
    matches!(
        err,
        tauri_plugin_updater::Error::Minisign(_)
            | tauri_plugin_updater::Error::Base64(_)
            | tauri_plugin_updater::Error::SignatureUtf8(_)
            | tauri_plugin_updater::Error::SignedVersionMismatch { .. }
            | tauri_plugin_updater::Error::MissingSignedVersion
    )
}

/// 将 `tauri_plugin_updater::Error` 分类为脱敏的 `AppError`（严格区分签名失败与网络/下载错误）。
#[must_use]
pub fn classify_updater_error(
    err: &tauri_plugin_updater::Error,
    is_download_stage: bool,
    proxy_url: Option<&Url>,
) -> AppError {
    let detail = redact_credentials_in_text(&err.to_string(), proxy_url);
    if is_signature_error(err) {
        return AppError::updater_signature_invalid(format!(
            "更新包 minisign 签名校验失败: {detail}"
        ));
    }
    if is_download_stage {
        AppError::updater_download_failed(format!("下载或安装更新失败: {detail}"))
    } else {
        AppError::updater_check_failed(format!("检查更新失败: {detail}"))
    }
}

// ---------------------------------------------------------------------------
// 5. 核心服务逻辑与可离线测试辅助入口
// ---------------------------------------------------------------------------

fn load_config_readonly_or_default(paths: &ConfigPaths) -> GlobalConfig {
    let Ok(active_path) = config::resolve_active_config_path_with_paths(paths) else {
        return GlobalConfig::default();
    };
    if active_path.is_file() {
        config::load_global_config_with_paths(paths).unwrap_or_default()
    } else {
        GlobalConfig::default()
    }
}

fn load_config_strict(paths: &ConfigPaths) -> Result<GlobalConfig, AppError> {
    config::load_global_config_with_paths(paths).map_err(|msg| {
        AppError::config_error(
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })
}

fn summarize_proxy_for_status(proxy_url: Option<&str>) -> (bool, Option<String>) {
    let Some(raw) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return (false, None);
    };
    match redact_proxy_url(raw) {
        Some(display) => (true, Some(display)),
        None => (true, Some("代理配置格式无效（已隐藏原始地址）".to_owned())),
    }
}

/// 使用指定配置与上下文构造 [`UpdaterStatusDto`]（不发起任何网络请求，便于离线单测）。
#[must_use]
pub fn build_updater_status_dto(
    current_version: String,
    resolved: &ResolvedUpdaterConfig,
    cfg: &GlobalConfig,
    portable_mode: bool,
    state: &UpdaterState,
) -> UpdaterStatusDto {
    build_updater_status_dto_with_flavor(
        current_version,
        current_build_flavor(),
        resolved,
        cfg,
        portable_mode,
        state,
    )
}

/// 使用显式 `build_flavor` 与上下文构造 [`UpdaterStatusDto`]（不发起任何网络请求，便于离线单测）。
#[must_use]
pub fn build_updater_status_dto_with_flavor(
    current_version: String,
    build_flavor: BuildFlavor,
    resolved: &ResolvedUpdaterConfig,
    cfg: &GlobalConfig,
    portable_mode: bool,
    state: &UpdaterState,
) -> UpdaterStatusDto {
    let (proxy_configured, proxy_display) = summarize_proxy_for_status(cfg.proxy_url.as_deref());
    let pending_version = state.pending_version();
    UpdaterStatusDto {
        current_version,
        build_flavor,
        configured: resolved.configured,
        pubkey_source: resolved.pubkey_source.clone(),
        endpoints_count: resolved.endpoints.len(),
        update_check_enabled: cfg.update_check_enabled,
        proxy_configured,
        proxy_display,
        portable_mode,
        can_auto_install: resolved.configured && !portable_mode,
        has_pending_update: pending_version.is_some(),
        pending_version,
        busy: state.is_busy(),
    }
}

/// 在发起任何网络请求前执行的检查更新预检：
/// - `manual == false && !cfg.update_check_enabled` -> `Ok(Some(disabled))`（零网络）；
/// - `!resolved.configured` -> `Ok(Some(not_configured))`（零网络）；
/// - 否则校验可选 `proxy_url` 后返回 `Ok(None)` 允许继续发起检查。
pub fn preflight_check_update(
    current_version: &str,
    resolved: &ResolvedUpdaterConfig,
    cfg: &GlobalConfig,
    portable_mode: bool,
    manual: bool,
) -> Result<Option<UpdateCheckResultDto>, AppError> {
    if !manual && !cfg.update_check_enabled {
        return Ok(Some(UpdateCheckResultDto {
            status: "disabled".to_owned(),
            current_version: current_version.to_owned(),
            available_version: None,
            pub_date: None,
            notes: None,
            portable_mode,
            can_auto_install: false,
            message: "自动检查更新默认关闭，未发起任何网络请求。".to_owned(),
        }));
    }

    if !resolved.configured {
        return Ok(Some(UpdateCheckResultDto {
            status: "not_configured".to_owned(),
            current_version: current_version.to_owned(),
            available_version: None,
            pub_date: None,
            notes: None,
            portable_mode,
            can_auto_install: false,
            message: "当前构建尚未配置正式发布 minisign 公钥或 HTTPS 更新端点，已安全禁用更新检查（绝不跳过签名验真）。".to_owned(),
        }));
    }

    if let Some(raw_proxy) = cfg
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = validate_proxy_url(raw_proxy)?;
    }

    Ok(None)
}

/// 在下载或安装前执行的强拦截预检：便携模式拦截 > 未配置公钥/端点拦截。
pub fn preflight_install_update(
    resolved: &ResolvedUpdaterConfig,
    portable_mode: bool,
) -> Result<(), AppError> {
    if portable_mode {
        return Err(AppError::updater_portable_unsupported());
    }
    if !resolved.configured {
        return Err(AppError::updater_not_configured(
            "当前构建尚未配置正式发布 minisign 公钥或 HTTPS 更新端点，无法执行签名自更新安装。",
            "仅正式签名的发行版构建支持自动下载与验签安装；当前版本请前往发布页手动下载。",
        ));
    }
    Ok(())
}

fn emit_progress<R: Runtime>(app: &AppHandle<R>, progress: &UpdateProgressDto) {
    let _ = app.emit(UPDATER_PROGRESS_EVENT, progress);
}

/// 获取当前自更新器只读状态汇总（纯本地只读，零网络请求）。
pub fn get_updater_status<R: Runtime>(
    app: &AppHandle<R>,
    state: &UpdaterState,
) -> Result<UpdaterStatusDto, AppError> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        AppError::config_error(msg, "请确认系统 LOCALAPPDATA / USERPROFILE 环境变量正常。")
    })?;
    let cfg = load_config_readonly_or_default(&paths);
    let resolved = resolve_updater_config_from_app(app);
    let portable_mode = is_portable_mode();
    let current_version = app.package_info().version.to_string();
    Ok(build_updater_status_dto(
        current_version,
        &resolved,
        &cfg,
        portable_mode,
        state,
    ))
}

fn parse_optional_proxy(cfg: &GlobalConfig) -> Result<Option<Url>, AppError> {
    match cfg
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Ok(Some(validate_proxy_url(raw)?)),
        None => Ok(None),
    }
}

fn emit_failed_progress<R: Runtime>(
    app: &AppHandle<R>,
    version: Option<String>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    percent: Option<u8>,
    message: String,
) {
    emit_progress(
        app,
        &UpdateProgressDto {
            phase: "failed".to_owned(),
            version,
            downloaded_bytes,
            total_bytes,
            percent,
            message,
        },
    );
}

fn build_configured_updater<R: Runtime>(
    app: &AppHandle<R>,
    pubkey: String,
    endpoints: Vec<Url>,
    proxy: Option<&Url>,
    target_override: Option<&str>,
) -> Result<tauri_plugin_updater::Updater, AppError> {
    let mut builder = app
        .updater_builder()
        .pubkey(pubkey)
        .timeout(Duration::from_secs(UPDATER_CHECK_TIMEOUT_SECS))
        .endpoints(endpoints)
        .map_err(|err| classify_updater_error(&err, false, proxy))?;

    if let Some(target) = target_override {
        builder = builder.target(target);
    }

    if let Some(proxy_url) = proxy {
        builder = builder.proxy(proxy_url.clone());
    }

    builder
        .build()
        .map_err(|err| classify_updater_error(&err, false, proxy))
}

/// 执行更新检查（默认关闭时静默零请求；仅当具备有效 minisign 公钥与 HTTPS 端点时才联网）。
pub async fn check_for_updates<R: Runtime>(
    app: &AppHandle<R>,
    state: &UpdaterState,
    input: &CheckUpdateInput,
) -> Result<UpdateCheckResultDto, AppError> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        AppError::config_error(msg, "请确认系统 LOCALAPPDATA / USERPROFILE 环境变量正常。")
    })?;
    let cfg = load_config_strict(&paths)?;
    let resolved = resolve_updater_config_from_app(app);
    let portable_mode = is_portable_mode();
    let current_version = app.package_info().version.to_string();

    if let Some(early_result) = preflight_check_update(
        &current_version,
        &resolved,
        &cfg,
        portable_mode,
        input.manual,
    )? {
        return Ok(early_result);
    }

    let validated_proxy = parse_optional_proxy(&cfg)?;
    let redacted_proxy = validated_proxy.as_ref().map(format_redacted_url);
    let Some(pubkey) = resolved.pubkey.clone() else {
        return Err(AppError::updater_not_configured(
            "未检测到合法的 minisign 公钥。",
            "请确认正式发布构建已注入有效 minisign 公钥。",
        ));
    };

    let _op_guard = state.begin_operation()?;
    emit_progress(
        app,
        &UpdateProgressDto {
            phase: "checking".to_owned(),
            version: None,
            downloaded_bytes: 0,
            total_bytes: None,
            percent: None,
            message: "正在检查官方签名更新清单...".to_owned(),
        },
    );

    let target_override = current_updater_target_override();
    let updater = build_configured_updater(
        app,
        pubkey,
        resolved.endpoints.clone(),
        validated_proxy.as_ref(),
        target_override.as_deref(),
    )?;

    match updater.check().await {
        Ok(Some(update)) => {
            let available_version = update.version.clone();
            let notes = update.body.clone();
            let pub_date = update.date.map(|dt| dt.to_string());
            state.set_pending(Some(PendingUpdate {
                version: available_version.clone(),
                update,
                checked_proxy: redacted_proxy,
            }));
            let message = if portable_mode {
                format!(
                    "发现新版本 v{available_version}（当前便携模式仅支持只读查看，请手动下载覆盖升级）。"
                )
            } else {
                format!("发现新版本 v{available_version}，可发起签名下载与自动安装。")
            };
            Ok(UpdateCheckResultDto {
                status: "available".to_owned(),
                current_version,
                available_version: Some(available_version),
                pub_date,
                notes,
                portable_mode,
                can_auto_install: !portable_mode,
                message,
            })
        }
        Ok(None) => {
            state.set_pending(None);
            Ok(UpdateCheckResultDto {
                status: "up_to_date".to_owned(),
                current_version: current_version.clone(),
                available_version: None,
                pub_date: None,
                notes: None,
                portable_mode,
                can_auto_install: false,
                message: format!("当前已是最新版本 v{current_version}。"),
            })
        }
        Err(err) => {
            let app_err = classify_updater_error(&err, false, validated_proxy.as_ref());
            emit_failed_progress(app, None, 0, None, None, app_err.message.clone());
            Err(app_err)
        }
    }
}

enum DownloadOutcome {
    Downloaded(Vec<u8>),
    Cancelled,
}

fn spawn_download_task<R: Runtime>(
    app: &AppHandle<R>,
    update: Update,
    target_version: &str,
    shared_downloaded: &Arc<std::sync::atomic::AtomicU64>,
    shared_total: &Arc<std::sync::atomic::AtomicU64>,
) -> tauri::async_runtime::JoinHandle<tauri_plugin_updater::Result<Vec<u8>>> {
    let progress_app = app.clone();
    let progress_version = target_version.to_owned();
    let finish_app = app.clone();
    let finish_version = target_version.to_owned();
    let chunk_downloaded = Arc::clone(shared_downloaded);
    let chunk_total = Arc::clone(shared_total);
    let finish_downloaded = Arc::clone(shared_downloaded);
    let finish_total = Arc::clone(shared_total);

    let mut last_emitted_bytes = 0_u64;
    let mut last_emitted_percent: Option<u8> = Some(0);

    tauri::async_runtime::spawn(async move {
        update
            .download(
                move |chunk_len, content_length| {
                    let added = u64::try_from(chunk_len).unwrap_or(u64::MAX);
                    let total_downloaded = chunk_downloaded
                        .fetch_add(added, Ordering::Relaxed)
                        .saturating_add(added);
                    if let Some(len) = content_length {
                        chunk_total.store(len, Ordering::Relaxed);
                    }
                    let percent = compute_percent(total_downloaded, content_length);
                    let reached_end =
                        content_length.is_some_and(|total| total_downloaded >= total);
                    if reached_end
                        || percent != last_emitted_percent
                        || total_downloaded.saturating_sub(last_emitted_bytes)
                            >= PROGRESS_EMIT_BYTE_STEP
                    {
                        last_emitted_bytes = total_downloaded;
                        last_emitted_percent = percent;
                        emit_progress(
                            &progress_app,
                            &UpdateProgressDto {
                                phase: "downloading".to_owned(),
                                version: Some(progress_version.clone()),
                                downloaded_bytes: total_downloaded,
                                total_bytes: content_length,
                                percent,
                                message: format!("正在下载 v{progress_version} 更新安装包..."),
                            },
                        );
                    }
                },
                move || {
                    let downloaded = finish_downloaded.load(Ordering::Relaxed);
                    let total_raw = finish_total.load(Ordering::Relaxed);
                    let total_opt = (total_raw > 0).then_some(total_raw).or(Some(downloaded));
                    emit_progress(
                        &finish_app,
                        &UpdateProgressDto {
                            phase: "verifying".to_owned(),
                            version: Some(finish_version.clone()),
                            downloaded_bytes: downloaded,
                            total_bytes: total_opt,
                            percent: Some(100),
                            message: "下载完成，正在执行 minisign 数字签名校验...".to_owned(),
                        },
                    );
                },
            )
            .await
    })
}

async fn download_update_bytes_cancellable<R: Runtime>(
    app: &AppHandle<R>,
    state: &UpdaterState,
    cancel_flag: &Arc<AtomicBool>,
    update: Update,
    target_version: &str,
    validated_proxy: Option<&Url>,
) -> Result<DownloadOutcome, AppError> {
    let shared_downloaded = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let shared_total = Arc::new(std::sync::atomic::AtomicU64::new(0));

    let download_task =
        spawn_download_task(app, update, target_version, &shared_downloaded, &shared_total);

    let abort_handle = download_task.inner().abort_handle();
    if cancel_flag.load(Ordering::SeqCst) {
        abort_handle.abort();
    } else {
        state.register_abort(Box::new(move || abort_handle.abort()));
    }

    let join_result = download_task.await;
    state.clear_abort();

    let downloaded = shared_downloaded.load(Ordering::Relaxed);
    let total_raw = shared_total.load(Ordering::Relaxed);
    let total_opt = (total_raw > 0).then_some(total_raw);

    if cancel_flag.load(Ordering::SeqCst) {
        emit_progress(
            app,
            &UpdateProgressDto {
                phase: "cancelled".to_owned(),
                version: Some(target_version.to_owned()),
                downloaded_bytes: downloaded,
                total_bytes: total_opt,
                percent: compute_percent(downloaded, total_opt),
                message: "已按用户请求取消更新下载。".to_owned(),
            },
        );
        return Ok(DownloadOutcome::Cancelled);
    }

    let download_result = match join_result {
        Ok(res) => res,
        Err(err) => {
            let app_err = AppError::updater_download_failed(format!(
                "下载任务意外中止: {}",
                redact_credentials_in_text(&err.to_string(), validated_proxy)
            ));
            emit_failed_progress(
                app,
                Some(target_version.to_owned()),
                downloaded,
                None,
                None,
                app_err.message.clone(),
            );
            return Err(app_err);
        }
    };

    match download_result {
        Ok(data) => Ok(DownloadOutcome::Downloaded(data)),
        Err(err) => {
            let app_err = classify_updater_error(&err, true, validated_proxy);
            emit_failed_progress(
                app,
                Some(target_version.to_owned()),
                downloaded,
                None,
                None,
                app_err.message.clone(),
            );
            Err(app_err)
        }
    }
}

/// 下载并校验 `minisign` 签名后安装已检查到的待安装更新（支持进度推送与协作式取消）。
pub async fn download_and_install_update<R: Runtime>(
    app: &AppHandle<R>,
    state: &UpdaterState,
    input: &InstallUpdateInput,
) -> Result<UpdateInstallResultDto, AppError> {
    let portable_mode = is_portable_mode();
    let resolved = resolve_updater_config_from_app(app);
    preflight_install_update(&resolved, portable_mode)?;

    let paths = config::resolve_config_paths().map_err(|msg| {
        AppError::config_error(msg, "请确认系统 LOCALAPPDATA / USERPROFILE 环境变量正常。")
    })?;
    let cfg = load_config_strict(&paths)?;
    let validated_proxy = parse_optional_proxy(&cfg)?;

    let op_guard = state.begin_operation()?;
    let cancel_flag = Arc::clone(&op_guard.cancel_flag);
    let (target_version, mut update) =
        state.take_matching_pending_clone(input.expected_version.as_deref())?;
    update.proxy.clone_from(&validated_proxy);

    emit_progress(
        app,
        &UpdateProgressDto {
            phase: "downloading".to_owned(),
            version: Some(target_version.clone()),
            downloaded_bytes: 0,
            total_bytes: None,
            percent: Some(0),
            message: format!("正在下载 v{target_version} 更新安装包..."),
        },
    );

    let bytes = match download_update_bytes_cancellable(
        app,
        state,
        &cancel_flag,
        update.clone(),
        &target_version,
        validated_proxy.as_ref(),
    )
    .await?
    {
        DownloadOutcome::Downloaded(data) => data,
        DownloadOutcome::Cancelled => {
            return Ok(UpdateInstallResultDto {
                status: "cancelled".to_owned(),
                installed_version: None,
                restart_recommended: false,
                message: "已取消更新下载，未执行任何安装或文件修改。".to_owned(),
            });
        }
    };

    let total_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    emit_progress(
        app,
        &UpdateProgressDto {
            phase: "installing".to_owned(),
            version: Some(target_version.clone()),
            downloaded_bytes: total_bytes,
            total_bytes: Some(total_bytes),
            percent: Some(100),
            message: format!("minisign 签名验真通过，正在启动 v{target_version} 安装程序..."),
        },
    );

    let install_res = tauri::async_runtime::spawn_blocking(move || update.install(&bytes))
        .await
        .map_err(|err| AppError::internal_task_error(err.to_string()))?;

    match install_res {
        Ok(()) => {
            state.set_pending(None);
            emit_progress(
                app,
                &UpdateProgressDto {
                    phase: "completed".to_owned(),
                    version: Some(target_version.clone()),
                    downloaded_bytes: total_bytes,
                    total_bytes: Some(total_bytes),
                    percent: Some(100),
                    message: format!("已完成 v{target_version} 签名校验与安装。"),
                },
            );
            Ok(UpdateInstallResultDto {
                status: "installed".to_owned(),
                installed_version: Some(target_version),
                restart_recommended: true,
                message: "更新包已通过 minisign 签名校验并完成安装。".to_owned(),
            })
        }
        Err(err) => {
            let app_err = classify_updater_error(&err, true, validated_proxy.as_ref());
            emit_failed_progress(
                app,
                Some(target_version),
                total_bytes,
                Some(total_bytes),
                Some(100),
                app_err.message.clone(),
            );
            Err(app_err)
        }
    }
}

/// 协作式取消正在进行的更新下载；空闲时返回 `false`。
#[must_use]
pub fn cancel_update_download(state: &UpdaterState) -> bool {
    state.cancel()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(val) => panic!("{ctx}: expected Err, got Ok({val:?})"),
            Err(err) => err,
        }
    }

    fn encode_standard_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        let mut i = 0_usize;
        while i < input.len() {
            let b0 = input[i];
            let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
            let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };

            out.push(char::from(TABLE[usize::from(b0 >> 2)]));
            out.push(char::from(TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))]));
            if i + 1 < input.len() {
                out.push(char::from(TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))]));
            } else {
                out.push('=');
            }
            if i + 2 < input.len() {
                out.push(char::from(TABLE[usize::from(b2 & 0x3f)]));
            } else {
                out.push('=');
            }
            i += 3;
        }
        out
    }

    fn make_synthetic_minisign_pubkey(seed_byte: u8) -> String {
        let mut raw_key = [0_u8; 42];
        raw_key[0] = b'E';
        raw_key[1] = b'd';
        for (idx, slot) in raw_key[2..].iter_mut().enumerate() {
            *slot = seed_byte.wrapping_add(u8::try_from(idx).unwrap_or(0)).max(1);
        }
        let inner_b64 = encode_standard_base64(&raw_key);
        let pub_file_text = format!(
            "untrusted comment: minisign public key: 1122334455667788\n{inner_b64}\n"
        );
        encode_standard_base64(pub_file_text.as_bytes())
    }

    #[test]
    fn fallback_empty_plugin_config_deserializes_cleanly() {
        let fallback = fallback_empty_updater_plugin_config();
        let parsed = must_ok(
            serde_json::from_value::<tauri_plugin_updater::Config>(fallback),
            "空回退配置必须可被 tauri-plugin-updater 正常反序列化以保证应用启动不崩溃",
        );
        assert_eq!(parsed.pubkey, "");
        assert_eq!(parsed.endpoints.len(), 0);
    }

    #[test]
    fn validates_minisign_pubkey_and_resolves_priority() {
        let valid_config_key = make_synthetic_minisign_pubkey(0x11);
        let valid_env_key = make_synthetic_minisign_pubkey(0x22);

        assert!(is_valid_minisign_pubkey(&valid_config_key));
        assert!(is_valid_minisign_pubkey(&valid_env_key));

        // 常见空值、占位符与非法格式必须被拒绝
        let invalid_keys = [
            "",
            "   ",
            "REPLACE_ME",
            "<YOUR_MINISIGN_PUBKEY>",
            "not-valid-base64!!!",
            &encode_standard_base64(b"just-a-single-line"),
            &encode_standard_base64(b"wrong header: foo\nAAAA"),
            &encode_standard_base64(
                format!(
                    "untrusted comment: minisign public key\n{}\n",
                    encode_standard_base64(&[0_u8; 42])
                )
                .as_bytes(),
            ),
        ];
        for bad in invalid_keys {
            assert!(
                !is_valid_minisign_pubkey(bad),
                "非法或占位公钥 `{bad}` 必须被拒绝"
            );
        }

        // 1. tauri_config 优先于 compile_env，且仅接受 https 端点
        let plugin_json = serde_json::json!({
            "pubkey": valid_config_key,
            "endpoints": [
                "http://insecure.example.com/latest.json",
                "https://github.com/shixiaogaoya/ChatFolio/releases/latest/download/latest.json"
            ]
        });
        let r1 = resolve_updater_config_from_parts(
            Some(&plugin_json),
            Some(&valid_env_key),
            None,
        );
        assert!(r1.configured);
        assert_eq!(r1.pubkey_source, "tauri_config");
        assert_eq!(r1.pubkey.as_deref(), Some(valid_config_key.as_str()));
        assert_eq!(r1.endpoints.len(), 1);
        assert_eq!(r1.endpoints[0].scheme(), "https");

        // 2. tauri_config 公钥为占位符时，回退到合法 compile_env 公钥并复用 https 端点
        let placeholder_json = serde_json::json!({
            "pubkey": "REPLACE_ME",
            "endpoints": [
                "https://releases.example.com/latest.json"
            ]
        });
        let r2 = resolve_updater_config_from_parts(
            Some(&placeholder_json),
            Some(&valid_env_key),
            None,
        );
        assert!(r2.configured);
        assert_eq!(r2.pubkey_source, "compile_env");
        assert_eq!(r2.pubkey.as_deref(), Some(valid_env_key.as_str()));
        assert_eq!(r2.endpoints.len(), 1);

        // 3. 仅有公钥无端点 -> configured 必须为 false
        let r3 = resolve_updater_config_from_parts(None, Some(&valid_env_key), None);
        assert!(!r3.configured);
        assert_eq!(r3.pubkey_source, "compile_env");
        assert_eq!(r3.endpoints.len(), 0);

        // 4. 两者均缺失 -> configured = false, pubkey_source = "none"
        let r4 = resolve_updater_config_from_parts(None, None, None);
        assert!(!r4.configured);
        assert_eq!(r4.pubkey_source, "none");
        assert!(r4.pubkey.is_none());
    }

    #[test]
    fn disabled_update_check_and_unconfigured_updater_make_zero_network_calls() {
        let valid_key = make_synthetic_minisign_pubkey(0x33);
        let configured = resolve_updater_config_from_parts(
            None,
            Some(&valid_key),
            Some("https://releases.example.com/latest.json"),
        );
        assert!(configured.configured);

        let unconfigured = resolve_updater_config_from_parts(None, None, None);
        assert!(!unconfigured.configured);

        let default_cfg = GlobalConfig::default();
        assert!(!default_cfg.update_check_enabled);

        // 1. 默认关闭 + 自动静默检查 (manual=false) -> 直接返回 disabled
        let auto_disabled = must_ok(
            preflight_check_update("0.1.0", &configured, &default_cfg, false, false),
            "默认关闭时自动检查必须零网络返回 disabled",
        );
        let Some(res_disabled) = auto_disabled else {
            panic!("预期提前返回 disabled");
        };
        assert_eq!(res_disabled.status, "disabled");
        assert!(!res_disabled.can_auto_install);

        // 2. 手动检查 (manual=true) 且未配置公钥/端点 -> 返回 not_configured
        let manual_unconfigured = must_ok(
            preflight_check_update("0.1.0", &unconfigured, &default_cfg, false, true),
            "未配置时手动检查必须返回 not_configured",
        );
        let Some(res_unconfigured) = manual_unconfigured else {
            panic!("预期提前返回 not_configured");
        };
        assert_eq!(res_unconfigured.status, "not_configured");
        assert!(!res_unconfigured.can_auto_install);

        // 3. 未配置时尝试安装 -> 返回 UPDATER_NOT_CONFIGURED
        let install_err = must_err(
            preflight_install_update(&unconfigured, false),
            "未配置时安装必须返回 UPDATER_NOT_CONFIGURED",
        );
        assert_eq!(install_err.code, "UPDATER_NOT_CONFIGURED");
    }

    #[test]
    fn proxy_validation_and_credential_redaction_never_leak_secrets() {
        let valid_cases = [
            ("http://127.0.0.1:7897", "http://127.0.0.1:7897"),
            (
                "http://alice:SuperSecretPass!@127.0.0.1:7897/path?token=xyz",
                "http://127.0.0.1:7897",
            ),
            (
                "https://bob:TopSecret123@proxy.example.com:8443",
                "https://proxy.example.com:8443",
            ),
            ("socks5://127.0.0.1:1080", "socks5://127.0.0.1:1080"),
            (
                "socks5h://user:my_secret_pwd@[::1]:1080",
                "socks5h://[::1]:1080",
            ),
        ];

        for (raw, expected_redacted) in valid_cases {
            let parsed = must_ok(validate_proxy_url(raw), &format!("合法代理 `{raw}` 应通过"));
            let display = redact_proxy_url(raw);
            assert_eq!(display.as_deref(), Some(expected_redacted));
            assert!(
                !expected_redacted.contains("SuperSecretPass")
                    && !expected_redacted.contains("TopSecret123")
                    && !expected_redacted.contains("my_secret_pwd")
            );

            // 验证错误文本脱敏不会泄露凭据
            let raw_err = format!("proxy connect error for {raw}: connection refused");
            let sanitized = redact_credentials_in_text(&raw_err, Some(&parsed));
            assert!(!sanitized.contains("SuperSecretPass"));
            assert!(!sanitized.contains("TopSecret123"));
            assert!(!sanitized.contains("my_secret_pwd"));
            assert!(!sanitized.contains("alice:"));
            assert!(!sanitized.contains("bob:"));
        }

        // 非法协议 / 缺失主机 / 控制字符均应拒绝且不回显密码
        let invalid_cases = [
            "",
            "ftp://user:LeakedPass999@127.0.0.1:21",
            "file:///C:/Windows/System32",
            "http://:7897",
            "socks4://127.0.0.1:1080",
            "http://user:LeakedPass999@127.0.0.1:7897\n",
            "not a url",
        ];
        for bad in invalid_cases {
            let err = must_err(validate_proxy_url(bad), &format!("非法代理 `{bad}` 必须拒绝"));
            assert_eq!(err.code, "UPDATER_INVALID_PROXY");
            assert!(
                !err.message.contains("LeakedPass999") && !err.hint.contains("LeakedPass999"),
                "代理报错严禁泄露凭据明文"
            );
        }
    }

    #[test]
    fn portable_mode_detects_regular_marker_rejects_symlink_and_blocks_install() {
        let temp = must_ok(TempDir::new(), "创建便携模式测试目录");
        let exe_dir = temp.path().join("app");
        must_ok(fs::create_dir_all(&exe_dir), "创建宿主目录");

        assert!(!is_portable_mode_in_dir(&exe_dir));

        // 同名目录不是合法便携标记
        let marker = exe_dir.join(PORTABLE_MARKER_FILE);
        must_ok(fs::create_dir_all(&marker), "创建同名占位目录");
        assert!(!is_portable_mode_in_dir(&exe_dir));
        must_ok(fs::remove_dir(&marker), "移除同名占位目录");

        // 符号链接不是合法便携标记
        let real_outside = temp.path().join("outside_marker.txt");
        must_ok(fs::write(&real_outside, b"portable"), "写入外部文件");
        #[cfg(windows)]
        let symlink_ok = std::os::windows::fs::symlink_file(&real_outside, &marker).is_ok();
        #[cfg(unix)]
        let symlink_ok = std::os::unix::fs::symlink(&real_outside, &marker).is_ok();
        if symlink_ok {
            assert!(
                !is_portable_mode_in_dir(&exe_dir),
                "符号链接 .chatfolio-portable 必须被拒绝"
            );
            must_ok(fs::remove_file(&marker), "清理符号链接标记");
        }

        // 常规文件 .chatfolio-portable 生效
        must_ok(fs::write(&marker, b""), "写入便携标记文件");
        assert!(is_portable_mode_in_dir(&exe_dir));

        // 便携模式下 can_auto_install 为 false，安装预检返回 UPDATER_PORTABLE_UNSUPPORTED
        let valid_key = make_synthetic_minisign_pubkey(0x44);
        let configured = resolve_updater_config_from_parts(
            None,
            Some(&valid_key),
            Some("https://releases.example.com/latest.json"),
        );
        let state = UpdaterState::default();
        let status = build_updater_status_dto(
            "0.1.0".to_owned(),
            &configured,
            &GlobalConfig::default(),
            true,
            &state,
        );
        assert!(status.configured);
        assert!(status.portable_mode);
        assert!(!status.can_auto_install);

        let err = must_err(
            preflight_install_update(&configured, true),
            "便携模式必须拦截自动安装",
        );
        assert_eq!(err.code, "UPDATER_PORTABLE_UNSUPPORTED");

        // 位于微信源目录内的 .chatfolio-portable 标记必须同样被拒绝
        let wechat_dir = temp.path().join("xwechat_files").join("acct_demo");
        must_ok(fs::create_dir_all(&wechat_dir), "创建微信源目录");
        must_ok(
            fs::write(wechat_dir.join(PORTABLE_MARKER_FILE), b""),
            "写入微信目录内标记",
        );
        assert!(
            !is_portable_mode_in_dir(&wechat_dir),
            "微信源目录内的便携标记必须被拒绝"
        );
    }

    #[test]
    fn updater_state_enforces_single_flight_lock_and_cancellation() {
        let state = UpdaterState::default();
        assert!(!state.is_busy());
        assert!(!state.cancel(), "空闲状态下 cancel 应返回 false");

        let guard = must_ok(state.begin_operation(), "首次获取操作锁应成功");
        assert!(state.is_busy());

        // 重入必须返回 UPDATER_BUSY
        let busy_err = must_err(state.begin_operation(), "并发重入必须返回 UPDATER_BUSY");
        assert_eq!(busy_err.code, "UPDATER_BUSY");

        let aborted = Arc::new(AtomicBool::new(false));
        let aborted_clone = Arc::clone(&aborted);
        state.register_abort(Box::new(move || {
            aborted_clone.store(true, Ordering::SeqCst);
        }));

        assert!(state.cancel(), "运行中 cancel 应返回 true");
        assert!(guard.cancel_flag.load(Ordering::SeqCst));
        assert!(aborted.load(Ordering::SeqCst), "cancel 必须触发注册的中止回调");

        drop(guard);
        assert!(!state.is_busy(), "RAII 守卫析构后 busy 必须归位");
        assert!(!state.cancel());
    }

    #[test]
    fn classifies_signature_errors_distinctly_from_network_errors() {
        let proxy = must_ok(
            validate_proxy_url("http://alice:SecretProxyPwd@127.0.0.1:7897"),
            "解析代理",
        );

        let sig_err = tauri_plugin_updater::Error::SignedVersionMismatch {
            signed: "0.1.0".to_owned(),
            announced: "0.2.0".to_owned(),
        };
        let mapped_sig = classify_updater_error(&sig_err, true, Some(&proxy));
        assert_eq!(mapped_sig.code, "UPDATER_SIGNATURE_INVALID");

        let missing_ver = tauri_plugin_updater::Error::MissingSignedVersion;
        let mapped_missing = classify_updater_error(&missing_ver, true, Some(&proxy));
        assert_eq!(mapped_missing.code, "UPDATER_SIGNATURE_INVALID");

        let net_err = tauri_plugin_updater::Error::Network(
            "failed via http://alice:SecretProxyPwd@127.0.0.1:7897".to_owned(),
        );
        let mapped_check = classify_updater_error(&net_err, false, Some(&proxy));
        assert_eq!(mapped_check.code, "UPDATER_CHECK_FAILED");
        assert!(!mapped_check.message.contains("SecretProxyPwd"));
        assert!(!mapped_check.message.contains("alice"));

        let mapped_dl = classify_updater_error(&net_err, true, Some(&proxy));
        assert_eq!(mapped_dl.code, "UPDATER_DOWNLOAD_FAILED");
        assert!(!mapped_dl.message.contains("SecretProxyPwd"));
        assert!(!mapped_dl.message.contains("alice"));
    }

    #[test]
    fn compute_percent_handles_bounds_safely() {
        assert_eq!(compute_percent(0, None), None);
        assert_eq!(compute_percent(100, Some(0)), None);
        assert_eq!(compute_percent(0, Some(1000)), Some(0));
        assert_eq!(compute_percent(500, Some(1000)), Some(50));
        assert_eq!(compute_percent(1500, Some(1000)), Some(100));
    }

    #[test]
    fn build_flavor_parses_serializes_and_maps_updater_target_cleanly() {
        assert_eq!(parse_build_flavor(None), BuildFlavor::Full);
        assert_eq!(parse_build_flavor(Some("")), BuildFlavor::Full);
        assert_eq!(parse_build_flavor(Some("full")), BuildFlavor::Full);
        assert_eq!(parse_build_flavor(Some("unknown")), BuildFlavor::Full);
        assert_eq!(parse_build_flavor(Some("lite")), BuildFlavor::Lite);
        assert_eq!(parse_build_flavor(Some(" LITE \n")), BuildFlavor::Lite);

        assert_eq!(
            must_ok(serde_json::to_string(&BuildFlavor::Full), "serialize full"),
            "\"full\""
        );
        assert_eq!(
            must_ok(serde_json::to_string(&BuildFlavor::Lite), "serialize lite"),
            "\"lite\""
        );

        assert_eq!(
            updater_target_for_flavor(BuildFlavor::Full, "windows", "x86_64"),
            None
        );
        assert_eq!(
            updater_target_for_flavor(BuildFlavor::Lite, "windows", "x86_64").as_deref(),
            Some("windows-x86_64-lite")
        );
        assert_eq!(
            updater_target_for_flavor(BuildFlavor::Lite, "macos", "x86").as_deref(),
            Some("darwin-i686-lite")
        );
        assert_eq!(updater_target_for_flavor(BuildFlavor::Lite, "", "x86_64"), None);

        let valid_key = make_synthetic_minisign_pubkey(0x55);
        let configured = resolve_updater_config_from_parts(
            None,
            Some(&valid_key),
            Some("https://releases.example.com/latest.json"),
        );
        let state = UpdaterState::default();
        let dto = build_updater_status_dto_with_flavor(
            "0.4.0".to_owned(),
            BuildFlavor::Lite,
            &configured,
            &GlobalConfig::default(),
            false,
            &state,
        );
        assert_eq!(dto.build_flavor, BuildFlavor::Lite);
        let dto_json = must_ok(serde_json::to_value(&dto), "serialize UpdaterStatusDto");
        assert_eq!(dto_json["build_flavor"], "lite");
    }
}
