//! `ai-corpus` 子命令：对话切窗、连发合并、可配置隐私脱敏与 `ChatML` / `ShareGPT` / `Prompt` 包导出。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{AccountBinding, AccountDb, read_plaintext_import_metadata};
use chatfolio_core_export::{
    AiCorpusExportRequest, AiCorpusFormat, AiCorpusOptions, ExportAccountSource,
    PrivacyRedactionConfig, build_ai_corpus_preview, export_accounts_ai_corpus,
    format_ai_corpus_preview_json, format_ai_corpus_report_json,
};
use chatfolio_core_key::{read_vault_metadata_and_media_keys, validate_account_id};
use chatfolio_core_media::AccountMediaCache;

use crate::parse_flag_value;

static CORPUS_DEMO_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
struct AiCorpusCliArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    out_dir: Option<PathBuf>,
    format: AiCorpusFormat,
    sessions: Vec<String>,
    since: Option<i64>,
    until: Option<i64>,
    gap_mins: Option<i64>,
    burst_secs: Option<i64>,
    keep_system: bool,
    keep_media: bool,
    no_anonymize: bool,
    redact_urls: bool,
    custom_redact: Vec<String>,
    preview: bool,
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
            eprintln!("[ai-corpus] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<AiCorpusCliArgs, String> {
    let mut out = AiCorpusCliArgs::default();
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => out.workspace = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--workspace")?)),
            "--account" => out.account = Some(parse_flag_value(args, &mut idx, "--account")?),
            "--out" => out.out_dir = Some(PathBuf::from(parse_flag_value(args, &mut idx, "--out")?)),
            "--format" => {
                let raw = parse_flag_value(args, &mut idx, "--format")?;
                out.format = match raw.to_ascii_lowercase().as_str() {
                    "chatml" | "chatml_jsonl" => AiCorpusFormat::ChatMlJsonl,
                    "sharegpt" | "sharegpt_jsonl" => AiCorpusFormat::ShareGptJsonl,
                    "prompt" | "prompt_bundle" => AiCorpusFormat::PromptBundle,
                    other => return Err(format!("不支持的语料格式 `{other}` (可选 chatml | sharegpt | prompt)")),
                };
            }
            "--session" => out.sessions.push(parse_flag_value(args, &mut idx, "--session")?),
            "--since" => {
                let v = parse_flag_value(args, &mut idx, "--since")?;
                out.since = Some(v.parse::<i64>().map_err(|e| format!("--since 非法: {e}"))?);
            }
            "--until" => {
                let v = parse_flag_value(args, &mut idx, "--until")?;
                out.until = Some(v.parse::<i64>().map_err(|e| format!("--until 非法: {e}"))?);
            }
            "--gap-mins" => {
                let v = parse_flag_value(args, &mut idx, "--gap-mins")?;
                out.gap_mins = Some(v.parse::<i64>().map_err(|e| format!("--gap-mins 非法: {e}"))?);
            }
            "--burst-secs" => {
                let v = parse_flag_value(args, &mut idx, "--burst-secs")?;
                out.burst_secs = Some(v.parse::<i64>().map_err(|e| format!("--burst-secs 非法: {e}"))?);
            }
            "--custom-redact" => out.custom_redact.push(parse_flag_value(args, &mut idx, "--custom-redact")?),
            "--keep-system" => out.keep_system = true,
            "--keep-media" => out.keep_media = true,
            "--no-anonymize" => out.no_anonymize = true,
            "--redact-urls" => out.redact_urls = true,
            "--preview" => out.preview = true,
            "--demo" => out.demo = true,
            "--json" => out.json = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    if !out.demo && (out.workspace.is_none() || out.account.is_none()) {
        return Err("请指定 --demo，或同时提供 --workspace <dir> --account <id|all>".to_owned());
    }
    if out.demo && (out.workspace.is_some() || out.account.is_some()) {
        return Err("--demo 与 --workspace/--account 不可混用".to_owned());
    }
    if let Some(gap) = out.gap_mins
        && gap < 1
    {
        return Err("--gap-mins 必须为大于 0 的整数".to_owned());
    }
    if let Some(burst) = out.burst_secs
        && burst < 0
    {
        return Err("--burst-secs 必须为非负整数".to_owned());
    }
    if !out.preview && out.out_dir.is_none() {
        return Err("导出模式必须指定 --out <dir>（或传入 --preview 执行只读预览）".to_owned());
    }

    Ok(out)
}

fn execute(args: &AiCorpusCliArgs) -> Result<(), String> {
    let options = build_options(args);
    let session_ids = (!args.sessions.is_empty()).then(|| args.sessions.clone());

    let _demo_guard: Option<TempDemoDirGuard>;
    let sources = if args.demo {
        let dir = allocate_demo_temp_dir()?;
        let synth = generate_synthetic_account(&dir)
            .map_err(|err| format!("生成合成账号失败: {err}"))?;
        _demo_guard = Some(TempDemoDirGuard(dir));
        let db = AccountDb::open(AccountBinding {
            account_id: synth.account_id.clone(),
            wxid: synth.wxid.clone(),
            display_name: "我(合成账号)".to_owned(),
            source_account_dir: Some(synth.source_account_dir.clone()),
            decrypted_db_dir: synth.decrypted_db_dir.clone(),
        })
        .map_err(|err| format!("打开合成 AccountDb 失败: {err}"))?;
        let media_cache = AccountMediaCache::open_existing(
            synth.root_dir.join("workspace"),
            &synth.account_id,
        )
        .map_err(|err| format!("绑定媒体缓存失败: {err}"))?;
        vec![ExportAccountSource {
            account_id: synth.account_id,
            wxid: synth.wxid,
            display_name: "我(合成账号)".to_owned(),
            db,
            media_cache,
            source_account_dir: Some(synth.source_account_dir),
            v2_key: None,
            emoticon_key: None,
            ffmpeg_path: None,
            workspace_db_dir: synth.decrypted_db_dir,
        }]
    } else {
        _demo_guard = None;
        let ws = args.workspace.as_deref().ok_or("缺少 --workspace")?;
        let acc = args.account.as_deref().ok_or("缺少 --account")?;
        load_workspace_sources(ws, acc)?
    };

    if args.preview {
        let preview = build_ai_corpus_preview(
            &sources,
            session_ids.as_deref(),
            args.since,
            args.until,
            &options,
            5,
            None,
        )
        .map_err(|err| format!("生成脱敏预览失败: {err}"))?;
        if args.json {
            let json = format_ai_corpus_preview_json(&preview)
                .map_err(|err| format!("序列化预览 JSON 失败: {err}"))?;
            println!("{json}");
        } else {
            println!(
                "[ai-corpus preview] 窗口={} 轮数={} 估算Tokens={} 脱敏总命中={}",
                preview.total_windows,
                preview.total_turns,
                preview.estimated_tokens,
                preview.redaction_stats.total_redactions()
            );
        }
        return Ok(());
    }

    let out_dir = args.out_dir.clone().ok_or("缺少 --out")?;
    let report = export_accounts_ai_corpus(
        &AiCorpusExportRequest {
            accounts: sources,
            output_dir: out_dir,
            session_ids,
            start_timestamp: args.since,
            end_timestamp: args.until,
            options,
        },
        None,
        None,
    )
    .map_err(|err| format!("导出 AI 语料失败: {err}"))?;

    if args.json {
        let json = format_ai_corpus_report_json(&report)
            .map_err(|err| format!("序列化报告 JSON 失败: {err}"))?;
        println!("{json}");
    } else {
        println!(
            "[ai-corpus] 格式={} 窗口={} 轮数={} 估算Tokens={} 脱敏命中={} 输出={}",
            report.format.as_str(),
            report.window_count,
            report.turn_count,
            report.estimated_tokens,
            report.redaction_stats.total_redactions(),
            report.primary_output_path.display()
        );
    }

    Ok(())
}

fn build_options(args: &AiCorpusCliArgs) -> AiCorpusOptions {
    let redaction = PrivacyRedactionConfig {
        anonymize_names: !args.no_anonymize,
        redact_urls: args.redact_urls,
        custom_keywords: args.custom_redact.clone(),
        ..PrivacyRedactionConfig::default()
    };

    AiCorpusOptions {
        format: args.format,
        session_gap_secs: args.gap_mins.unwrap_or(30).saturating_mul(60),
        burst_merge_secs: args.burst_secs.unwrap_or(120),
        filter_system_noise: !args.keep_system,
        filter_media_only: !args.keep_media,
        redaction,
        ..AiCorpusOptions::default()
    }
}

fn load_workspace_sources(workspace: &Path, spec: &str) -> Result<Vec<ExportAccountSource>, String> {
    let accounts_root = workspace.join("accounts");
    let target_ids: Vec<String> = if spec.eq_ignore_ascii_case("all") {
        let mut ids = Vec::new();
        let entries = fs::read_dir(&accounts_root)
            .map_err(|err| format!("读取工作区账号目录失败: {err}"))?;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("db").is_dir()
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && validate_account_id(name).is_ok()
            {
                ids.push(name.to_owned());
            }
        }
        ids.sort();
        ids
    } else {
        spec.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| {
                validate_account_id(id).map_err(|e| format!("账号标识非法 `{id}`: {e}"))?;
                Ok(id.to_owned())
            })
            .collect::<Result<Vec<_>, String>>()?
    };

    if target_ids.is_empty() {
        return Err("未找到任何可用的工作区已解密账号".to_owned());
    }

    let mut out = Vec::with_capacity(target_ids.len());
    for id in target_ids {
        let db_dir = accounts_root.join(&id).join("db");
        if !db_dir.is_dir() {
            return Err(format!("工作区已解密数据库目录不存在: {}", db_dir.display()));
        }
        let meta = read_vault_metadata_and_media_keys(workspace, &id)
            .ok()
            .map(|res| res.0);
        let plaintext_meta = read_plaintext_import_metadata(workspace, &id)
            .ok()
            .flatten();
        let wxid = meta
            .as_ref()
            .map(|m| m.wxid.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                plaintext_meta
                    .as_ref()
                    .map(|m| m.wxid.trim())
                    .filter(|s| !s.is_empty())
            })
            .map_or_else(|| id.clone(), ToOwned::to_owned);
        let source_account_dir = meta
            .as_ref()
            .and_then(|m| infer_source_account_dir(Path::new(m.db_storage_dir.trim())))
            .or_else(|| {
                plaintext_meta
                    .as_ref()
                    .and_then(|m| m.source_account_dir.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            })
            .filter(|p| p.is_dir());
        let db = AccountDb::open(AccountBinding {
            account_id: id.clone(),
            wxid: wxid.clone(),
            display_name: wxid.clone(),
            source_account_dir: source_account_dir.clone(),
            decrypted_db_dir: db_dir.clone(),
        })
        .map_err(|err| format!("只读打开账号 `{id}` 失败: {err}"))?;
        let media_cache = AccountMediaCache::open_existing(workspace, &id)
            .map_err(|err| format!("绑定账号 `{id}` 媒体缓存失败: {err}"))?;
        out.push(ExportAccountSource {
            account_id: id,
            wxid,
            display_name: "我".to_owned(),
            db,
            media_cache,
            source_account_dir,
            v2_key: None,
            emoticon_key: None,
            ffmpeg_path: None,
            workspace_db_dir: db_dir,
        });
    }
    Ok(out)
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
    let seq = CORPUS_DEMO_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = env::temp_dir().join(format!(
        "chatfolio_corpus_demo_{}_{}_{}",
        std::process::id(),
        ts,
        seq
    ));
    fs::create_dir_all(&dir).map_err(|err| format!("创建临时演示目录失败: {err}"))?;
    Ok(dir)
}

fn print_help() {
    println!("用法: chatfolio-cli ai-corpus [选项]");
    println!("  --workspace <dir>         工作区根目录");
    println!("  --account <id[,id2]|all>  目标账号 ID 或 all");
    println!("  --out <dir>               语料导出输出目录");
    println!("  --format <fmt>            chatml | sharegpt | prompt（默认 chatml）");
    println!("  --session <id>            可选：限定会话 ID");
    println!("  --since <ts>              可选：起始 Unix 时间戳（含，支持秒或毫秒）");
    println!("  --until <ts>              可选：结束 Unix 时间戳（含，支持秒或毫秒）");
    println!("  --gap-mins <n>            对话切窗静默间隔分钟（默认 30）");
    println!("  --burst-secs <n>          同人连发合并窗口秒数（默认 120）");
    println!("  --custom-redact <word>    追加自定义脱敏词");
    println!("  --redact-urls             额外脱敏文本内 HTTP(S) 链接");
    println!("  --no-anonymize            关闭参与者名称匿名化");
    println!("  --keep-system             保留系统通知消息");
    println!("  --keep-media              保留纯媒体占位消息");
    println!("  --preview                 仅只读预览窗口、脱敏计数与 Token 估算");
    println!("  --demo                    使用 wxid_synthetic_* 合成账号测试");
    println!("  --json                    输出 JSON 格式预览或报告");
}
