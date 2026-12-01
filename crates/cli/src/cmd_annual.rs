//! `annual-report` 子命令：个人/双人年度报告离线统计与单文件 `file://` HTML 分享导出。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountBinding, AccountDb, AnnualReportData, AnnualReportMode, AnnualReportQuery,
    compute_annual_report, format_annual_report_json, read_plaintext_import_metadata,
};
use chatfolio_core_export::{
    AnnualReportHtmlRequest, HtmlThemeDefault, export_annual_report_html,
};
use chatfolio_core_key::{read_vault_metadata_and_v2_key, validate_account_id};

use crate::parse_flag_value;

static ANNUAL_DEMO_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct AnnualCliArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    year: Option<i32>,
    peer: Option<String>,
    include_folded: bool,
    out_dir: Option<PathBuf>,
    demo: bool,
    json: bool,
}

struct TempDemoDirGuard(PathBuf);

impl Drop for TempDemoDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let parsed = match parse_args(args) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("参数错误: {msg}");
            print_help();
            return ExitCode::from(2);
        }
    };

    match execute(&parsed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("[annual-report] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<AnnualCliArgs, String> {
    let mut out = AnnualCliArgs::default();
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                out.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                out.account = Some(val);
            }
            "--year" => {
                let val = parse_flag_value(args, &mut idx, "--year")?;
                let parsed = val
                    .parse::<i32>()
                    .map_err(|err| format!("--year 必须为四位数整数年份: {err}"))?;
                out.year = Some(parsed);
            }
            "--peer" => {
                let val = parse_flag_value(args, &mut idx, "--peer")?;
                out.peer = Some(val);
            }
            "--out" => {
                let val = parse_flag_value(args, &mut idx, "--out")?;
                out.out_dir = Some(PathBuf::from(val));
            }
            "--include-folded" => out.include_folded = true,
            "--demo" => out.demo = true,
            "--json" => out.json = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    if !out.demo && (out.workspace.is_none() || out.account.is_none()) {
        return Err("请指定 --demo，或同时传入 --workspace <dir> --account <id>".to_owned());
    }
    if out.demo && (out.workspace.is_some() || out.account.is_some()) {
        return Err("--demo 与 --workspace/--account 不可混用".to_owned());
    }

    Ok(out)
}

fn execute(args: &AnnualCliArgs) -> Result<(), String> {
    let query = AnnualReportQuery {
        year: args.year,
        peer_session_id: args.peer.clone(),
        include_folded_groups: args.include_folded,
    };

    let _demo_guard: Option<TempDemoDirGuard>;
    let mut protected_dirs: Vec<PathBuf> = Vec::new();
    let db = if args.demo {
        let dir = allocate_demo_temp_dir()?;
        let synth =
            generate_synthetic_account(&dir).map_err(|err| format!("生成合成账号失败: {err}"))?;
        protected_dirs.push(synth.decrypted_db_dir.clone());
        protected_dirs.push(synth.source_account_dir.clone());
        _demo_guard = Some(TempDemoDirGuard(dir));
        AccountDb::open(AccountBinding {
            account_id: synth.account_id,
            wxid: synth.wxid.clone(),
            display_name: synth.wxid,
            source_account_dir: Some(synth.source_account_dir),
            decrypted_db_dir: synth.decrypted_db_dir,
        })
        .map_err(|err| format!("只读打开合成账号库失败: {err}"))?
    } else {
        _demo_guard = None;
        let workspace = args.workspace.as_deref().ok_or("缺少 --workspace")?;
        let account_id = args.account.as_deref().ok_or("缺少 --account")?;
        validate_account_id(account_id).map_err(|err| format!("账号标识非法: {err}"))?;
        open_workspace_readonly_db(workspace, account_id, &mut protected_dirs)?
    };

    let report = compute_annual_report(&db, &query, None)
        .map_err(|err| format!("计算年度报告失败: {err}"))?;

    let mut exported_path: Option<PathBuf> = None;
    if let Some(out_dir) = args.out_dir.as_deref() {
        let exported = export_annual_report_html(&AnnualReportHtmlRequest {
            report: report.clone(),
            output_dir: out_dir.to_path_buf(),
            protected_dirs,
            theme_default: HtmlThemeDefault::System,
        })
        .map_err(|err| format!("导出年度报告 HTML 失败: {err}"))?;
        exported_path = Some(exported.html_path);
    }

    if args.json {
        let json = format_annual_report_json(&report)
            .map_err(|err| format!("序列化年度报告 JSON 失败: {err}"))?;
        println!("{json}");
    } else {
        print_summary(&report, exported_path.as_deref());
    }

    Ok(())
}

fn open_workspace_readonly_db(
    workspace: &Path,
    account_id: &str,
    protected_dirs: &mut Vec<PathBuf>,
) -> Result<AccountDb, String> {
    let db_dir = workspace.join("accounts").join(account_id).join("db");
    if !db_dir.is_dir() {
        return Err(format!("工作区已解密数据库目录不存在: {}", db_dir.display()));
    }
    protected_dirs.push(db_dir.clone());
    protected_dirs.push(workspace.join("accounts"));
    protected_dirs.push(workspace.join("config.json"));
    protected_dirs.push(workspace.join("providers"));
    let vault_meta = read_vault_metadata_and_v2_key(workspace, account_id)
        .ok()
        .map(|(meta, _)| meta);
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
        .map_or_else(|| infer_wxid(account_id), ToOwned::to_owned);
    let source_dir = vault_meta
        .as_ref()
        .and_then(|meta| infer_source_account_dir(Path::new(meta.db_storage_dir.trim())))
        .or_else(|| {
            plaintext_meta
                .as_ref()
                .and_then(|meta| meta.source_account_dir.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .filter(|p| p.is_dir());
    if let Some(src) = &source_dir {
        protected_dirs.push(src.clone());
    }

    AccountDb::open(AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.clone(),
        display_name: wxid,
        source_account_dir: source_dir,
        decrypted_db_dir: db_dir,
    })
    .map_err(|err| format!("只读打开账号数据库失败: {err}"))
}

fn infer_wxid(account_id: &str) -> String {
    let trimmed = account_id.trim();
    if let Some(pos) = trimmed.rfind('_') {
        let suffix = &trimmed[pos + 1..];
        if suffix.len() == 4 && suffix.chars().all(|c| c.is_ascii_alphanumeric()) {
            return trimmed[..pos].to_owned();
        }
    }
    trimmed.to_owned()
}

fn infer_source_account_dir(db_storage_dir: &Path) -> Option<PathBuf> {
    if db_storage_dir.as_os_str().is_empty() {
        return None;
    }
    let is_db_storage = db_storage_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("db_storage"));
    if is_db_storage {
        db_storage_dir.parent().map(Path::to_path_buf)
    } else {
        Some(db_storage_dir.to_path_buf())
    }
}

fn allocate_demo_temp_dir() -> Result<PathBuf, String> {
    let seq = ANNUAL_DEMO_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = env::temp_dir().join(format!(
        "chatfolio_annual_demo_{}_{}_{}",
        std::process::id(),
        ts,
        seq
    ));
    fs::create_dir_all(&dir).map_err(|err| format!("创建临时演示目录失败: {err}"))?;
    Ok(dir)
}

fn print_summary(report: &AnnualReportData, exported_html: Option<&Path>) {
    let mode_label = match report.mode {
        AnnualReportMode::Personal => "个人年度总览",
        AnnualReportMode::Duo => "双人对话年报",
    };
    println!(
        "[annual-report] {} · {} 年 · 账号 {}",
        mode_label, report.year, report.account_id
    );
    if let Some(peer) = &report.peer_title {
        println!("互动对象 : {peer}");
    }
    println!(
        "年度规模 : 总消息={} (发={}, 收={}), 活跃={}天, 最长连续={}天",
        report.total_messages,
        report.sent_messages,
        report.received_messages,
        report.active_days,
        report.longest_streak_days
    );
    println!(
        "作息画像 : {} · {}",
        report.schedule.chronotype_label, report.persona.title
    );
    if let Some(html) = exported_html {
        println!("分享导出 : {}", html.display());
    }
}

fn print_help() {
    println!("用法: chatfolio-cli annual-report [选项]");
    println!("  --workspace <dir>   工作区根目录");
    println!("  --account <id>      目标账号 ID");
    println!("  --year <YYYY>       可选：目标年份（默认最近有效年份）");
    println!("  --peer <session_id> 可选：指定双人/群聊对象（进入双人年报模式）");
    println!("  --include-folded    可选：个人模式下纳入折叠群聊");
    println!("  --out <dir>         可选：导出单文件 file:// 年度报告 HTML 到目标目录");
    println!("  --demo              使用 wxid_synthetic_* 合成账号生成年度报告");
    println!("  --json              输出完整年度报告 JSON");
}
