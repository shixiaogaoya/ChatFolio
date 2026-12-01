//! `export` 子命令：离线 HTML / Markdown / 增量游标 JSON 导出与端到端合成演示。

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{AccountBinding, AccountDb, read_plaintext_import_metadata};
use chatfolio_core_export::{
    ExportAccountSource, ExportProgress, HtmlExportReport, HtmlExportRequest, HtmlThemeDefault,
    JsonExportReport, JsonExportRequest, MarkdownExportReport, MarkdownExportRequest,
    MediaExportOptions, OfficeExportFormat, OfficeExportReport, OfficeExportRequest,
    export_accounts_html, export_accounts_json, export_accounts_markdown, export_accounts_office,
};
use chatfolio_core_key::{read_vault_metadata_and_media_keys, validate_account_id};
use chatfolio_core_media::{AccountMediaCache, EmoticonKeySpec, V2ImageKeySpec};

use crate::parse_flag_value;

static DEMO_EXPORT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportSubcommand {
    Html,
    Markdown,
    Json,
    Csv,
    Xlsx,
    Docx,
    Txt,
    Contacts,
    DemoHtml,
    Demo,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct ExportCliArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    out_dir: Option<PathBuf>,
    sessions: Vec<String>,
    since: Option<i64>,
    until: Option<i64>,
    no_media: bool,
    with_media: bool,
    include_videos: bool,
    include_files: bool,
    max_file_bytes: Option<u64>,
    max_total_bytes: Option<u64>,
    theme: HtmlThemeDefault,
    cursor_path: Option<PathBuf>,
    cursor_out_path: Option<PathBuf>,
    ffmpeg_path: Option<PathBuf>,
    source_dir: Option<PathBuf>,
}

#[derive(Default)]
struct DemoArgs {
    out_dir: Option<PathBuf>,
    no_media: bool,
    theme: HtmlThemeDefault,
}

pub fn run(args: &[String]) -> ExitCode {
    if args.is_empty()
        || args
            .first()
            .is_some_and(|a| a == "--help" || a == "-h" || a == "help")
    {
        print_help();
        return ExitCode::SUCCESS;
    }

    let sub = match args[0].as_str() {
        "html" => ExportSubcommand::Html,
        "markdown" => ExportSubcommand::Markdown,
        "json" => ExportSubcommand::Json,
        "csv" => ExportSubcommand::Csv,
        "xlsx" => ExportSubcommand::Xlsx,
        "docx" => ExportSubcommand::Docx,
        "txt" => ExportSubcommand::Txt,
        "contacts" => ExportSubcommand::Contacts,
        "demo-html" => ExportSubcommand::DemoHtml,
        "demo" => ExportSubcommand::Demo,
        other => {
            eprintln!("未知 export 子命令: {other}");
            print_help();
            return ExitCode::from(2);
        }
    };

    let rest = &args[1..];
    if rest.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let result = match sub {
        ExportSubcommand::Html => run_html(rest),
        ExportSubcommand::Markdown => run_markdown(rest),
        ExportSubcommand::Json => run_json(rest),
        ExportSubcommand::Csv => run_office(rest, OfficeExportFormat::Csv),
        ExportSubcommand::Xlsx => run_office(rest, OfficeExportFormat::Xlsx),
        ExportSubcommand::Docx => run_office(rest, OfficeExportFormat::Docx),
        ExportSubcommand::Txt => run_office(rest, OfficeExportFormat::Txt),
        ExportSubcommand::Contacts => run_office(rest, OfficeExportFormat::Contacts),
        ExportSubcommand::DemoHtml => run_demo_html(rest),
        ExportSubcommand::Demo => run_demo(rest),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("[export] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_theme(raw: &str) -> Result<HtmlThemeDefault, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => Ok(HtmlThemeDefault::System),
        "light" => Ok(HtmlThemeDefault::Light),
        "dark" => Ok(HtmlThemeDefault::Dark),
        other => Err(format!(
            "不支持的 --theme 值 `{other}`（仅支持 system|light|dark）"
        )),
    }
}

fn parse_export_args(args: &[String], sub: ExportSubcommand) -> Result<ExportCliArgs, String> {
    let mut parsed = ExportCliArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                parsed.workspace =
                    Some(PathBuf::from(parse_flag_value(args, &mut idx, "--workspace")?));
            }
            "--account" => {
                parsed.account = Some(parse_flag_value(args, &mut idx, "--account")?);
            }
            "--out" => {
                parsed.out_dir = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--out")?));
            }
            "--session" => {
                let val = parse_flag_value(args, &mut idx, "--session")?;
                let trimmed = val.trim();
                if trimmed.is_empty() {
                    return Err("--session 不能为空或全空白字符串".to_owned());
                }
                parsed.sessions.push(trimmed.to_owned());
            }
            "--since" => {
                let raw = parse_flag_value(args, &mut idx, "--since")?;
                let ts = raw
                    .parse::<i64>()
                    .map_err(|err| format!("--since 必须为整数时间戳: {err}"))?;
                parsed.since = Some(ts);
            }
            "--until" => {
                let raw = parse_flag_value(args, &mut idx, "--until")?;
                let ts = raw
                    .parse::<i64>()
                    .map_err(|err| format!("--until 必须为整数时间戳: {err}"))?;
                parsed.until = Some(ts);
            }
            "--no-media" => parsed.no_media = true,
            "--with-media" => parsed.with_media = true,
            "--include-videos" => parsed.include_videos = true,
            "--include-files" => parsed.include_files = true,
            "--max-file-mb" => {
                parsed.max_file_bytes =
                    Some(parse_positive_mib_bytes(args, &mut idx, "--max-file-mb")?);
            }
            "--max-total-mb" => {
                parsed.max_total_bytes =
                    Some(parse_positive_mib_bytes(args, &mut idx, "--max-total-mb")?);
            }
            "--theme" if sub == ExportSubcommand::Html => {
                let raw = parse_flag_value(args, &mut idx, "--theme")?;
                parsed.theme = parse_theme(&raw)?;
            }
            "--cursor" if sub == ExportSubcommand::Json => {
                parsed.cursor_path =
                    Some(PathBuf::from(parse_flag_value(args, &mut idx, "--cursor")?));
            }
            "--cursor-out" if sub == ExportSubcommand::Json => {
                parsed.cursor_out_path = Some(PathBuf::from(parse_flag_value(
                    args,
                    &mut idx,
                    "--cursor-out",
                )?));
            }
            "--ffmpeg" => {
                parsed.ffmpeg_path =
                    Some(PathBuf::from(parse_flag_value(args, &mut idx, "--ffmpeg")?));
            }
            "--source-dir" => {
                parsed.source_dir = Some(PathBuf::from(parse_flag_value(
                    args,
                    &mut idx,
                    "--source-dir",
                )?));
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }
    Ok(parsed)
}

struct PreparedExportInputs {
    sources: Vec<ExportAccountSource>,
    out_dir: PathBuf,
    session_ids: Option<Vec<String>>,
    media: MediaExportOptions,
}

fn prepare_workspace_sources(parsed: &ExportCliArgs) -> Result<PreparedExportInputs, String> {
    let workspace = parsed
        .workspace
        .as_deref()
        .ok_or_else(|| "缺少 --workspace <dir>".to_owned())?;
    let account_selector = parsed
        .account
        .as_deref()
        .ok_or_else(|| "缺少 --account <id[,id2]|all>".to_owned())?;
    let out_dir = parsed
        .out_dir
        .clone()
        .ok_or_else(|| "缺少 --out <dir>".to_owned())?;

    let account_ids = resolve_account_ids(workspace, account_selector)?;
    let mut sources = Vec::with_capacity(account_ids.len());
    for account_id in &account_ids {
        sources.push(open_workspace_account_source(
            workspace,
            account_id,
            parsed.source_dir.as_deref(),
            parsed.ffmpeg_path.as_deref(),
        )?);
    }

    if parsed.no_media && (parsed.with_media || parsed.include_videos || parsed.include_files) {
        return Err("--no-media 与 --with-media / --include-videos / --include-files 互斥".to_owned());
    }

    let media = if parsed.no_media {
        MediaExportOptions::none()
    } else {
        MediaExportOptions {
            include_videos: parsed.include_videos,
            include_files: parsed.include_files,
            max_single_file_bytes: parsed.max_file_bytes,
            max_total_media_bytes: parsed.max_total_bytes,
            ..MediaExportOptions::all()
        }
    };
    let session_ids = (!parsed.sessions.is_empty()).then(|| parsed.sessions.clone());
    Ok(PreparedExportInputs {
        sources,
        out_dir,
        session_ids,
        media,
    })
}

fn make_progress_printer(tag: &'static str) -> impl Fn(&ExportProgress) {
    let last_phase = Mutex::new(String::new());
    move |p: &ExportProgress| {
        let mut prev = last_phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *prev != p.phase {
            prev.clone_from(&p.phase);
            println!(
                "[{tag}] phase={} account={} messages={} chunks={} assets={}",
                p.phase,
                p.account_id,
                p.processed_messages,
                p.exported_chunks,
                p.exported_assets
            );
        }
    }
}

fn run_html(args: &[String]) -> Result<(), String> {
    let parsed = parse_export_args(args, ExportSubcommand::Html)?;
    let prep = prepare_workspace_sources(&parsed)?;

    let req = HtmlExportRequest {
        accounts: prep.sources,
        output_dir: prep.out_dir,
        session_ids: prep.session_ids,
        start_timestamp: parsed.since,
        end_timestamp: parsed.until,
        media: prep.media,
        theme_default: parsed.theme,
    };

    let on_progress = make_progress_printer("export html");
    let report = export_accounts_html(&req, None, Some(&on_progress))
        .map_err(|err| format!("执行离线 HTML 导出失败: {err}"))?;
    drop(req);

    print_html_report("[export html]", &report);
    Ok(())
}

fn run_markdown(args: &[String]) -> Result<(), String> {
    let parsed = parse_export_args(args, ExportSubcommand::Markdown)?;
    let prep = prepare_workspace_sources(&parsed)?;

    let req = MarkdownExportRequest {
        accounts: prep.sources,
        output_dir: prep.out_dir,
        session_ids: prep.session_ids,
        start_timestamp: parsed.since,
        end_timestamp: parsed.until,
        media: prep.media,
    };

    let on_progress = make_progress_printer("export markdown");
    let report = export_accounts_markdown(&req, None, Some(&on_progress))
        .map_err(|err| format!("执行离线 Markdown 导出失败: {err}"))?;
    drop(req);

    print_markdown_report("[export markdown]", &report);
    Ok(())
}

fn run_json(args: &[String]) -> Result<(), String> {
    let parsed = parse_export_args(args, ExportSubcommand::Json)?;
    let prep = prepare_workspace_sources(&parsed)?;

    let req = JsonExportRequest {
        accounts: prep.sources,
        output_dir: prep.out_dir,
        session_ids: prep.session_ids,
        start_timestamp: None,
        end_timestamp: parsed.until,
        media: prep.media,
        cursor_path: parsed.cursor_path,
        cursor_out_path: parsed.cursor_out_path,
        since_timestamp: parsed.since,
    };

    let on_progress = make_progress_printer("export json");
    let report = export_accounts_json(&req, None, Some(&on_progress))
        .map_err(|err| format!("执行增量游标 JSON 导出失败: {err}"))?;
    drop(req);

    print_json_report("[export json]", &report);
    Ok(())
}

fn run_office(args: &[String], format: OfficeExportFormat) -> Result<(), String> {
    let sub = match format {
        OfficeExportFormat::Csv => ExportSubcommand::Csv,
        OfficeExportFormat::Xlsx => ExportSubcommand::Xlsx,
        OfficeExportFormat::Docx => ExportSubcommand::Docx,
        OfficeExportFormat::Txt => ExportSubcommand::Txt,
        OfficeExportFormat::Contacts => ExportSubcommand::Contacts,
    };
    let parsed = parse_export_args(args, sub)?;
    let prep = prepare_workspace_sources(&parsed)?;
    let media = if !parsed.no_media
        && (parsed.with_media || parsed.include_videos || parsed.include_files)
    {
        prep.media
    } else {
        MediaExportOptions::none()
    };

    let req = OfficeExportRequest {
        format,
        accounts: prep.sources,
        output_dir: prep.out_dir,
        session_ids: prep.session_ids,
        start_timestamp: parsed.since,
        end_timestamp: parsed.until,
        media,
    };

    let on_progress = make_progress_printer("export office");
    let report = export_accounts_office(&req, None, Some(&on_progress))
        .map_err(|err| format!("执行 {} 离线导出失败: {err}", format.as_str()))?;
    drop(req);

    print_office_report(&report);
    Ok(())
}

fn print_office_report(report: &OfficeExportReport) {
    println!(
        "[export {}] 完成: accounts={}, sessions={}, contacts={}, messages={}, files_written={}, assets_written={}, index={}",
        report.format.as_str(),
        report.account_count,
        report.session_count,
        report.contact_count,
        report.total_messages,
        report.files_written,
        report.assets_written,
        report.index_path.display()
    );
}

fn parse_demo_args(args: &[String]) -> Result<DemoArgs, String> {
    let mut parsed = DemoArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--out" => {
                parsed.out_dir = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--out")?));
            }
            "--no-media" => parsed.no_media = true,
            "--theme" => {
                let raw = parse_flag_value(args, &mut idx, "--theme")?;
                parsed.theme = parse_theme(&raw)?;
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }
    Ok(parsed)
}

fn open_synthetic_export_source(synth_base: &Path) -> Result<(ExportAccountSource, String), String> {
    let synth = generate_synthetic_account(synth_base)
        .map_err(|err| format!("生成合成账号失败: {err}"))?;

    let binding = AccountBinding {
        account_id: synth.account_id.clone(),
        wxid: synth.wxid.clone(),
        display_name: "合成演示账号".to_owned(),
        source_account_dir: Some(synth.source_account_dir.clone()),
        decrypted_db_dir: synth.decrypted_db_dir.clone(),
    };
    let db = AccountDb::open(binding).map_err(|err| format!("只读打开合成账号库失败: {err}"))?;
    let media_cache =
        AccountMediaCache::open_existing(synth_base.join("workspace"), &synth.account_id)
            .map_err(|err| format!("绑定合成媒体缓存失败: {err}"))?;

    let direct_id = synth.direct_session_id;
    let source = ExportAccountSource {
        account_id: synth.account_id,
        wxid: synth.wxid,
        display_name: "合成演示账号".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    };
    Ok((source, direct_id))
}

fn run_demo_html(args: &[String]) -> Result<(), String> {
    let parsed = parse_demo_args(args)?;
    let temp_guard = create_exclusive_temp_dir("chatfolio_export_demo")?;
    let temp_root = temp_guard.path().to_path_buf();
    let synth_base = temp_root.join("synthetic_ws");
    let (source, _) = open_synthetic_export_source(&synth_base)?;

    let keep_output = parsed.out_dir.is_some();
    let out_dir = parsed
        .out_dir
        .unwrap_or_else(|| temp_root.join("demo_html_out"));
    let media = if parsed.no_media {
        MediaExportOptions::none()
    } else {
        MediaExportOptions::all()
    };

    let req = HtmlExportRequest {
        accounts: vec![source],
        output_dir: out_dir.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media,
        theme_default: parsed.theme,
    };

    let report = export_accounts_html(&req, None, None)
        .map_err(|err| format!("生成合成演示 HTML 归档失败: {err}"))?;
    drop(req);

    verify_demo_html_output(&out_dir, &report, !parsed.no_media)?;
    print_html_report("[export demo-html]", &report);

    drop(temp_guard);
    if !keep_output && temp_root.exists() {
        return Err(format!("临时演示目录未清理: {}", temp_root.display()));
    }
    if !keep_output {
        println!("[export demo-html] 端到端校验通过，临时目录已清理完成");
    }
    Ok(())
}

fn run_demo(args: &[String]) -> Result<(), String> {
    let parsed = parse_demo_args(args)?;
    let temp_guard = create_exclusive_temp_dir("chatfolio_export_full_demo")?;
    let temp_root = temp_guard.path().to_path_buf();
    let synth_base = temp_root.join("synthetic_ws");
    let (source, direct_id) = open_synthetic_export_source(&synth_base)?;

    let keep_output = parsed.out_dir.is_some();
    let base_out = parsed
        .out_dir
        .unwrap_or_else(|| temp_root.join("demo_all_out"));
    let media = if parsed.no_media {
        MediaExportOptions::none()
    } else {
        MediaExportOptions::all()
    };

    let html_out = base_out.join("html");
    let md_out = base_out.join("markdown");

    let html_req = HtmlExportRequest {
        accounts: vec![source.clone()],
        output_dir: html_out.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media,
        theme_default: parsed.theme,
    };
    let html_report = export_accounts_html(&html_req, None, None)
        .map_err(|err| format!("Demo HTML 导出失败: {err}"))?;
    verify_demo_html_output(&html_out, &html_report, !parsed.no_media)?;
    print_html_report("[export demo:html]", &html_report);
    drop(html_req);

    let md_req = MarkdownExportRequest {
        accounts: vec![source.clone()],
        output_dir: md_out.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media,
    };
    let md_report = export_accounts_markdown(&md_req, None, None)
        .map_err(|err| format!("Demo Markdown 导出失败: {err}"))?;
    verify_demo_markdown_output(&md_out, &md_report, !parsed.no_media)?;
    print_markdown_report("[export demo:markdown]", &md_report);
    drop(md_req);

    run_demo_json_rounds(source, &direct_id, &base_out, media)?;
    drop(temp_guard);

    if !keep_output && temp_root.exists() {
        return Err(format!("临时演示目录未清理: {}", temp_root.display()));
    }
    if !keep_output {
        println!("[export demo] HTML + Markdown + 三轮增量游标 JSON 全链路校验通过，临时目录已清理完成");
    }
    Ok(())
}

fn run_demo_json_rounds(
    source: ExportAccountSource,
    direct_id: &str,
    base_out: &Path,
    media: MediaExportOptions,
) -> Result<(), String> {
    let json_r1_out = base_out.join("json-round1");
    let json_r2_out = base_out.join("json-round2");
    let json_r3_out = base_out.join("json-round3");

    let json_r1_req = JsonExportRequest {
        accounts: vec![source.clone()],
        output_dir: json_r1_out.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: Some(1_764_317_200),
        media,
        cursor_path: None,
        cursor_out_path: None,
        since_timestamp: None,
    };
    let r1 = export_accounts_json(&json_r1_req, None, None)
        .map_err(|err| format!("Demo JSON 第一轮导出失败: {err}"))?;
    verify_demo_json_file_tree(&json_r1_out, &r1)?;
    if r1.total_messages != 10 || r1.global_next_since != Some(1_764_317_200) {
        return Err(format!(
            "Demo JSON 第一轮统计不符合预期: messages={}, next_since={:?}",
            r1.total_messages, r1.global_next_since
        ));
    }
    print_json_report("[export demo:json-round1]", &r1);

    let json_r2_req = JsonExportRequest {
        accounts: vec![source.clone()],
        output_dir: json_r2_out.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media,
        cursor_path: Some(r1.cursor_out_path.clone()),
        cursor_out_path: None,
        since_timestamp: None,
    };
    let r2 = export_accounts_json(&json_r2_req, None, None)
        .map_err(|err| format!("Demo JSON 第二轮续导失败: {err}"))?;
    verify_demo_json_file_tree(&json_r2_out, &r2)?;
    if r2.total_messages != 9
        || r2.skipped_by_cursor != 10
        || r2.global_next_since != Some(1_764_317_500)
    {
        return Err(format!(
            "Demo JSON 第二轮增量校验失败: messages={}, skipped={}, next_since={:?}",
            r2.total_messages, r2.skipped_by_cursor, r2.global_next_since
        ));
    }
    let r2_cursor_text = fs::read_to_string(&r2.cursor_out_path)
        .map_err(|err| format!("读取第二轮 cursor.json 失败: {err}"))?;
    if !r2_cursor_text.contains(direct_id) {
        return Err("Demo JSON 第二轮游标遗失既有会话水位".to_owned());
    }
    print_json_report("[export demo:json-round2]", &r2);

    let json_r3_req = JsonExportRequest {
        accounts: vec![source],
        output_dir: json_r3_out,
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media,
        cursor_path: Some(r2.cursor_out_path.clone()),
        cursor_out_path: None,
        since_timestamp: None,
    };
    let r3 = export_accounts_json(&json_r3_req, None, None)
        .map_err(|err| format!("Demo JSON 第三轮空续导失败: {err}"))?;
    if r3.total_messages != 0
        || r3.skipped_by_cursor != 19
        || r3.global_next_since != r2.global_next_since
    {
        return Err(format!(
            "Demo JSON 第三轮空续导保真校验失败: messages={}, skipped={}, next_since={:?}",
            r3.total_messages, r3.skipped_by_cursor, r3.global_next_since
        ));
    }
    print_json_report("[export demo:json-round3]", &r3);
    Ok(())
}

fn verify_demo_html_output(
    out_dir: &Path,
    report: &HtmlExportReport,
    expect_media_dedup: bool,
) -> Result<(), String> {
    let index_html = fs::read_to_string(&report.index_html_path)
        .map_err(|err| format!("读取导出 index.html 失败: {err}"))?;
    if index_html.contains("http://") || index_html.contains("https://") {
        return Err("index.html 意外包含外部 URL".to_owned());
    }
    if index_html.contains("innerHTML") || index_html.contains("document.write") {
        return Err("index.html 意外包含不安全 DOM 拼接".to_owned());
    }

    let manifest_path = out_dir.join("data").join("manifest.js");
    let manifest_js = fs::read_to_string(&manifest_path)
        .map_err(|err| format!("读取导出 manifest.js 失败: {err}"))?;
    if !manifest_js.starts_with("window.__CHATFOLIO_REGISTER_MANIFEST__(") {
        return Err("manifest.js 缺少 JSONP 注册回调".to_owned());
    }

    let mut chunk_files = Vec::new();
    collect_files_by_ext(&out_dir.join("data").join("accounts"), "js", &mut chunk_files);
    if chunk_files.is_empty() {
        return Err("未生成任何 JSONP 月度分片脚本".to_owned());
    }
    for chunk in chunk_files {
        let content = fs::read_to_string(&chunk)
            .map_err(|err| format!("读取分片 {} 失败: {err}", chunk.display()))?;
        if !content.starts_with("window.__CHATFOLIO_REGISTER_CHUNK__(") {
            return Err(format!("分片 {} 缺少 JSONP 注册回调", chunk.display()));
        }
        assert_no_aes_key_leak(&content, &chunk)?;
    }

    if expect_media_dedup && (report.assets_written == 0 || report.assets_deduplicated == 0) {
        return Err("预期合成演示在 assets/ 产生跨消息内容去重统计".to_owned());
    }

    Ok(())
}

fn verify_demo_markdown_output(
    out_dir: &Path,
    report: &MarkdownExportReport,
    expect_media: bool,
) -> Result<(), String> {
    let readme = fs::read_to_string(&report.readme_path)
        .map_err(|err| format!("读取导出 README.md 失败: {err}"))?;
    if !readme.contains("## 账号与会话索引") {
        return Err("README.md 缺少账号与会话索引标题".to_owned());
    }
    assert_no_aes_key_leak(&readme, &report.readme_path)?;

    let mut md_files = Vec::new();
    collect_files_by_ext(&out_dir.join("accounts"), "md", &mut md_files);
    if md_files.len() != report.session_count || md_files.is_empty() {
        return Err(format!(
            "Markdown 会话文件数不匹配: files={}, session_count={}",
            md_files.len(),
            report.session_count
        ));
    }
    for md_path in md_files {
        let content = fs::read_to_string(&md_path)
            .map_err(|err| format!("读取会话 Markdown {} 失败: {err}", md_path.display()))?;
        if !content.contains("\n## 20") {
            return Err(format!(
                "会话 Markdown {} 缺少 YYYY-MM-DD 日期二级标题",
                md_path.display()
            ));
        }
        assert_no_aes_key_leak(&content, &md_path)?;
    }

    if expect_media && report.assets_written == 0 {
        return Err("预期 Markdown 演示导出产生至少 1 份去重媒体资产".to_owned());
    }
    Ok(())
}

fn verify_demo_json_file_tree(out_dir: &Path, report: &JsonExportReport) -> Result<(), String> {
    let manifest = fs::read_to_string(&report.manifest_path)
        .map_err(|err| format!("读取导出 manifest.json 失败: {err}"))?;
    assert_no_aes_key_leak(&manifest, &report.manifest_path)?;

    let cursor_raw = fs::read_to_string(&report.cursor_out_path)
        .map_err(|err| format!("读取导出 cursor.json 失败: {err}"))?;
    assert_no_aes_key_leak(&cursor_raw, &report.cursor_out_path)?;

    let mut json_files = Vec::new();
    collect_files_by_ext(&out_dir.join("accounts"), "json", &mut json_files);
    if json_files.len() != report.session_count {
        return Err(format!(
            "JSON 会话文件数不匹配: files={}, session_count={}",
            json_files.len(),
            report.session_count
        ));
    }
    for path in json_files {
        let content = fs::read_to_string(&path)
            .map_err(|err| format!("读取会话 JSON {} 失败: {err}", path.display()))?;
        assert_no_aes_key_leak(&content, &path)?;
    }
    Ok(())
}

fn assert_no_aes_key_leak(content: &str, path: &Path) -> Result<(), String> {
    let lower = content.to_ascii_lowercase();
    if lower.contains("aes_key") || lower.contains("aeskey") {
        return Err(format!("导出文件 {} 意外包含敏感 aes_key 字段", path.display()));
    }
    Ok(())
}

fn collect_files_by_ext(dir: &Path, target_ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files_by_ext(&p, target_ext, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some(target_ext) {
            out.push(p);
        }
    }
}

fn print_html_report(prefix: &str, report: &HtmlExportReport) {
    println!(
        "{prefix} 完成: accounts={}, sessions={}, chunks={}, messages={}, assets_written={}, assets_dedup={}, asset_bytes={}, decoded_media={}, fallback_media={}, missing_media={}, cancelled={}, index={}",
        report.account_count,
        report.session_count,
        report.chunk_count,
        report.total_messages,
        report.assets_written,
        report.assets_deduplicated,
        report.asset_bytes,
        report.decoded_media,
        report.fallback_media,
        report.missing_media,
        report.cancelled,
        report.index_html_path.display()
    );
    for w in &report.warnings {
        println!("{prefix} [warning] {w}");
    }
}

fn print_markdown_report(prefix: &str, report: &MarkdownExportReport) {
    println!(
        "{prefix} 完成: accounts={}, sessions={}, messages={}, assets_written={}, assets_dedup={}, asset_bytes={}, decoded_media={}, fallback_media={}, missing_media={}, cancelled={}, readme={}",
        report.account_count,
        report.session_count,
        report.total_messages,
        report.assets_written,
        report.assets_deduplicated,
        report.asset_bytes,
        report.decoded_media,
        report.fallback_media,
        report.missing_media,
        report.cancelled,
        report.readme_path.display()
    );
    for w in &report.warnings {
        println!("{prefix} [warning] {w}");
    }
}

fn print_json_report(prefix: &str, report: &JsonExportReport) {
    let next_since_label = report
        .global_next_since
        .map_or_else(|| "none".to_owned(), |ts| ts.to_string());
    println!(
        "{prefix} 完成: accounts={}, sessions={}, messages={}, skipped_by_cursor={}, next_since={}, assets_written={}, assets_dedup={}, asset_bytes={}, decoded_media={}, fallback_media={}, missing_media={}, cancelled={}, manifest={}, cursor={}",
        report.account_count,
        report.session_count,
        report.total_messages,
        report.skipped_by_cursor,
        next_since_label,
        report.assets_written,
        report.assets_deduplicated,
        report.asset_bytes,
        report.decoded_media,
        report.fallback_media,
        report.missing_media,
        report.cancelled,
        report.manifest_path.display(),
        report.cursor_out_path.display()
    );
    for w in &report.warnings {
        println!("{prefix} [warning] {w}");
    }
}

fn resolve_account_ids(workspace: &Path, selector: &str) -> Result<Vec<String>, String> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err("--account 不能为空".to_owned());
    }

    if trimmed.eq_ignore_ascii_case("all") {
        let accounts_dir = workspace.join("accounts");
        if !accounts_dir.is_dir() {
            return Err(format!(
                "工作区 accounts 目录不存在: {}",
                accounts_dir.display()
            ));
        }
        let mut ids = Vec::new();
        let entries = fs::read_dir(&accounts_dir)
            .map_err(|err| format!("列举账号目录失败: {err}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if validate_account_id(name).is_err() {
                continue;
            }
            let db_dir = path.join("db");
            if db_dir_has_sqlite(&db_dir) {
                ids.push(name.to_owned());
            }
        }
        ids.sort();
        if ids.is_empty() {
            return Err(format!(
                "工作区 {} 下未找到包含已解密数据库的账号",
                workspace.display()
            ));
        }
        return Ok(ids);
    }

    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for raw in trimmed.split(',') {
        let id = raw.trim();
        if id.is_empty() {
            continue;
        }
        validate_account_id(id).map_err(|err| format!("账号标识 `{id}` 非法: {err}"))?;
        if seen.insert(id.to_owned()) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err("--account 未包含有效账号 ID".to_owned());
    }
    Ok(ids)
}

fn open_workspace_account_source(
    workspace: &Path,
    account_id: &str,
    source_dir_override: Option<&Path>,
    ffmpeg_path: Option<&Path>,
) -> Result<ExportAccountSource, String> {
    let db_dir = workspace.join("accounts").join(account_id).join("db");
    if !db_dir_has_sqlite(&db_dir) {
        return Err(format!(
            "账号 `{account_id}` 缺少明文数据库目录或为空: {}",
            db_dir.display()
        ));
    }

    let (vault_meta, offline_v2, offline_emoticon) =
        match read_vault_metadata_and_media_keys(workspace, account_id) {
            Ok((meta, media_keys)) => (
                Some(meta),
                media_keys.v2_media_key,
                media_keys.emoticon_key,
            ),
            Err(_) => (None, None, None),
        };
    let plaintext_meta = read_plaintext_import_metadata(workspace, account_id)
        .ok()
        .flatten();

    let wxid = vault_meta
        .as_ref()
        .map(|m| m.wxid.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            plaintext_meta
                .as_ref()
                .map(|m| m.wxid.trim())
                .filter(|s| !s.is_empty())
        })
        .map_or_else(
            || extract_wxid_from_account_id(account_id),
            ToOwned::to_owned,
        );

    let source_account_dir = resolve_source_dir_override(source_dir_override, account_id)
        .or_else(|| {
            vault_meta.as_ref().and_then(|meta| {
                resolve_source_from_vault_paths(
                    &meta.db_storage_dir,
                    meta.xwechat_files_dir.as_deref(),
                    account_id,
                )
            })
        })
        .or_else(|| {
            plaintext_meta
                .as_ref()
                .and_then(|meta| meta.source_account_dir.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
        });

    let v2_key = offline_v2
        .as_ref()
        .map(V2ImageKeySpec::from_offline_key);
    drop(offline_v2);
    let emoticon_key = offline_emoticon
        .as_ref()
        .map(EmoticonKeySpec::from_offline_key);
    drop(offline_emoticon);

    let binding = AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.clone(),
        display_name: wxid.clone(),
        source_account_dir: source_account_dir.clone(),
        decrypted_db_dir: db_dir.clone(),
    };
    let db = AccountDb::open(binding)
        .map_err(|err| format!("只读打开账号 `{account_id}` 数据库失败: {err}"))?;
    let display_name = db.profile().display_name;
    let media_cache = AccountMediaCache::open_existing(workspace, account_id)
        .map_err(|err| format!("绑定账号 `{account_id}` 媒体缓存失败: {err}"))?;

    Ok(ExportAccountSource {
        account_id: account_id.to_owned(),
        wxid,
        display_name,
        db,
        media_cache,
        source_account_dir,
        v2_key,
        emoticon_key,
        ffmpeg_path: ffmpeg_path.map(Path::to_path_buf),
        workspace_db_dir: db_dir,
    })
}

fn resolve_source_dir_override(
    override_dir: Option<&Path>,
    account_id: &str,
) -> Option<PathBuf> {
    let dir = override_dir?;
    let nested = dir.join(account_id);
    if nested.is_dir() && (nested.join("db_storage").is_dir() || nested.join("msg").is_dir()) {
        return Some(nested);
    }
    if dir.is_dir() {
        return Some(dir.to_path_buf());
    }
    None
}

fn resolve_source_from_vault_paths(
    db_storage_raw: &str,
    xwechat_files_raw: Option<&str>,
    account_id: &str,
) -> Option<PathBuf> {
    let trimmed_db = db_storage_raw.trim();
    if !trimmed_db.is_empty() {
        let p = Path::new(trimmed_db);
        if p.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("db_storage"))
            && let Some(parent) = p.parent()
            && !parent
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("xwechat_files"))
            && parent.is_dir()
        {
            return Some(parent.to_path_buf());
        }
    }

    if let Some(raw) = xwechat_files_raw.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        let nested = p.join(account_id);
        if nested.is_dir() {
            return Some(nested);
        }
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

fn extract_wxid_from_account_id(account_id: &str) -> String {
    if account_id.starts_with("wxid_")
        && let Some((head, tail)) = account_id.rsplit_once('_')
        && tail.len() == 4
        && tail.bytes().all(|b| b.is_ascii_hexdigit())
        && head.starts_with("wxid_")
        && head.len() > "wxid_".len()
    {
        return head.to_owned();
    }
    account_id.to_owned()
}

fn db_dir_has_sqlite(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_file() {
            return path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("db"));
        }
        if path.is_dir() {
            return db_dir_has_sqlite(&path);
        }
        false
    })
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_exclusive_temp_dir(prefix: &str) -> Result<TempDirGuard, String> {
    let base = env::temp_dir();
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());

    for attempt in 0_u32..32 {
        let seq = DEMO_EXPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("{prefix}_{pid}_{nanos}_{seq}_{attempt}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(TempDirGuard(dir)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("创建临时演示目录失败: {err}")),
        }
    }
    Err("创建唯一临时演示目录重试次数耗尽".to_owned())
}

fn parse_positive_mib_bytes(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<u64, String> {
    let raw = parse_flag_value(args, idx, flag)?;
    let mb = raw
        .trim()
        .parse::<u64>()
        .map_err(|err| format!("{flag} 必须为正整数（单位 MiB）: {err}"))?;
    if mb == 0 {
        return Err(format!("{flag} 必须大于 0 MiB"));
    }
    mb.checked_mul(1024 * 1024)
        .ok_or_else(|| format!("{flag} 换算为字节后发生整数溢出"))
}

pub fn print_help() {
    println!("用法: chatfolio-cli export <子命令> [选项]");
    println!("  html       --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media] [--include-videos] [--include-files] [--max-file-mb <n>] [--max-total-mb <n>] [--theme system|light|dark] [--ffmpeg <path>] [--source-dir <dir>]");
    println!("  markdown   --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media] [--include-videos] [--include-files] [--max-file-mb <n>] [--max-total-mb <n>] [--ffmpeg <path>] [--source-dir <dir>]");
    println!("  json       --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--cursor <file>] [--cursor-out <file>] [--no-media] [--include-videos] [--include-files] [--max-file-mb <n>] [--max-total-mb <n>] [--ffmpeg <path>] [--source-dir <dir>]");
    println!("  csv        --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media|--with-media] [--source-dir <dir>]");
    println!("  xlsx       --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media|--with-media] [--source-dir <dir>]");
    println!("  docx       --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media|--with-media] [--source-dir <dir>]");
    println!("  txt        --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media|--with-media] [--source-dir <dir>]");
    println!("  contacts   --workspace <dir> --account <id[,id2]|all> --out <dir> [--source-dir <dir>]");
    println!("  demo       [--out <dir>] [--no-media] [--theme system|light|dark]");
    println!("  demo-html  [--out <dir>] [--no-media] [--theme system|light|dark]");
}
