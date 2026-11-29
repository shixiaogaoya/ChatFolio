//! `fts` 子命令：离线全文检索索引构建、状态探测、短词检索与合成演示。

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use memotrace_core_db::synthetic::generate_synthetic_account;
use memotrace_core_db::{
    AccountBinding, AccountDb, DEFAULT_FTS_BATCH_SIZE, FtsIndex, FtsQuery, FtsSearchHit,
    FtsSearchResult, FtsSortOrder, FtsSyncOptions, FtsSyncPhase, FtsSyncProgress, TimelineCursor,
    validate_account_id,
};

use crate::parse_flag_value;

const DEFAULT_SEARCH_LIMIT: usize = 20;
static DEMO_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FtsSubcommand {
    Build,
    Search,
    Status,
    Demo,
}

#[derive(Default)]
struct BuildArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    rebuild: bool,
    batch_size: Option<usize>,
}

#[derive(Default)]
struct SearchArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    query: Option<String>,
    session: Option<String>,
    sender: Option<String>,
    kind: Option<String>,
    from_ts: Option<i64>,
    to_ts: Option<i64>,
    sort: FtsSortOrder,
    limit: Option<usize>,
    offset: usize,
    json: bool,
}

#[derive(Default)]
struct StatusArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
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
        "build" => FtsSubcommand::Build,
        "search" => FtsSubcommand::Search,
        "status" => FtsSubcommand::Status,
        "demo" => FtsSubcommand::Demo,
        other => {
            eprintln!("未知 fts 子命令: {other}");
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
        FtsSubcommand::Build => run_build(rest),
        FtsSubcommand::Search => run_search(rest),
        FtsSubcommand::Status => run_status(rest),
        FtsSubcommand::Demo => run_demo(rest),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("[fts] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run_build(args: &[String]) -> Result<(), String> {
    let mut parsed = BuildArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                parsed.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                parsed.account = Some(val);
            }
            "--rebuild" => parsed.rebuild = true,
            "--batch-size" => {
                let val = parse_flag_value(args, &mut idx, "--batch-size")?;
                let n = val
                    .parse::<usize>()
                    .map_err(|err| format!("--batch-size 必须为正整数: {err}"))?;
                if n == 0 {
                    return Err("--batch-size 不能为 0".to_owned());
                }
                parsed.batch_size = Some(n);
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    let workspace = parsed
        .workspace
        .as_deref()
        .ok_or_else(|| "缺少 --workspace <dir>".to_owned())?;
    let account_id = parsed
        .account
        .as_deref()
        .ok_or_else(|| "缺少 --account <account_id>".to_owned())?;
    validate_account_id(account_id).map_err(|err| err.to_string())?;

    let db_dir = workspace.join("accounts").join(account_id).join("db");
    let db = AccountDb::open_db_dir(&db_dir, account_id, None)
        .map_err(|err| format!("只读打开账号明文库失败: {err}"))?;

    let options = FtsSyncOptions {
        batch_size: parsed.batch_size.unwrap_or(DEFAULT_FTS_BATCH_SIZE),
        rebuild: parsed.rebuild,
    };
    let on_progress = |p: FtsSyncProgress| {
        if matches!(p.phase, FtsSyncPhase::Indexing | FtsSyncPhase::Validating) {
            println!(
                "[fts build] phase={:?} batch={} scanned={} indexed={}",
                p.phase, p.batch_count, p.scanned_messages, p.indexed_messages
            );
        }
    };

    let report = FtsIndex::sync(workspace, account_id, &db, &options, None, Some(&on_progress))
        .map_err(|err| format!("构建 fts.db 失败: {err}"))?;

    println!(
        "[fts build] 完成: account={}, rebuilt={}, batches={}, scanned={}, newly_indexed={}, total_indexed={}",
        report.account_id,
        report.rebuilt,
        report.batches_processed,
        report.scanned_messages,
        report.newly_indexed_messages,
        report.total_indexed_messages
    );
    Ok(())
}

fn run_search(args: &[String]) -> Result<(), String> {
    let mut parsed = SearchArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                parsed.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                parsed.account = Some(val);
            }
            "--query" => {
                let val = parse_flag_value(args, &mut idx, "--query")?;
                parsed.query = Some(val);
            }
            "--session" => {
                let val = parse_flag_value(args, &mut idx, "--session")?;
                parsed.session = Some(val);
            }
            "--sender" => {
                let val = parse_flag_value(args, &mut idx, "--sender")?;
                parsed.sender = Some(val);
            }
            "--kind" => {
                let val = parse_flag_value(args, &mut idx, "--kind")?;
                parsed.kind = Some(val);
            }
            "--from-ts" => {
                let val = parse_flag_value(args, &mut idx, "--from-ts")?;
                let ts = val
                    .parse::<i64>()
                    .map_err(|err| format!("--from-ts 必须为整数时间戳: {err}"))?;
                parsed.from_ts = Some(ts);
            }
            "--to-ts" => {
                let val = parse_flag_value(args, &mut idx, "--to-ts")?;
                let ts = val
                    .parse::<i64>()
                    .map_err(|err| format!("--to-ts 必须为整数时间戳: {err}"))?;
                parsed.to_ts = Some(ts);
            }
            "--sort" => {
                let val = parse_flag_value(args, &mut idx, "--sort")?;
                parsed.sort = match val.as_str() {
                    "timestamp_desc" => FtsSortOrder::TimestampDesc,
                    "relevance" => FtsSortOrder::Relevance,
                    other => return Err(format!("不支持的 --sort 值: {other}")),
                };
            }
            "--limit" => {
                let val = parse_flag_value(args, &mut idx, "--limit")?;
                let n = val
                    .parse::<usize>()
                    .map_err(|err| format!("--limit 必须为非负整数: {err}"))?;
                parsed.limit = Some(n);
            }
            "--offset" => {
                let val = parse_flag_value(args, &mut idx, "--offset")?;
                let n = val
                    .parse::<usize>()
                    .map_err(|err| format!("--offset 必须为非负整数: {err}"))?;
                parsed.offset = n;
            }
            "--json" => parsed.json = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    let workspace = parsed
        .workspace
        .as_deref()
        .ok_or_else(|| "缺少 --workspace <dir>".to_owned())?;
    let account_id = parsed
        .account
        .as_deref()
        .ok_or_else(|| "缺少 --account <account_id>".to_owned())?;
    validate_account_id(account_id).map_err(|err| err.to_string())?;

    if parsed.query.is_none() && parsed.sender.is_none() {
        return Err("请至少提供 --query <text> 或 --sender <text>".to_owned());
    }

    let query = FtsQuery {
        query: parsed.query.unwrap_or_default(),
        session_id: parsed.session,
        sender_query: parsed.sender,
        kind: parsed.kind,
        start_timestamp: parsed.from_ts,
        end_timestamp: parsed.to_ts,
        sort_by: parsed.sort,
        limit: parsed.limit.unwrap_or(DEFAULT_SEARCH_LIMIT),
        offset: parsed.offset,
    };

    let result = FtsIndex::search_readonly(workspace, account_id, &query)
        .map_err(|err| format!("执行只读全文检索失败: {err}"))?;

    if parsed.json {
        println!("{}", format_search_result_json(&result));
    } else {
        print_search_result_text(&result);
    }
    Ok(())
}

fn run_status(args: &[String]) -> Result<(), String> {
    let mut parsed = StatusArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                parsed.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                parsed.account = Some(val);
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    let workspace = parsed
        .workspace
        .as_deref()
        .ok_or_else(|| "缺少 --workspace <dir>".to_owned())?;
    let account_id = parsed
        .account
        .as_deref()
        .ok_or_else(|| "缺少 --account <account_id>".to_owned())?;
    validate_account_id(account_id).map_err(|err| err.to_string())?;

    let db_dir = workspace.join("accounts").join(account_id).join("db");
    let maybe_db = if db_dir.is_dir() {
        AccountDb::open_db_dir(&db_dir, account_id, None).ok()
    } else {
        None
    };

    let status = FtsIndex::status_readonly(workspace, account_id, maybe_db.as_ref())
        .map_err(|err| format!("读取 fts.db 状态失败: {err}"))?;

    println!(
        "[fts status] account={}, exists={}, indexed={}, scanned={}, watermarks={}, bytes={}, needs_update={}, schema={:?}, tokenizer={:?}",
        status.account_id,
        status.exists,
        status.indexed_messages,
        status.scanned_messages,
        status.table_watermarks_count,
        status.db_byte_len,
        status.needs_update,
        status.schema_version,
        status.tokenizer_version
    );
    Ok(())
}

fn run_demo(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err(format!("demo 子命令不接受额外参数: {}", args.join(" ")));
    }

    let demo_guard = create_exclusive_temp_dir("memotrace_fts_demo")?;
    let demo_root = demo_guard.path().to_path_buf();

    let synth = generate_synthetic_account(&demo_root)
        .map_err(|err| format!("生成合成账号失败: {err}"))?;
    let workspace_dir = demo_root.join("workspace");
    let binding = AccountBinding {
        account_id: synth.account_id.clone(),
        wxid: synth.wxid.clone(),
        display_name: synth.wxid.clone(),
        source_account_dir: Some(synth.source_account_dir.clone()),
        decrypted_db_dir: synth.decrypted_db_dir.clone(),
    };
    let db = AccountDb::open(binding).map_err(|err| format!("只读打开合成账号库失败: {err}"))?;

    // 1. 协作式取消 + 断点续建验证
    let cancel = AtomicBool::new(false);
    let cancel_after_one = |p: FtsSyncProgress| {
        if p.phase == FtsSyncPhase::Indexing && p.batch_count >= 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let partial = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 4,
            rebuild: false,
        },
        Some(&cancel),
        Some(&cancel_after_one),
    )
    .map_err(|err| format!("演示增量中断失败: {err}"))?;

    let resumed = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 4,
            rebuild: false,
        },
        None,
        None,
    )
    .map_err(|err| format!("演示断点续建失败: {err}"))?;

    println!(
        "[fts demo] 增量构建与断点续建通过: partial_scanned={}, total_scanned={}, total_indexed={}",
        partial.scanned_messages, resumed.scanned_messages, resumed.total_indexed_messages
    );

    // 2. 1-2 字 CJK 短词与英数词检索验证
    run_demo_queries(&workspace_dir, &synth.account_id)?;

    // 3. 原子全量重建与锚点上下文窗口验证
    run_demo_rebuild_and_around(&workspace_dir, &synth.account_id, &synth.group_session_id, &db)?;

    drop(db);
    drop(demo_guard);
    if demo_root.exists() {
        return Err(format!("临时演示目录未清理: {}", demo_root.display()));
    }
    println!("[fts demo] 临时目录已清理完成");
    Ok(())
}

fn run_demo_queries(workspace_dir: &Path, account_id: &str) -> Result<(), String> {
    for (label, query_text, kind_filter) in [
        ("1字CJK(会)", "会", None),
        ("2字CJK(开会)", "开会", None),
        ("2字CJK(架构)", "架构", None),
        ("ASCII文件(pdf)", "pdf", Some("file")),
        ("英数混合(sqlcipher 4)", "sqlcipher 4", None),
    ] {
        let res = FtsIndex::search_readonly(
            workspace_dir,
            account_id,
            &FtsQuery {
                query: query_text.to_owned(),
                kind: kind_filter.map(str::to_owned),
                ..Default::default()
            },
        )
        .map_err(|err| format!("演示检索 {label} 失败: {err}"))?;
        if res.total_hits == 0 {
            return Err(format!("演示检索 `{label}` 预期至少命中 1 条，实际为 0"));
        }
        let preview = render_snippet_inline(&res.hits[0]);
        println!(
            "[fts demo] {label} -> hits={}, top_kind={}, snippet={preview}",
            res.total_hits, res.hits[0].kind
        );
    }
    Ok(())
}

fn run_demo_rebuild_and_around(
    workspace_dir: &Path,
    account_id: &str,
    group_session_id: &str,
    db: &AccountDb,
) -> Result<(), String> {
    let rebuilt = FtsIndex::rebuild_atomic(
        workspace_dir,
        account_id,
        db,
        &FtsSyncOptions {
            batch_size: 8,
            rebuild: true,
        },
        None,
        None,
    )
    .map_err(|err| format!("演示原子重建失败: {err}"))?;
    let status = FtsIndex::status_readonly(workspace_dir, account_id, Some(db))
        .map_err(|err| format!("读取演示状态失败: {err}"))?;

    let group_msgs = db
        .read_session_messages(group_session_id, None, 10)
        .map_err(|err| format!("读取群聊消息失败: {err}"))?;
    let mid = group_msgs
        .messages
        .get(4)
        .ok_or_else(|| "合成群聊消息条数不足".to_owned())?;
    let around = db
        .get_session_messages_around(
            group_session_id,
            &TimelineCursor {
                timestamp: mid.record.timestamp,
                local_id: mid.record.local_id,
                shard: Some(mid.shard.clone()),
            },
            2,
            2,
        )
        .map_err(|err| format!("锚点上下文查询失败: {err}"))?;
    if !around.anchor_found || around.messages.len() != 5 {
        return Err("演示锚点上下文窗口条数不符合预期".to_owned());
    }

    println!(
        "[fts demo] 原子重建与上下文锚点通过: rebuilt={}, indexed={}, needs_update={}, around_count={}",
        rebuilt.rebuilt, status.indexed_messages, status.needs_update, around.messages.len()
    );
    Ok(())
}

fn print_search_result_text(result: &FtsSearchResult) {
    println!(
        "[fts search] total_hits={}, returned={}, has_more={}",
        result.total_hits,
        result.hits.len(),
        result.has_more
    );
    for hit in &result.hits {
        println!(
            "  - [{} #{}] ts={} session={} sender={}({}) kind={} | {}",
            hit.shard,
            hit.local_id,
            hit.timestamp,
            hit.session_id,
            hit.sender_name,
            hit.sender_id,
            hit.kind,
            render_snippet_inline(hit)
        );
    }
}

fn render_snippet_inline(hit: &FtsSearchHit) -> String {
    let mut out = String::new();
    for seg in &hit.snippet_segments {
        if seg.highlighted {
            out.push('[');
            out.push_str(&seg.text);
            out.push(']');
        } else {
            out.push_str(&seg.text);
        }
    }
    out
}

fn format_search_result_json(result: &FtsSearchResult) -> String {
    let mut out = String::from("{");
    let _ = write!(
        out,
        "\"total_hits\":{},\"has_more\":{},\"hits\":[",
        result.total_hits, result.has_more
    );
    for (idx, hit) in result.hits.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"shard\":\"{}\",\"local_id\":{},\"server_id\":{},\"session_id\":\"{}\",\"sender_id\":\"{}\",\"sender_name\":\"{}\",\"timestamp\":{},\"kind\":\"{}\",\"rank\":{:.6},\"snippet_segments\":[",
            json_escape(&hit.shard),
            hit.local_id,
            hit.server_id,
            json_escape(&hit.session_id),
            json_escape(&hit.sender_id),
            json_escape(&hit.sender_name),
            hit.timestamp,
            json_escape(&hit.kind),
            hit.rank
        );
        for (seg_idx, seg) in hit.snippet_segments.iter().enumerate() {
            if seg_idx > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"text\":\"{}\",\"highlighted\":{}}}",
                json_escape(&seg.text),
                seg.highlighted
            );
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

fn json_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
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
        let seq = DEMO_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("{prefix}_{pid}_{nanos}_{seq}_{attempt}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(TempDirGuard(dir)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("创建临时演示目录失败: {err}")),
        }
    }
    Err("创建唯一临时演示目录重试次数耗尽".to_owned())
}

pub fn print_help() {
    println!("用法: memotrace-cli fts <子命令> [选项]");
    println!("  build   --workspace <dir> --account <id> [--rebuild] [--batch-size <n>]");
    println!("  search  --workspace <dir> --account <id> --query <text> [--session <id>] [--sender <text>] [--kind <kind>] [--from-ts <ts>] [--to-ts <ts>] [--sort timestamp_desc|relevance] [--limit <n>] [--offset <n>] [--json]");
    println!("  status  --workspace <dir> --account <id>");
    println!("  demo    在系统临时目录生成合成账号并离线验证增量/重建/短词检索/上下文锚点与清理");
}
