//! `stats` 子命令：纯离线聊天统计、热力图汇总、连续天数与中文词云报告。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountBinding, AccountDb, ChatStatsQuery, ChatStatsReport, compute_chat_stats,
    format_chat_stats_json, read_plaintext_import_metadata,
};
use chatfolio_core_key::{read_vault_metadata_and_v2_key, validate_account_id};

use crate::parse_flag_value;

static STATS_DEMO_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct StatsCliArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    sessions: Vec<String>,
    since: Option<i64>,
    until: Option<i64>,
    include_folded: bool,
    top_contacts: Option<usize>,
    top_words: Option<usize>,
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
            eprintln!("[stats] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<StatsCliArgs, String> {
    let mut out = StatsCliArgs::default();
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
            "--session" => {
                let val = parse_flag_value(args, &mut idx, "--session")?;
                out.sessions.push(val);
            }
            "--since" => {
                let val = parse_flag_value(args, &mut idx, "--since")?;
                let parsed = val
                    .parse::<i64>()
                    .map_err(|err| format!("--since 必须为整数时间戳: {err}"))?;
                out.since = Some(parsed);
            }
            "--until" => {
                let val = parse_flag_value(args, &mut idx, "--until")?;
                let parsed = val
                    .parse::<i64>()
                    .map_err(|err| format!("--until 必须为整数时间戳: {err}"))?;
                out.until = Some(parsed);
            }
            "--top" => {
                let val = parse_flag_value(args, &mut idx, "--top")?;
                let parsed = val
                    .parse::<usize>()
                    .map_err(|err| format!("--top 必须为正整数: {err}"))?;
                out.top_contacts = Some(parsed);
            }
            "--words" => {
                let val = parse_flag_value(args, &mut idx, "--words")?;
                let parsed = val
                    .parse::<usize>()
                    .map_err(|err| format!("--words 必须为正整数: {err}"))?;
                out.top_words = Some(parsed);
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

fn execute(args: &StatsCliArgs) -> Result<(), String> {
    let query = ChatStatsQuery {
        session_ids: if args.sessions.is_empty() {
            None
        } else {
            Some(args.sessions.clone())
        },
        start_timestamp: args.since,
        end_timestamp: args.until,
        include_folded_groups: args.include_folded,
        top_contacts_limit: args.top_contacts,
        top_words_limit: args.top_words,
    };

    let _demo_guard: Option<TempDemoDirGuard>;
    let db = if args.demo {
        let dir = allocate_demo_temp_dir()?;
        let synth =
            generate_synthetic_account(&dir).map_err(|err| format!("生成合成账号失败: {err}"))?;
        _demo_guard = Some(TempDemoDirGuard(dir));
        let binding = AccountBinding {
            account_id: synth.account_id,
            wxid: synth.wxid.clone(),
            display_name: synth.wxid,
            source_account_dir: Some(synth.source_account_dir),
            decrypted_db_dir: synth.decrypted_db_dir,
        };
        AccountDb::open(binding).map_err(|err| format!("只读打开合成账号库失败: {err}"))?
    } else {
        _demo_guard = None;
        let workspace = args.workspace.as_deref().ok_or("缺少 --workspace")?;
        let account_id = args.account.as_deref().ok_or("缺少 --account")?;
        validate_account_id(account_id).map_err(|err| format!("账号标识非法: {err}"))?;
        open_workspace_readonly_db(workspace, account_id)?
    };

    let report = compute_chat_stats(&db, &query, None)
        .map_err(|err| format!("执行离线聊天统计失败: {err}"))?;

    if args.json {
        let json = format_chat_stats_json(&report)
            .map_err(|err| format!("序列化统计 JSON 失败: {err}"))?;
        println!("{json}");
    } else {
        print_human_summary(&report);
    }

    Ok(())
}

fn open_workspace_readonly_db(workspace: &Path, account_id: &str) -> Result<AccountDb, String> {
    let db_dir = workspace.join("accounts").join(account_id).join("db");
    if !db_dir.is_dir() {
        return Err(format!("工作区已解密数据库目录不存在: {}", db_dir.display()));
    }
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
        .map_or_else(|| infer_wxid_from_account_id(account_id), ToOwned::to_owned);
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

    AccountDb::open(AccountBinding {
        account_id: account_id.to_owned(),
        wxid: wxid.clone(),
        display_name: wxid,
        source_account_dir: source_dir,
        decrypted_db_dir: db_dir,
    })
    .map_err(|err| format!("只读打开账号数据库失败: {err}"))
}

fn infer_wxid_from_account_id(account_id: &str) -> String {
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
    let seq = STATS_DEMO_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = env::temp_dir().join(format!(
        "chatfolio_stats_demo_{}_{}_{}",
        std::process::id(),
        ts,
        seq
    ));
    fs::create_dir_all(&dir).map_err(|err| format!("创建临时演示目录失败: {err}"))?;
    Ok(dir)
}

fn print_human_summary(report: &ChatStatsReport) {
    let ov = &report.overview;
    let ratio_whole = ov.sent_ratio_x10 / 10;
    let ratio_frac = ov.sent_ratio_x10 % 10;
    println!("[stats] 账号: {}", report.account_id);
    println!(
        "总览   : 消息={} (发出={}, 收到={}, 系统={}, 收发占比={ratio_whole}.{ratio_frac}%)",
        ov.total_messages, ov.sent_messages, ov.received_messages, ov.system_messages
    );
    println!(
        "活跃度 : 会话={} (私聊={}, 群聊={}), 活跃天数={}, 累计字符={}",
        ov.active_sessions, ov.direct_sessions, ov.group_sessions, ov.active_days, ov.total_text_chars
    );
    println!(
        "连续性 : 最长连续={}天, 最近连续={}天, 峰值日={}",
        report.streaks.longest_streak_days,
        report.streaks.current_streak_days,
        report
            .streaks
            .busiest_day
            .as_ref()
            .map_or_else(|| "无".to_owned(), |d| format!("{} ({}条)", d.date, d.count))
    );
    if !report.top_contacts.is_empty() {
        println!("Top 会话:");
        for item in report.top_contacts.iter().take(5) {
            println!("  - {} : {} 条", item.title, item.total_messages);
        }
    }
    if !report.word_cloud.is_empty() {
        let preview: Vec<String> = report
            .word_cloud
            .iter()
            .take(8)
            .map(|w| format!("{}({})", w.word, w.count))
            .collect();
        println!("高频词云: {}", preview.join(", "));
    }
}

fn print_help() {
    println!("用法: chatfolio-cli stats [选项]");
    println!("  --workspace <dir>   工作区根目录");
    println!("  --account <id>      目标账号 ID");
    println!("  --session <id>      可选：限定统计指定会话（可多次传入）");
    println!("  --since <ts>        可选：起始 Unix 时间戳");
    println!("  --until <ts>        可选：结束 Unix 时间戳");
    println!("  --include-folded    可选：纳入折叠群聊");
    println!("  --top <n>           可选：联系人排行上限（默认 15）");
    println!("  --words <n>         可选：词云词条上限（默认 60）");
    println!("  --demo              使用 wxid_synthetic_* 合成账号生成脱敏统计");
    println!("  --json              输出完整结构化 JSON 统计报告");
}
