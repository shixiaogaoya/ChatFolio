//! 桌面端纯离线聊天统计查询与年度报告生成服务（持 `ViewerState` 只读守卫，支持密码库与明文直导账号）。

use std::path::PathBuf;

use chatfolio_core_db::{
    AnnualReportData, AnnualReportMode, AnnualReportQuery, ChatStatsQuery, ChatStatsReport,
    compute_annual_report, compute_chat_stats,
};
use chatfolio_core_export::{AnnualReportHtmlRequest, HtmlThemeDefault, export_annual_report_html as core_export_annual_html};
use serde::{Deserialize, Serialize};

use crate::config::ConfigPaths;
use crate::error::AppError;
use crate::export;
use crate::viewer::{self, ViewerState};

/// 前端调用 `get_chat_stats` 的查询参数（全部字段可选并具安全默认值）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChatStatsQueryInput {
    pub account_id: Option<String>,
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub include_folded_groups: bool,
    pub top_contacts_limit: Option<usize>,
    pub top_words_limit: Option<usize>,
}

/// 前端调用 `get_annual_report` 的查询参数。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AnnualReportQueryInput {
    pub account_id: Option<String>,
    pub year: Option<i32>,
    pub peer_session_id: Option<String>,
    pub include_folded_groups: bool,
}

/// 前端调用 `export_annual_report_html` 的导出参数。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ExportAnnualReportHtmlInput {
    pub account_id: Option<String>,
    pub year: Option<i32>,
    pub peer_session_id: Option<String>,
    pub include_folded_groups: bool,
    pub output_dir: String,
    pub theme_default: HtmlThemeDefault,
}

/// 桌面端年度报告离线 HTML 导出响应摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnnualReportExportReportDto {
    pub output_dir: String,
    pub html_path: String,
    pub year: i32,
    pub mode: AnnualReportMode,
    pub total_messages: u64,
    pub byte_len: u64,
}

/// 解析目标账号（自动获取 `ViewerState` 只读守卫）并执行纯离线统计查询。
pub fn get_chat_stats(
    viewer_state: &ViewerState,
    input: Option<ChatStatsQueryInput>,
) -> Result<ChatStatsReport, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_chat_stats_with_paths(&paths, viewer_state, input.unwrap_or_default())
}

pub(crate) fn get_chat_stats_with_paths(
    paths: &ConfigPaths,
    viewer_state: &ViewerState,
    input: ChatStatsQueryInput,
) -> Result<ChatStatsReport, AppError> {
    let resolved = viewer::resolve_active_account_and_db_with_paths(
        paths,
        viewer_state,
        input.account_id.as_deref(),
        false,
    )?;

    let query = ChatStatsQuery {
        session_ids: input.session_ids,
        start_timestamp: input.start_timestamp,
        end_timestamp: input.end_timestamp,
        include_folded_groups: input.include_folded_groups,
        top_contacts_limit: input.top_contacts_limit,
        top_words_limit: input.top_words_limit,
    };

    Ok(compute_chat_stats(&resolved.db, &query, None)?)
}

/// 解析目标账号（自动获取 `ViewerState` 只读守卫）并计算个人/双人年度报告。
pub fn get_annual_report(
    viewer_state: &ViewerState,
    input: Option<AnnualReportQueryInput>,
) -> Result<AnnualReportData, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    get_annual_report_with_paths(&paths, viewer_state, input.unwrap_or_default())
}

pub(crate) fn get_annual_report_with_paths(
    paths: &ConfigPaths,
    viewer_state: &ViewerState,
    input: AnnualReportQueryInput,
) -> Result<AnnualReportData, AppError> {
    let resolved = viewer::resolve_active_account_and_db_with_paths(
        paths,
        viewer_state,
        input.account_id.as_deref(),
        false,
    )?;

    let query = AnnualReportQuery {
        year: input.year,
        peer_session_id: input.peer_session_id,
        include_folded_groups: input.include_folded_groups,
    };

    Ok(compute_annual_report(&resolved.db, &query, None)?)
}

/// 解析目标账号并导出单文件 `file://` 纯离线年度报告分享页。
pub fn export_annual_report_html(
    viewer_state: &ViewerState,
    input: ExportAnnualReportHtmlInput,
) -> Result<AnnualReportExportReportDto, AppError> {
    let paths = viewer::resolve_paths_or_err()?;
    export_annual_report_html_with_paths(&paths, viewer_state, input)
}

pub(crate) fn export_annual_report_html_with_paths(
    paths: &ConfigPaths,
    viewer_state: &ViewerState,
    input: ExportAnnualReportHtmlInput,
) -> Result<AnnualReportExportReportDto, AppError> {
    let resolved = viewer::resolve_active_account_and_db_with_paths(
        paths,
        viewer_state,
        input.account_id.as_deref(),
        false,
    )?;

    let mut protected_dirs: Vec<PathBuf> = vec![
        resolved.db.binding().decrypted_db_dir.clone(),
        paths.bootstrap_file(),
    ];
    if let Ok(global_cfg) = crate::config::load_global_config_with_paths(paths) {
        let ws = PathBuf::from(&global_cfg.workspace_dir);
        if !ws.as_os_str().is_empty() {
            protected_dirs.push(ws.join("accounts"));
            protected_dirs.push(ws.join("config.json"));
            protected_dirs.push(ws.join("providers"));
        }
    }
    if let Some(src) = &resolved.db.binding().source_account_dir
        && !src.as_os_str().is_empty()
    {
        protected_dirs.push(src.clone());
    }
    let validated_dir = export::validate_host_output_dir(&input.output_dir, &protected_dirs)?;

    let query = AnnualReportQuery {
        year: input.year,
        peer_session_id: input.peer_session_id,
        include_folded_groups: input.include_folded_groups,
    };
    let report = compute_annual_report(&resolved.db, &query, None)?;
    let exported = core_export_annual_html(&AnnualReportHtmlRequest {
        report,
        output_dir: validated_dir,
        protected_dirs,
        theme_default: input.theme_default,
    })?;

    Ok(AnnualReportExportReportDto {
        output_dir: exported.output_dir.to_string_lossy().into_owned(),
        html_path: exported.html_path.to_string_lossy().into_owned(),
        year: exported.year,
        mode: exported.mode,
        total_messages: exported.total_messages,
        byte_len: exported.byte_len,
    })
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;
    use std::fs;

    use chatfolio_core_db::synthetic::generate_synthetic_account;
    use tempfile::TempDir;

    use super::*;
    use crate::config;

    fn must_ok<T, E: Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn setup_plaintext_stats_workspace(tmp: &TempDir) -> (ConfigPaths, String, String) {
        let seed_dir = tmp.path().join("seed");
        let synth = must_ok(generate_synthetic_account(&seed_dir), "生成合成账号");
        let ws_dir = tmp.path().join("workspace");
        let dest_db_dir = ws_dir.join("accounts").join(&synth.account_id).join("db");
        must_ok(fs::create_dir_all(&dest_db_dir), "创建工作区 db 目录");
        for entry in must_ok(fs::read_dir(&synth.decrypted_db_dir), "列举合成 db").flatten() {
            let path = entry.path();
            if path.is_file()
                && let Some(name) = path.file_name()
            {
                must_ok(fs::copy(&path, dest_db_dir.join(name)), "复制合成 db");
            }
        }
        // 写入明文直导标记使其无需 vault.dpapi 即可打开
        must_ok(
            fs::write(
                ws_dir
                    .join("accounts")
                    .join(&synth.account_id)
                    .join("plaintext_import.json"),
                r#"{"schema_version":1,"account_id":"wxid_synthetic_self_0001","wxid":"wxid_synthetic_self_0001","imported_at_unix":1764316800,"copied_files":["contact.db","session.db","message_0.db"],"core_tables_verified":["contact","SessionTable"]}"#,
            ),
            "写入明文导入元数据",
        );

        let paths = ConfigPaths {
            app_data_dir: tmp.path().join("app_data"),
            default_workspace_dir: ws_dir.clone(),
        };
        let mut cfg = must_ok(config::load_global_config_with_paths(&paths), "初始化配置");
        cfg.workspace_dir = ws_dir.to_string_lossy().into_owned();
        cfg.active_account_id = Some(synth.account_id.clone());
        let _ = must_ok(config::save_global_config_with_paths(&paths, cfg), "保存配置");

        (paths, synth.account_id, synth.direct_session_id)
    }

    #[test]
    fn get_chat_stats_reads_account_and_enforces_write_guard_exclusivity() {
        let tmp = must_ok(TempDir::new(), "创建统计 IPC 测试目录");
        let (paths, account_id, direct_id) = setup_plaintext_stats_workspace(&tmp);
        let viewer_state = ViewerState::default();

        let full = must_ok(
            get_chat_stats_with_paths(&paths, &viewer_state, ChatStatsQueryInput::default()),
            "查询全账号统计",
        );
        assert_eq!(full.account_id, account_id);
        assert!(full.overview.total_messages >= 10);
        assert_eq!(full.heatmap_24x7.len(), 7);

        let single = must_ok(
            get_chat_stats_with_paths(
                &paths,
                &viewer_state,
                ChatStatsQueryInput {
                    account_id: Some(account_id.clone()),
                    session_ids: Some(vec![direct_id]),
                    ..ChatStatsQueryInput::default()
                },
            ),
            "按单会话筛选统计",
        );
        assert_eq!(single.overview.active_sessions, 1);
        assert!(single.overview.total_messages < full.overview.total_messages);

        let write_guard = must_ok(viewer_state.acquire_write_guard(&account_id), "模拟同步写锁");
        let Err(busy_err) = get_chat_stats_with_paths(
            &paths,
            &viewer_state,
            ChatStatsQueryInput {
                account_id: Some(account_id.clone()),
                ..ChatStatsQueryInput::default()
            },
        ) else {
            panic!("写守卫活跃时统计查询应返回 ACCOUNT_BUSY");
        };
        assert_eq!(busy_err.code, "ACCOUNT_BUSY");
        drop(write_guard);

        // 年度报告查询与导出 + 路径冲突拦截
        let annual_duo = must_ok(
            get_annual_report_with_paths(
                &paths,
                &viewer_state,
                AnnualReportQueryInput {
                    account_id: Some(account_id.clone()),
                    year: Some(2025),
                    peer_session_id: None,
                    include_folded_groups: false,
                },
            ),
            "查询年度报告",
        );
        assert_eq!(annual_duo.year, 2025);
        assert!(annual_duo.total_messages >= 10);

        let safe_out = tmp.path().join("annual_html_out");
        let exported = must_ok(
            export_annual_report_html_with_paths(
                &paths,
                &viewer_state,
                ExportAnnualReportHtmlInput {
                    account_id: Some(account_id.clone()),
                    year: Some(2025),
                    peer_session_id: None,
                    include_folded_groups: false,
                    output_dir: safe_out.to_string_lossy().into_owned(),
                    theme_default: HtmlThemeDefault::System,
                },
            ),
            "导出年度报告静态 HTML",
        );
        assert!(PathBuf::from(&exported.html_path).is_file());

        let db_overlap = paths
            .default_workspace_dir
            .join("accounts")
            .join(&account_id)
            .join("db");
        let Err(overlap_err) = export_annual_report_html_with_paths(
            &paths,
            &viewer_state,
            ExportAnnualReportHtmlInput {
                account_id: Some(account_id),
                year: Some(2025),
                peer_session_id: None,
                include_folded_groups: false,
                output_dir: db_overlap.to_string_lossy().into_owned(),
                theme_default: HtmlThemeDefault::System,
            },
        ) else {
            panic!("重叠输出目录应被红线拦截");
        };
        assert_eq!(overlap_err.code, "EXPORT_CONFLICT");
    }
}
