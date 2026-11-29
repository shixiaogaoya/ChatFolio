//! `MemoTrace` Tauri v2 桌面宿主核心入口。

pub mod commands;
pub mod config;
pub mod setup;

/// 启动 `MemoTrace` Tauri 桌面应用并注册 IPC 命令。
pub fn run() {
    let builder = tauri::Builder::default()
        .manage(commands::ActiveScanState::default())
        .invoke_handler(tauri::generate_handler![
            commands::get_app_shell_status,
            commands::get_default_workspace_dir,
            commands::load_global_config,
            commands::save_global_config,
            commands::discover_setup_accounts,
            commands::list_external_providers,
            commands::scan_account_key,
            commands::cancel_account_key_scan,
            commands::pick_directory,
            commands::import_manual_key,
            commands::run_external_key_provider,
            commands::inspect_account_vault,
            commands::run_initial_decrypt,
            commands::switch_active_account,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("MemoTrace Tauri 宿主启动失败: {err}");
        std::process::exit(1);
    }
}
