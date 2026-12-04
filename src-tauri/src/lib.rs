//! `ChatFolio` Tauri v2 桌面宿主核心入口。

pub mod ai_analysis;
pub mod analytics;
pub mod commands;
pub mod config;
pub mod error;
pub mod export;
pub mod ffmpeg;
pub mod fts;
pub mod live_sync;
pub mod portable;
pub mod setup;
pub mod sync;
pub mod updater;
pub mod viewer;
mod win32_titlebar;

/// 启动 `ChatFolio` Tauri 桌面应用并注册 IPC 命令。
#[allow(clippy::too_many_lines)]
pub fn run() {
    use tauri::Manager as _;

    let viewer_state = viewer::ViewerState::default();
    let stream_viewer_state = viewer_state.clone();
    let fts_state = fts::FtsState::default();
    let live_sync_manager = live_sync::LiveSyncManager::default();

    let setup_viewer = viewer_state.clone();
    let setup_fts = fts_state.clone();
    let setup_live_sync = live_sync_manager.clone();

    let builder = tauri::Builder::default()
        .plugin(updater::build_updater_plugin())
        .register_uri_scheme_protocol("chatfolio-media", move |_ctx, request| {
            viewer::handle_video_protocol_request(&stream_viewer_state, &request)
        })
        .manage(commands::ActiveScanState::default())
        .manage(viewer_state)
        .manage(fts_state)
        .manage(live_sync_manager)
        .manage(export::ExportState::default())
        .manage(updater::UpdaterState::default())
        .manage(ai_analysis::AiAnalysisState::default())
        .setup(move |app| {
            if let Some(main_win) = app.get_webview_window("main") {
                let cfg = config::load_global_config().unwrap_or_default();
                let resolved_dark = win32_titlebar::resolve_initial_dark(&main_win, cfg.theme);
                win32_titlebar::apply_window_titlebar_theme(
                    &main_win,
                    cfg.theme,
                    cfg.theme_preset,
                    resolved_dark,
                );
            }
            setup_live_sync.start_with_app(app.handle().clone(), setup_viewer, setup_fts);
            Ok(())
        })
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
            commands::get_key_rules_diagnostics,
            commands::import_plaintext_db_dir,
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
            commands::save_cached_media_as,
            commands::resolve_viewer_video,
            commands::resolve_viewer_attachment,
            commands::reveal_viewer_attachment,
            commands::open_viewer_attachment,
            commands::save_viewer_attachment_as,
            commands::get_fts_status,
            commands::sync_fts_index,
            commands::cancel_fts_index,
            commands::search_fts_messages,
            commands::get_session_messages_around,
            commands::get_chat_stats,
            commands::get_annual_report,
            commands::export_annual_report_html,
            commands::get_sync_overview,
            commands::run_incremental_sync,
            commands::get_live_sync_status,
            commands::set_live_sync_enabled,
            commands::trigger_live_sync_now,
            commands::get_media_cache_stats,
            commands::clean_media_cache,
            commands::list_exportable_accounts,
            commands::list_export_account_sessions,
            commands::run_html_export,
            commands::run_markdown_export,
            commands::run_json_export,
            commands::run_office_export,
            commands::preview_ai_corpus,
            commands::run_ai_corpus_export,
            commands::cancel_export,
            commands::get_updater_status,
            commands::check_for_updates,
            commands::download_and_install_update,
            commands::cancel_update_download,
            commands::get_ai_analysis_config,
            commands::save_ai_analysis_config,
            commands::test_ai_connection,
            commands::prepare_ai_analysis_preview,
            commands::run_ai_analysis,
            commands::cancel_ai_analysis,
            commands::get_ai_model_catalog,
            commands::refresh_ai_model_catalog,
            commands::export_ai_analysis_html,
            commands::save_ai_analysis_html_as,
            commands::open_ai_analysis_report,
            commands::sync_window_theme,
        ]);

    match builder.build(tauri::generate_context!()) {
        Ok(app) => {
            app.run(|app_handle, event| {
                if matches!(event, tauri::RunEvent::Exit) {
                    app_handle.state::<live_sync::LiveSyncManager>().shutdown();
                }
            });
        }
        Err(err) => {
            eprintln!("ChatFolio Tauri 宿主启动失败: {err}");
            std::process::exit(1);
        }
    }
}
