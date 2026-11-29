//! Tauri v2 IPC 命令定义与 M0 核心底座状态汇总。

use serde::Serialize;

use memotrace_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use memotrace_core_db::{MAX_FORWARD_DEPTH, ZSTD_MAGIC};
use memotrace_core_export::ExportFormat;
use memotrace_core_key::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, MIN_PROCESS_READ_ACCESS,
};
use memotrace_core_media::{
    SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE, V2_HEADER_PREFIX,
    WXAM_HEADER_PREFIX,
};

use crate::config::{self, GlobalConfig};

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

/// 校验并原子持久化 `GlobalConfig`。
#[tauri::command]
pub fn save_global_config(config: GlobalConfig) -> Result<GlobalConfig, String> {
    config::save_global_config(config)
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
