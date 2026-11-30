//! `ChatFolio` Tauri v2 桌面宿主核心入口。

pub mod commands;
pub mod config;
pub mod error;
pub mod export;
pub mod ffmpeg;
pub mod fts;
pub mod portable;
pub mod setup;
pub mod sync;
pub mod updater;
pub mod viewer;

/// 启动 `ChatFolio` Tauri 桌面应用并注册 IPC 命令。
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(updater::build_updater_plugin())
        .manage(commands::ActiveScanState::default())
        .manage(viewer::ViewerState::default())
        .manage(fts::FtsState::default())
        .manage(export::ExportState::default())
        .manage(updater::UpdaterState::default())
        .invoke_handler(tauri::generate_handler![
            commands::get_app_shell_status,
            commands::get_default_workspace_dir,
            commands::get_default_export_dir,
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
            commands::get_viewer_account_context,
            commands::list_viewer_sessions,
            commands::get_session_messages,
            commands::get_viewer_contact,
            commands::get_attachment_metadata,
            commands::get_contact_avatar,
            commands::get_account_self_avatar,
            commands::resolve_viewer_image,
            commands::resolve_viewer_voice,
            commands::read_cached_media,
            commands::get_fts_status,
            commands::sync_fts_index,
            commands::cancel_fts_index,
            commands::search_fts_messages,
            commands::get_session_messages_around,
            commands::get_sync_overview,
            commands::run_incremental_sync,
            commands::get_media_cache_stats,
            commands::clean_media_cache,
            commands::list_exportable_accounts,
            commands::list_export_account_sessions,
            commands::run_html_export,
            commands::run_markdown_export,
            commands::run_json_export,
            commands::cancel_export,
            commands::get_updater_status,
            commands::check_for_updates,
            commands::download_and_install_update,
            commands::cancel_update_download,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("ChatFolio Tauri 宿主启动失败: {err}");
        std::process::exit(1);
    }
}
