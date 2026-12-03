//! 全局配置模型（`config.json`）、`bootstrap.json` 指针管理与原子持久化。

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// 当前 `GlobalConfig` 与 `bootstrap.json` 的结构版本。
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

const APP_DIR_NAME: &str = "ChatFolio";
const DEFAULT_WORKSPACE_DIR_NAME: &str = "workspace";
const CONFIG_FILE_NAME: &str = "config.json";
const BOOTSTRAP_FILE_NAME: &str = "bootstrap.json";

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static CONFIG_IO_LOCK: Mutex<()> = Mutex::new(());

const fn default_true() -> bool {
    true
}

/// 界面主题偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    System,
    #[default]
    Light,
    Dark,
}

/// 界面配色预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreset {
    #[default]
    #[serde(alias = "anthropic", alias = "claude")]
    Warm,
    Neutral,
    Sage,
    Slate,
}

/// 界面字体偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontPreference {
    #[default]
    Auto,
    Sans,
    Serif,
}

/// 界面圆角偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RadiusPreference {
    #[default]
    Auto,
    None,
    Sm,
    Md,
    Lg,
}

/// 界面密度偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DensityPreference {
    Compact,
    #[default]
    Default,
    Comfortable,
}

/// 持久化在 `<workspace_dir>/config.json` 中的全局配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub schema_version: u32,
    #[serde(default = "String::new")]
    pub workspace_dir: String,
    pub active_account_id: Option<String>,
    pub update_check_enabled: bool,
    pub proxy_url: Option<String>,
    pub theme: ThemePreference,
    #[serde(default)]
    pub theme_preset: ThemePreset,
    #[serde(default)]
    pub font_family: FontPreference,
    #[serde(default)]
    pub ui_radius: RadiusPreference,
    #[serde(default)]
    pub ui_density: DensityPreference,
    #[serde(default)]
    pub ffmpeg_path: Option<String>,
    #[serde(default = "default_true")]
    pub live_sync_enabled: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        let default_workspace = resolve_config_paths()
            .map(|paths| paths.default_workspace_dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            workspace_dir: default_workspace,
            active_account_id: None,
            update_check_enabled: false,
            proxy_url: None,
            theme: ThemePreference::Light,
            theme_preset: ThemePreset::Warm,
            font_family: FontPreference::Auto,
            ui_radius: RadiusPreference::Auto,
            ui_density: DensityPreference::Default,
            ffmpeg_path: None,
            live_sync_enabled: true,
        }
    }
}

/// 位于 `<app_local_data>\ChatFolio\bootstrap.json` 的工作目录指针。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BootstrapPointer {
    schema_version: u32,
    workspace_dir: String,
}

/// 解析后的应用数据目录与默认工作目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub app_data_dir: PathBuf,
    pub default_workspace_dir: PathBuf,
}

impl ConfigPaths {
    /// 返回 `bootstrap.json` 指针文件路径。
    #[must_use]
    pub fn bootstrap_file(&self) -> PathBuf {
        self.app_data_dir.join(BOOTSTRAP_FILE_NAME)
    }
}

/// 解析默认应用数据目录与默认工作目录：
/// - 若当前宿主处于便携模式（可执行文件同目录存在常规文件 `.chatfolio-portable`），
///   隔离返回 `<exe_dir>/data` 与 `<exe_dir>/workspace`，绝不触碰 `%LOCALAPPDATA%`；
/// - 否则 Windows 优先使用 `%LOCALAPPDATA%\ChatFolio\workspace`，缺失时回退至
///   `%USERPROFILE%\AppData\Local\ChatFolio\workspace`。
pub fn resolve_config_paths() -> Result<ConfigPaths, String> {
    let exe_dir = crate::ffmpeg::current_exe_dir();
    resolve_config_paths_for_exe_dir(exe_dir.as_deref())
}

/// 基于显式宿主目录解析应用数据目录与默认工作目录（便于离线单元测试隔离宿主目录）。
pub fn resolve_config_paths_for_exe_dir(exe_dir: Option<&Path>) -> Result<ConfigPaths, String> {
    if let Some(dir) = exe_dir
        && crate::portable::detect_runtime_mode_in_dir(Some(dir))
            == crate::portable::RuntimeMode::Portable
    {
        return crate::portable::resolve_portable_paths(dir);
    }

    let local_app_data = resolve_local_app_data_base()?;
    let app_data_dir = local_app_data.join(APP_DIR_NAME);
    let default_workspace_dir = app_data_dir.join(DEFAULT_WORKSPACE_DIR_NAME);
    Ok(ConfigPaths {
        app_data_dir,
        default_workspace_dir,
    })
}

fn resolve_local_app_data_base() -> Result<PathBuf, String> {
    if let Some(local) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(local));
    }
    if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(profile).join("AppData").join("Local"));
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join(".local").join("share"));
    }
    Err("无法解析 LOCALAPPDATA 或 USERPROFILE 环境变量，无法确定默认工作目录".to_owned())
}

/// 返回当前系统的默认工作目录字符串。
pub fn get_default_workspace_dir() -> Result<String, String> {
    let paths = resolve_config_paths()?;
    Ok(paths.default_workspace_dir.to_string_lossy().into_owned())
}

/// 返回当前生效的 `config.json` 完整路径（读取 `bootstrap.json` 指针，不修改磁盘）。
pub fn resolve_active_config_path() -> Result<PathBuf, String> {
    let paths = resolve_config_paths()?;
    resolve_active_config_path_with_paths(&paths)
}

/// 使用指定 [`ConfigPaths`] 解析当前生效的 `config.json` 路径。
pub fn resolve_active_config_path_with_paths(paths: &ConfigPaths) -> Result<PathBuf, String> {
    let workspace_dir = resolve_active_workspace_dir(paths)?;
    Ok(workspace_dir.join(CONFIG_FILE_NAME))
}

/// 从当前生效的工作目录加载 `GlobalConfig`；首次启动尚无配置时生成并原子落盘默认配置。
pub fn load_global_config() -> Result<GlobalConfig, String> {
    let paths = resolve_config_paths()?;
    load_global_config_with_paths(&paths)
}

/// 使用指定 [`ConfigPaths`] 加载 `GlobalConfig`。
pub fn load_global_config_with_paths(paths: &ConfigPaths) -> Result<GlobalConfig, String> {
    let _io_guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    load_global_config_with_paths_locked(paths)
}

fn load_global_config_with_paths_locked(paths: &ConfigPaths) -> Result<GlobalConfig, String> {
    let workspace_dir = resolve_active_workspace_dir(paths)?;
    let config_path = workspace_dir.join(CONFIG_FILE_NAME);

    if config_path.exists() {
        let raw = fs::read_to_string(&config_path)
            .map_err(|err| format!("读取配置文件失败 ({}): {err}", config_path.display()))?;
        let mut config: GlobalConfig = serde_json::from_str(&raw)
            .map_err(|err| format!("配置文件 JSON 解析失败 ({}): {err}", config_path.display()))?;

        if config.schema_version == 0 {
            config.schema_version = CURRENT_SCHEMA_VERSION;
        } else if config.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(format!(
                "不支持的配置 schema_version: {}（仅支持 {CURRENT_SCHEMA_VERSION}）",
                config.schema_version
            ));
        }

        if config.workspace_dir.trim().is_empty() {
            config.workspace_dir = workspace_dir.to_string_lossy().into_owned();
        } else {
            let normalized = validate_and_normalize_workspace_dir(&config.workspace_dir)?;
            config.workspace_dir = normalized.to_string_lossy().into_owned();
        }
        config.active_account_id = normalize_optional_text(config.active_account_id);
        config.proxy_url = normalize_optional_text(config.proxy_url);
        config.ffmpeg_path = validate_and_normalize_optional_ffmpeg_path(config.ffmpeg_path)?;
        return Ok(config);
    }

    let initial = GlobalConfig {
        schema_version: CURRENT_SCHEMA_VERSION,
        workspace_dir: workspace_dir.to_string_lossy().into_owned(),
        active_account_id: None,
        update_check_enabled: false,
        proxy_url: None,
        theme: ThemePreference::Light,
        theme_preset: ThemePreset::Warm,
        font_family: FontPreference::Auto,
        ui_radius: RadiusPreference::Auto,
        ui_density: DensityPreference::Default,
        ffmpeg_path: None,
        live_sync_enabled: true,
    };
    save_global_config_with_paths_locked(paths, initial)
}

/// 校验并原子保存 `GlobalConfig` 到 `<workspace_dir>/config.json`，并同步更新 `bootstrap.json`。
pub fn save_global_config(config: GlobalConfig) -> Result<GlobalConfig, String> {
    let paths = resolve_config_paths()?;
    save_global_config_with_paths(&paths, config)
}

/// 使用指定 [`ConfigPaths`] 校验并原子保存 `GlobalConfig`。
pub fn save_global_config_with_paths(
    paths: &ConfigPaths,
    config: GlobalConfig,
) -> Result<GlobalConfig, String> {
    let _io_guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    save_global_config_with_paths_locked(paths, config)
}

/// 在模块级配置写锁内原子读改写 `GlobalConfig.active_account_id`，避免与并发主题/设置保存互相覆写。
pub(crate) fn update_active_account_id_with_paths(
    paths: &ConfigPaths,
    account_id: Option<String>,
) -> Result<GlobalConfig, String> {
    let _io_guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut cfg = load_global_config_with_paths_locked(paths)?;
    cfg.active_account_id = account_id;
    save_global_config_with_paths_locked(paths, cfg)
}

/// 在模块级配置写锁内原子读改写 `GlobalConfig.live_sync_enabled`，避免与并发设置保存互相覆写。
pub(crate) fn update_live_sync_enabled_with_paths(
    paths: &ConfigPaths,
    enabled: bool,
) -> Result<GlobalConfig, String> {
    let _io_guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut cfg = load_global_config_with_paths_locked(paths)?;
    cfg.live_sync_enabled = enabled;
    save_global_config_with_paths_locked(paths, cfg)
}

fn save_global_config_with_paths_locked(
    paths: &ConfigPaths,
    mut config: GlobalConfig,
) -> Result<GlobalConfig, String> {
    if config.schema_version == 0 {
        config.schema_version = CURRENT_SCHEMA_VERSION;
    } else if config.schema_version != CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "不支持的配置 schema_version: {}（仅支持 {CURRENT_SCHEMA_VERSION}）",
            config.schema_version
        ));
    }

    let normalized_workspace = validate_and_normalize_workspace_dir(&config.workspace_dir)?;
    if normalized_workspace.exists() && !normalized_workspace.is_dir() {
        return Err(format!(
            "工作目录路径已存在且不是目录: {}",
            normalized_workspace.display()
        ));
    }

    config.workspace_dir = normalized_workspace.to_string_lossy().into_owned();
    config.active_account_id = normalize_optional_text(config.active_account_id);
    config.proxy_url = normalize_optional_text(config.proxy_url);
    if let Some(ref proxy) = config.proxy_url {
        crate::updater::validate_proxy_url(proxy).map_err(|err| err.message)?;
    }
    config.ffmpeg_path = validate_and_normalize_optional_ffmpeg_path(config.ffmpeg_path)?;

    let config_path = normalized_workspace.join(CONFIG_FILE_NAME);
    atomic_write_json(&config_path, &config)?;

    let pointer = BootstrapPointer {
        schema_version: CURRENT_SCHEMA_VERSION,
        workspace_dir: config.workspace_dir.clone(),
    };
    atomic_write_json(&paths.bootstrap_file(), &pointer)?;

    Ok(config)
}

fn resolve_active_workspace_dir(paths: &ConfigPaths) -> Result<PathBuf, String> {
    let bootstrap_path = paths.bootstrap_file();
    if bootstrap_path.exists() {
        let raw = fs::read_to_string(&bootstrap_path)
            .map_err(|err| format!("读取工作区指针失败 ({}): {err}", bootstrap_path.display()))?;
        let pointer: BootstrapPointer = serde_json::from_str(&raw).map_err(|err| {
            format!(
                "工作区指针 bootstrap.json 解析失败 ({}): {err}",
                bootstrap_path.display()
            )
        })?;
        if pointer.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(format!(
                "不支持的 bootstrap.json schema_version: {}",
                pointer.schema_version
            ));
        }
        return validate_and_normalize_workspace_dir(&pointer.workspace_dir);
    }

    let default_str = paths.default_workspace_dir.to_string_lossy();
    validate_and_normalize_workspace_dir(&default_str)
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

/// 校验并规范化可选本机 `ffmpeg_path`：
/// - `None` 或空白字符串归一化为 `Ok(None)`；
/// - 非空值必须为绝对路径、不含 NUL 字节，且不得指向或落入 `xwechat_files` / `db_storage` 路径段（含规范化祖先）；
/// - 若目标路径已存在且为目录则拒绝（目标文件不存在时仍允许保存，运行期自动降级为 `FallbackThumbnail`）。
pub fn validate_and_normalize_ffmpeg_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("本机 ffmpeg_path 不能为空".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("本机 ffmpeg_path 包含非法空字符".to_owned());
    }

    let candidate = Path::new(trimmed);
    if !candidate.is_absolute() {
        return Err(format!("本机 ffmpeg_path 必须为绝对路径，拒绝相对路径: {trimmed}"));
    }

    let normalized = validate_path_outside_wechat_source(candidate, "本机 ffmpeg_path")?;

    if normalized.is_dir() {
        return Err(format!(
            "本机 ffmpeg_path 必须指向可执行文件而非目录: {}",
            normalized.display()
        ));
    }

    Ok(normalized)
}

fn validate_and_normalize_optional_ffmpeg_path(
    value: Option<String>,
) -> Result<Option<String>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if raw.contains('\0') {
        return Err("本机 ffmpeg_path 包含非法空字符".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = validate_and_normalize_ffmpeg_path(trimmed)?;
    Ok(Some(normalized.to_string_lossy().into_owned()))
}

/// 校验并规范化工作目录路径：
/// - 拒绝空路径、含 NUL 字节路径、相对路径（含盘符相对路径）；
/// - 拒绝任何指向或落入 `xwechat_files` / `db_storage` 路径段内的目录（含符号链接/目录联接目标）。
pub fn validate_and_normalize_workspace_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("工作目录路径不能为空".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("工作目录路径包含非法空字符".to_owned());
    }

    let candidate = Path::new(trimmed);
    if !candidate.is_absolute() {
        return Err(format!("工作目录必须为绝对路径，拒绝相对路径: {trimmed}"));
    }

    let normalized = normalize_lexical_path(candidate)?;
    ensure_not_wechat_source_path_labeled(&normalized, "工作目录")?;
    ensure_canonical_ancestor_not_wechat_source_labeled(&normalized, "工作目录")?;

    Ok(normalized)
}

fn strip_verbatim_for_lexical_parse(path: &Path) -> Result<PathBuf, String> {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\.\") {
        return Err(format!("拒绝 Win32 设备命名空间路径: {}", path.display()));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    Ok(path.to_path_buf())
}

fn normalize_lexical_path(path: &Path) -> Result<PathBuf, String> {
    let clean_input = strip_verbatim_for_lexical_parse(path)?;
    let mut normalized = PathBuf::new();
    let mut normal_depth: usize = 0;

    for component in clean_input.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth == 0 {
                    return Err(format!(
                        "工作目录路径包含越界父级跳转 `..`: {}",
                        path.display()
                    ));
                }
                normalized.pop();
                normal_depth = normal_depth.saturating_sub(1);
            }
            Component::Normal(seg) => {
                if seg == ".." {
                    return Err(format!(
                        "工作目录路径包含越界父级跳转 `..`: {}",
                        path.display()
                    ));
                }
                normalized.push(seg);
                normal_depth = normal_depth.saturating_add(1);
            }
        }
    }

    Ok(normalized)
}

/// 校验给定路径及其词法规范化路径、已存在规范化祖先均不落入微信源数据目录（`xwechat_files` / `db_storage`）。
pub(crate) fn validate_path_outside_wechat_source(
    path: &Path,
    field_label: &str,
) -> Result<PathBuf, String> {
    ensure_not_wechat_source_path_labeled(path, field_label)?;
    let normalized = normalize_lexical_path(path)?;
    ensure_not_wechat_source_path_labeled(&normalized, field_label)?;
    ensure_canonical_ancestor_not_wechat_source_labeled(&normalized, field_label)?;
    Ok(normalized)
}

fn is_forbidden_wechat_segment(segment: &str) -> bool {
    segment.eq_ignore_ascii_case("xwechat_files") || segment.eq_ignore_ascii_case("db_storage")
}

pub(crate) fn ensure_not_wechat_source_path_labeled(
    path: &Path,
    field_label: &str,
) -> Result<(), String> {
    for component in path.components() {
        if let Component::Normal(seg) = component {
            let seg_str = seg.to_string_lossy();
            if is_forbidden_wechat_segment(&seg_str) {
                return Err(format!(
                    "红线拦截：{field_label}禁止指向或落入微信源数据目录 `{seg_str}` ({})",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn ensure_canonical_ancestor_not_wechat_source_labeled(
    path: &Path,
    field_label: &str,
) -> Result<(), String> {
    let mut probe = Some(path);
    while let Some(current) = probe {
        if current.exists() {
            if let Ok(canonical) = fs::canonicalize(current) {
                ensure_not_wechat_source_path_labeled(&canonical, field_label)?;
            }
            break;
        }
        probe = current.parent();
    }
    Ok(())
}

fn atomic_write_json<T: Serialize>(target: &Path, value: &T) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| format!("序列化 JSON 失败 ({}): {err}", target.display()))?;
    bytes.push(b'\n');
    atomic_write_bytes(target, &bytes)
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = target.parent() else {
        return Err(format!("无效的目标文件路径: {}", target.display()));
    };
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建目录失败 ({}): {err}", parent.display()))?;

    let file_name = target
        .file_name()
        .map_or_else(|| "config".to_owned(), |name| name.to_string_lossy().into_owned());

    let pid = std::process::id();
    let mut created = None;
    for _ in 0..16 {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp_path) {
            Ok(file) => {
                created = Some((tmp_path, file));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(format!("创建排他临时文件失败 ({}): {err}", tmp_path.display()));
            }
        }
    }

    let Some((tmp_path, mut file)) = created else {
        return Err(format!("创建排他临时文件重试次数耗尽 ({})", target.display()));
    };

    let write_result = (|| -> Result<(), String> {
        file.write_all(bytes)
            .map_err(|err| format!("写入临时文件失败 ({}): {err}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|err| format!("刷盘同步失败 ({}): {err}", tmp_path.display()))?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "原子替换配置文件失败 ({} -> {}): {err}",
            tmp_path.display(),
            target.display()
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn must_ok<T, E: core::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(value) => value,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn must_err<T: core::fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(value) => panic!("{ctx}: expected Err, got Ok({value:?})"),
            Err(err) => err,
        }
    }

    fn test_paths(temp: &TempDir) -> ConfigPaths {
        let app_data_dir = temp.path().join("ChatFolio");
        let default_workspace_dir = app_data_dir.join("workspace");
        ConfigPaths {
            app_data_dir,
            default_workspace_dir,
        }
    }

    #[test]
    fn first_load_generates_default_config_and_bootstrap() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);

        let loaded = must_ok(load_global_config_with_paths(&paths), "load default config");
        assert_eq!(loaded.schema_version, 1);
        assert_eq!(
            loaded.workspace_dir,
            paths.default_workspace_dir.to_string_lossy()
        );
        assert_eq!(loaded.active_account_id, None);
        assert!(!loaded.update_check_enabled);
        assert_eq!(loaded.proxy_url, None);
        assert_eq!(loaded.theme, ThemePreference::Light);
        assert_eq!(loaded.theme_preset, ThemePreset::Warm);
        assert_eq!(loaded.ffmpeg_path, None);
        assert!(loaded.live_sync_enabled);

        assert!(paths.default_workspace_dir.join("config.json").is_file());
        assert!(paths.bootstrap_file().is_file());
    }

    #[test]
    fn save_and_load_roundtrip_preserves_fields() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);
        let initial = must_ok(load_global_config_with_paths(&paths), "load initial");
        let ffmpeg_bin = temp.path().join("tools").join("ffmpeg.exe");

        let updated = GlobalConfig {
            schema_version: 1,
            workspace_dir: initial.workspace_dir,
            active_account_id: Some("  acct_demo_01 ".to_owned()),
            update_check_enabled: true,
            proxy_url: Some(" http://127.0.0.1:7897 ".to_owned()),
            theme: ThemePreference::Dark,
            theme_preset: ThemePreset::Sage,
            font_family: FontPreference::Serif,
            ui_radius: RadiusPreference::Lg,
            ui_density: DensityPreference::Compact,
            ffmpeg_path: Some(format!(" {} ", ffmpeg_bin.display())),
            live_sync_enabled: false,
        };

        let saved = must_ok(save_global_config_with_paths(&paths, updated), "save config");
        assert_eq!(saved.active_account_id.as_deref(), Some("acct_demo_01"));
        assert!(saved.update_check_enabled);
        assert_eq!(saved.proxy_url.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(saved.theme, ThemePreference::Dark);
        assert_eq!(saved.theme_preset, ThemePreset::Sage);
        assert_eq!(saved.font_family, FontPreference::Serif);
        assert_eq!(saved.ui_radius, RadiusPreference::Lg);
        assert_eq!(saved.ui_density, DensityPreference::Compact);
        assert_eq!(
            saved.ffmpeg_path.as_deref(),
            Some(ffmpeg_bin.to_string_lossy().as_ref())
        );
        assert!(!saved.live_sync_enabled);

        let reloaded = must_ok(load_global_config_with_paths(&paths), "reload config");
        assert_eq!(reloaded, saved);
    }

    #[test]
    fn switching_workspace_updates_bootstrap_and_writes_new_config() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);
        let _ = must_ok(load_global_config_with_paths(&paths), "init default");

        let new_workspace = temp.path().join("custom-workspace");
        let switched = GlobalConfig {
            schema_version: 1,
            workspace_dir: new_workspace.to_string_lossy().into_owned(),
            active_account_id: Some("acct_alpha".to_owned()),
            update_check_enabled: false,
            proxy_url: Some("   ".to_owned()),
            theme: ThemePreference::Light,
            ffmpeg_path: Some("   ".to_owned()),
            ..GlobalConfig::default()
        };

        let saved = must_ok(
            save_global_config_with_paths(&paths, switched),
            "switch workspace",
        );
        assert_eq!(saved.proxy_url, None);
        assert_eq!(saved.ffmpeg_path, None);
        assert!(new_workspace.join("config.json").is_file());

        let active_cfg_path = must_ok(
            resolve_active_config_path_with_paths(&paths),
            "resolve active config path",
        );
        assert_eq!(active_cfg_path, new_workspace.join("config.json"));

        let reloaded = must_ok(
            load_global_config_with_paths(&paths),
            "load from switched workspace",
        );
        assert_eq!(reloaded.theme, ThemePreference::Light);
        assert_eq!(reloaded.active_account_id.as_deref(), Some("acct_alpha"));
        assert_eq!(
            reloaded.workspace_dir,
            new_workspace.to_string_lossy().as_ref()
        );
    }

    #[test]
    fn rejects_empty_relative_and_wechat_source_paths() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);

        let invalid_cases = [
            "",
            "   ",
            "relative/workspace",
            "./workspace",
            r"C:\Users\demo\Documents\xwechat_files",
            r"C:\Users\demo\Documents\xwechat_files\all_users\workspace",
            r"D:\WeChatData\XWeChat_Files\cache",
            r"D:\WeChatData\db_storage",
            r"D:\WeChatData\acct_demo\DB_Storage\nested",
            r"D:\safe\..\xwechat_files\sub",
            r"D:\safe\..\db_storage\sub",
            r"C:drive_relative_path",
        ];

        for raw in invalid_cases {
            let candidate = GlobalConfig {
                workspace_dir: raw.to_owned(),
                ..GlobalConfig::default()
            };
            let err = must_err(
                save_global_config_with_paths(&paths, candidate),
                "invalid workspace_dir must be rejected",
            );
            assert_ne!(err, "");
        }

        let direct_sub = temp.path().join("xwechat_files").join("workspace");
        assert!(
            validate_and_normalize_workspace_dir(&direct_sub.to_string_lossy()).is_err(),
            "direct xwechat_files subdir must be rejected"
        );
    }

    #[test]
    fn partial_config_json_uses_serde_defaults() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);

        must_ok(
            fs::create_dir_all(&paths.default_workspace_dir),
            "mkdir workspace",
        );
        let config_path = paths.default_workspace_dir.join("config.json");
        must_ok(
            fs::write(&config_path, r#"{"theme": "dark"}"#),
            "write partial config",
        );

        let loaded = must_ok(load_global_config_with_paths(&paths), "load partial config");
        assert_eq!(loaded.schema_version, 1);
        assert_eq!(
            loaded.workspace_dir,
            paths.default_workspace_dir.to_string_lossy()
        );
        assert_eq!(loaded.theme, ThemePreference::Dark);
        assert_eq!(loaded.theme_preset, ThemePreset::Warm);
        assert_eq!(loaded.font_family, FontPreference::Auto);
        assert_eq!(loaded.ui_radius, RadiusPreference::Auto);
        assert_eq!(loaded.ui_density, DensityPreference::Default);
        assert!(!loaded.update_check_enabled);
        assert_eq!(loaded.active_account_id, None);
        assert_eq!(loaded.proxy_url, None);
        assert!(loaded.live_sync_enabled);
    }

    #[test]
    fn malformed_config_and_bootstrap_json_return_explicit_errors_without_overwriting() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);

        must_ok(
            fs::create_dir_all(&paths.default_workspace_dir),
            "mkdir workspace",
        );
        let config_path = paths.default_workspace_dir.join("config.json");
        let broken_json = "{ not valid json";
        must_ok(
            fs::write(&config_path, broken_json),
            "write malformed config",
        );

        let err = must_err(
            load_global_config_with_paths(&paths),
            "malformed config must fail",
        );
        assert!(err.contains("JSON"));
        let on_disk = must_ok(fs::read_to_string(&config_path), "read back malformed config");
        assert_eq!(on_disk, broken_json);

        // 修复 config.json 后再损坏 bootstrap.json，也应显式报错且不覆盖
        must_ok(fs::remove_file(&config_path), "remove broken config");
        must_ok(fs::create_dir_all(&paths.app_data_dir), "mkdir app data");
        must_ok(
            fs::write(paths.bootstrap_file(), "{ broken bootstrap"),
            "write broken bootstrap",
        );

        let bootstrap_err = must_err(
            load_global_config_with_paths(&paths),
            "malformed bootstrap must fail",
        );
        assert!(bootstrap_err.contains("bootstrap.json"));
    }

    #[test]
    fn atomic_write_failure_preserves_existing_file() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let target_dir = temp.path().join("occupied_as_dir");
        must_ok(fs::create_dir_all(&target_dir), "create blocking directory");

        // 目录占位导致 rename 失败时，临时文件应被清理且不遗留垃圾文件
        let err = must_err(
            atomic_write_bytes(&target_dir, b"{\"schema_version\":1}"),
            "rename over directory must fail",
        );
        assert_ne!(err, "");

        let leftovers: Vec<_> = must_ok(fs::read_dir(temp.path()), "list temp dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "temp file should be cleaned up");
    }

    #[test]
    fn legacy_config_without_ffmpeg_path_loads_cleanly_and_validates_ffmpeg_paths() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);
        must_ok(
            fs::create_dir_all(&paths.default_workspace_dir),
            "mkdir workspace",
        );

        let legacy_json = serde_json::json!({
            "schema_version": 1,
            "workspace_dir": paths.default_workspace_dir.to_string_lossy(),
            "active_account_id": "wxid_synthetic_legacy",
            "update_check_enabled": false,
            "proxy_url": null,
            "theme": "light"
        });
        must_ok(
            fs::write(
                paths.default_workspace_dir.join("config.json"),
                legacy_json.to_string(),
            ),
            "write legacy config.json",
        );

        let loaded = must_ok(load_global_config_with_paths(&paths), "load legacy config");
        assert_eq!(loaded.active_account_id.as_deref(), Some("wxid_synthetic_legacy"));
        assert_eq!(loaded.theme, ThemePreference::Light);
        assert_eq!(loaded.ffmpeg_path, None);

        // 非法 ffmpeg_path：相对路径、含 NUL、指向微信源目录段、指向既有目录
        let existing_dir = temp.path().join("existing_dir");
        must_ok(fs::create_dir_all(&existing_dir), "mkdir existing dir");
        let invalid_ffmpeg = [
            "ffmpeg.exe".to_owned(),
            "./tools/ffmpeg.exe".to_owned(),
            r"C:tools\ffmpeg.exe".to_owned(),
            "C:\\tools\\ff\0mpeg.exe".to_owned(),
            r"C:\Users\demo\Documents\xwechat_files\ffmpeg.exe".to_owned(),
            r"D:\WeChat\acct\db_storage\ffmpeg.exe".to_owned(),
            r"D:\safe\..\xwechat_files\ffmpeg.exe".to_owned(),
            r"D:\xwechat_files\..\tools\ffmpeg.exe".to_owned(),
            existing_dir.to_string_lossy().into_owned(),
        ];

        for bad in invalid_ffmpeg {
            let mut candidate = loaded.clone();
            candidate.ffmpeg_path = Some(bad.clone());
            let err = must_err(
                save_global_config_with_paths(&paths, candidate),
                &format!("invalid ffmpeg_path `{bad}` must be rejected"),
            );
            assert_ne!(err, "");
        }

        // 合法绝对路径（即使磁盘上暂不存在也允许保存，由运行期降级为 FallbackThumbnail）
        let valid_bin = temp.path().join("bin").join("ffmpeg.exe");
        let mut ok_cfg = loaded;
        ok_cfg.ffmpeg_path = Some(valid_bin.to_string_lossy().into_owned());
        let saved = must_ok(
            save_global_config_with_paths(&paths, ok_cfg),
            "save valid ffmpeg_path",
        );
        assert_eq!(
            saved.ffmpeg_path.as_deref(),
            Some(valid_bin.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn portable_marker_isolates_config_paths_from_local_app_data() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let portable_exe_dir = temp.path().join("ChatFolio_Portable");
        must_ok(fs::create_dir_all(&portable_exe_dir), "create portable dir");

        // 无 .chatfolio-portable 标记时保持原系统默认路径（不指向程序目录）
        let installed_paths = must_ok(
            resolve_config_paths_for_exe_dir(Some(&portable_exe_dir)),
            "resolve installed config paths",
        );
        assert_ne!(installed_paths.app_data_dir, portable_exe_dir.join("data"));
        assert_ne!(
            installed_paths.default_workspace_dir,
            portable_exe_dir.join("workspace")
        );

        // 写入常规文件 .chatfolio-portable 后，数据与工作区完全隔离在程序同级目录
        must_ok(
            fs::write(
                portable_exe_dir.join(crate::portable::PORTABLE_MARKER_FILE),
                b"",
            ),
            "write portable marker",
        );
        let portable_paths = must_ok(
            resolve_config_paths_for_exe_dir(Some(&portable_exe_dir)),
            "resolve portable config paths",
        );
        assert_eq!(portable_paths.app_data_dir, portable_exe_dir.join("data"));
        assert_eq!(
            portable_paths.default_workspace_dir,
            portable_exe_dir.join("workspace")
        );

        // 首次加载便携配置：bootstrap.json 落盘至 <exe_dir>/data，config.json 落盘至 <exe_dir>/workspace
        let loaded = must_ok(
            load_global_config_with_paths(&portable_paths),
            "load portable global config",
        );
        assert_eq!(
            loaded.workspace_dir,
            portable_exe_dir.join("workspace").to_string_lossy()
        );
        assert!(portable_exe_dir.join("data").join("bootstrap.json").is_file());
        assert!(
            portable_exe_dir
                .join("workspace")
                .join("config.json")
                .is_file()
        );
    }

    #[test]
    fn rejects_invalid_proxy_url_and_verbatim_parent_dir_and_serializes_active_account_updates() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);
        let initial = must_ok(load_global_config_with_paths(&paths), "init default");

        // 1. 非法 proxy_url 不可写入 config.json
        let bad_proxy_cfg = GlobalConfig {
            proxy_url: Some("http://[invalid".to_owned()),
            ..initial.clone()
        };
        let err = must_err(
            save_global_config_with_paths(&paths, bad_proxy_cfg),
            "invalid proxy_url must be rejected",
        );
        assert_ne!(err, "");

        // 2. Windows verbatim 路径夹带 '..' 逃逸至 xwechat_files 必须被拦截
        let verbatim_escape = GlobalConfig {
            workspace_dir: r"\\?\C:\safe\..\xwechat_files\sub".to_owned(),
            ..initial
        };
        let err_verbatim = must_err(
            save_global_config_with_paths(&paths, verbatim_escape),
            "verbatim parent traversal into xwechat_files must be rejected",
        );
        assert_ne!(err_verbatim, "");

        // 3. 原子更新 active_account_id 不覆盖其他已保存字段
        let mut with_proxy = must_ok(load_global_config_with_paths(&paths), "reload");
        with_proxy.proxy_url = Some("http://127.0.0.1:7897".to_owned());
        with_proxy.theme = ThemePreference::Dark;
        must_ok(
            save_global_config_with_paths(&paths, with_proxy),
            "save proxy and dark theme",
        );

        let updated = must_ok(
            update_active_account_id_with_paths(&paths, Some("wxid_atomic_01".to_owned())),
            "atomic active_account_id update",
        );
        assert_eq!(updated.active_account_id.as_deref(), Some("wxid_atomic_01"));
        assert_eq!(updated.proxy_url.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(updated.theme, ThemePreference::Dark);

        // 4. 在尚无 config.json 的全新目录上直接调用 update_active_account_id_with_paths 不发生自死锁
        let fresh_temp = must_ok(TempDir::new(), "create fresh temp dir");
        let fresh_paths = test_paths(&fresh_temp);
        let created = must_ok(
            update_active_account_id_with_paths(&fresh_paths, Some("wxid_fresh_01".to_owned())),
            "update active_account_id before config.json exists must not deadlock",
        );
        assert_eq!(created.active_account_id.as_deref(), Some("wxid_fresh_01"));
        assert!(fresh_paths.default_workspace_dir.join("config.json").is_file());
    }

    #[test]
    fn legacy_config_missing_live_sync_enabled_defaults_to_true_and_roundtrips_false() {
        let temp = must_ok(TempDir::new(), "create temp dir");
        let paths = test_paths(&temp);
        must_ok(
            fs::create_dir_all(&paths.default_workspace_dir),
            "mkdir workspace",
        );

        let legacy_json = serde_json::json!({
            "schema_version": 1,
            "workspace_dir": paths.default_workspace_dir.to_string_lossy(),
            "active_account_id": "wxid_synthetic_live_cfg",
            "update_check_enabled": false,
            "proxy_url": null,
            "theme": "light",
            "theme_preset": "warm",
            "font_family": "auto",
            "ui_radius": "auto",
            "ui_density": "default",
            "ffmpeg_path": null
        });
        must_ok(
            fs::write(
                paths.default_workspace_dir.join("config.json"),
                legacy_json.to_string(),
            ),
            "write legacy config without live_sync_enabled",
        );

        let loaded = must_ok(load_global_config_with_paths(&paths), "load legacy config");
        assert!(loaded.live_sync_enabled);
        assert_eq!(
            loaded.active_account_id.as_deref(),
            Some("wxid_synthetic_live_cfg")
        );

        let toggled_off = must_ok(
            update_live_sync_enabled_with_paths(&paths, false),
            "persist live_sync_enabled=false",
        );
        assert!(!toggled_off.live_sync_enabled);
        assert_eq!(
            toggled_off.active_account_id.as_deref(),
            Some("wxid_synthetic_live_cfg")
        );

        let reloaded = must_ok(load_global_config_with_paths(&paths), "reload config");
        assert!(!reloaded.live_sync_enabled);

        let toggled_on = must_ok(
            update_live_sync_enabled_with_paths(&paths, true),
            "persist live_sync_enabled=true",
        );
        assert!(toggled_on.live_sync_enabled);
    }
}
