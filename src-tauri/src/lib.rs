//! `MemoTrace` Tauri v2 桌面宿主核心入口。

pub mod commands;
pub mod config;

/// 启动 `MemoTrace` Tauri 桌面应用并注册 IPC 命令。
pub fn run() {
    let builder = tauri::Builder::default().invoke_handler(tauri::generate_handler![
        commands::get_app_shell_status,
        commands::get_default_workspace_dir,
        commands::load_global_config,
        commands::save_global_config,
    ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("MemoTrace Tauri 宿主启动失败: {err}");
        std::process::exit(1);
    }
}
