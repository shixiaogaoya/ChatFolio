//! `inspect-db` 子命令：多账号只读探测、合成测试账号巡检与富消息/附属库展示。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountBinding, AccountDb, DiscoverConfig, ParsedContent, RichMessageRecord,
    discover_accounts, open_offline_source, read_plaintext_import_metadata,
};
use chatfolio_core_key::{read_vault_metadata_and_v2_key, validate_account_id};

use crate::parse_flag_value;

const DEFAULT_LIMIT: usize = 20;

#[derive(Default)]
struct InspectDbArgs {
    workspace: Option<PathBuf>,
    account: Option<String>,
    source: Option<PathBuf>,
    session: Option<String>,
    limit: Option<usize>,
    synthesize_demo: Option<PathBuf>,
    discover: bool,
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
            eprintln!("[inspect-db] 失败: {msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<InspectDbArgs, String> {
    let mut out = InspectDbArgs::default();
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
            "--source" => {
                let val = parse_flag_value(args, &mut idx, "--source")?;
                out.source = Some(PathBuf::from(val));
            }
            "--session" => {
                let val = parse_flag_value(args, &mut idx, "--session")?;
                out.session = Some(val);
            }
            "--limit" => {
                let val = parse_flag_value(args, &mut idx, "--limit")?;
                let parsed = val
                    .parse::<usize>()
                    .map_err(|err| format!("--limit 必须为非负整数: {err}"))?;
                out.limit = Some(parsed);
            }
            "--synthesize-demo" => {
                let val = parse_flag_value(args, &mut idx, "--synthesize-demo")?;
                out.synthesize_demo = Some(PathBuf::from(val));
            }
            "--discover" => out.discover = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    if args.is_empty() {
        out.discover = true;
    }

    if out.synthesize_demo.is_some() && (out.workspace.is_some() || out.account.is_some()) {
        return Err("--synthesize-demo 与 --workspace/--account 不可混用".to_owned());
    }

    if !out.discover
        && out.synthesize_demo.is_none()
        && (out.workspace.is_none() || out.account.is_none())
    {
        return Err(
            "请指定 --discover、--synthesize-demo <dir>，或同时提供 --workspace <dir> --account <id>"
                .to_owned(),
        );
    }

    Ok(out)
}

fn execute(args: &InspectDbArgs) -> Result<(), String> {
    let limit = args.limit.unwrap_or(DEFAULT_LIMIT);

    if args.discover {
        return run_discover(args.workspace.as_deref(), args.source.as_deref());
    }

    if let Some(demo_dir) = args.synthesize_demo.as_deref() {
        let ws = generate_synthetic_account(demo_dir)
            .map_err(|err| format!("生成合成账号失败: {err}"))?;
        println!("[inspect-db] 已现场生成零真实隐私合成账号: {}", ws.root_dir.display());
        let binding = AccountBinding {
            account_id: ws.account_id.clone(),
            wxid: ws.wxid.clone(),
            display_name: ws.wxid,
            source_account_dir: Some(ws.source_account_dir),
            decrypted_db_dir: ws.decrypted_db_dir,
        };
        let db = AccountDb::open(binding).map_err(|err| format!("只读打开合成账号库失败: {err}"))?;
        return print_account_inspection(&db, args.session.as_deref(), limit);
    }

    let db = open_workspace_inspect_db(args)?;
    print_account_inspection(&db, args.session.as_deref(), limit)
}

fn open_workspace_inspect_db(args: &InspectDbArgs) -> Result<AccountDb, String> {
    let Some(workspace) = args.workspace.as_deref() else {
        return Err("缺少 --workspace".to_owned());
    };
    let Some(account_id) = args.account.as_deref() else {
        return Err("缺少 --account".to_owned());
    };
    validate_account_id(account_id).map_err(|err| format!("账号标识非法: {err}"))?;

    let accounts_dir = workspace.join("accounts");
    let decrypted_db_dir = accounts_dir.join(account_id).join("db");
    let vault_meta = read_vault_metadata_and_v2_key(workspace, account_id)
        .ok()
        .map(|(meta, _)| meta);
    let plaintext_meta = read_plaintext_import_metadata(workspace, account_id)
        .ok()
        .flatten();
    let resolved_wxid = vault_meta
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

    match args.source.as_deref() {
        Some(src) if is_direct_account_dir(src) => AccountDb::open(AccountBinding {
            account_id: account_id.to_owned(),
            wxid: resolved_wxid.clone(),
            display_name: resolved_wxid,
            source_account_dir: Some(src.to_path_buf()),
            decrypted_db_dir,
        }),
        Some(src) => {
            let mut binding = open_offline_source(src, Some(account_id), &accounts_dir)
                .map_err(|err| format!("绑定离线数据源失败: {err}"))?;
            if decrypted_db_dir.is_dir() {
                binding.decrypted_db_dir = decrypted_db_dir;
            }
            AccountDb::open(binding)
        }
        None => {
            let inferred_source = vault_meta
                .as_ref()
                .and_then(|meta| {
                    let p = Path::new(meta.db_storage_dir.trim());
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
                    None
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
            AccountDb::open(AccountBinding {
                account_id: account_id.to_owned(),
                wxid: resolved_wxid.clone(),
                display_name: resolved_wxid,
                source_account_dir: inferred_source,
                decrypted_db_dir,
            })
        }
    }
    .map_err(|err| format!("只读打开账号库失败: {err}"))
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

fn is_direct_account_dir(path: &Path) -> bool {
    path.join("db_storage").is_dir() || path.join("msg").is_dir()
}

fn run_discover(workspace: Option<&Path>, source_root: Option<&Path>) -> Result<(), String> {
    let accounts_dir = workspace.map(|w| w.join("accounts"));
    let mut cfg = if let Some(root) = source_root {
        DiscoverConfig {
            include_windows_defaults: false,
            include_windows_registry: false,
            extra_xwechat_roots: vec![root.to_path_buf()],
            config_paths: Vec::new(),
            workspace_accounts_dir: accounts_dir,
        }
    } else {
        DiscoverConfig::standard(accounts_dir)
    };
    if let Some(ws) = workspace {
        let cfg_file = ws.join("config.json");
        if cfg_file.is_file() {
            cfg.config_paths.push(cfg_file);
        }
    }

    let discovered =
        discover_accounts(&cfg).map_err(|err| format!("只读探测候选微信账号失败: {err}"))?;
    println!("[inspect-db] 只读探测候选微信账号: {} 个", discovered.len());
    for item in discovered {
        let decrypted = item
            .decrypted_db_dir
            .as_ref()
            .map_or_else(|| "none".to_owned(), |p| p.display().to_string());
        println!(
            "  - account_id={}, wxid={}, source={:?}, has_db_storage={}, has_decrypted_db={}, source_dir={}, decrypted_dir={decrypted}",
            item.account_id,
            item.profile.wxid,
            item.source_kind,
            item.has_source_db_storage,
            item.has_decrypted_db,
            item.source_account_dir.display()
        );
    }
    Ok(())
}

fn print_account_inspection(
    db: &AccountDb,
    session_filter: Option<&str>,
    limit: usize,
) -> Result<(), String> {
    let profile = db.profile();
    let inv = db.inventory();
    println!(
        "[inspect-db] 账号概况: account_id={}, wxid={}, display_name={}, shards={}, source_dir={}",
        db.binding().account_id,
        profile.wxid,
        profile.display_name,
        profile.message_shard_count,
        if profile.source_data_dir.is_empty() {
            "<none>"
        } else {
            &profile.source_data_dir
        }
    );

    print_inventory(inv);

    let contacts = db.list_contacts();
    println!("[inspect-db] 联系人 ({} 个):", contacts.len());
    for c in contacts.iter().take(10) {
        println!(
            "  - {} (display={}, alias={})",
            c.username,
            c.display_name(),
            c.alias.as_deref().unwrap_or("-")
        );
    }

    let sessions = db
        .list_sessions()
        .map_err(|err| format!("读取会话列表失败: {err}"))?;
    println!("[inspect-db] 会话列表 ({} 个):", sessions.len());
    for s in sessions.iter().take(10) {
        println!(
            "  - {} | title={} | group={} | last_ts={}",
            s.session_id, s.title, s.is_group, s.last_timestamp
        );
    }

    print_auxiliary_summary(db, &contacts)?;

    let cursor_batch = db
        .read_messages_after_cursor(None, limit)
        .map_err(|err| format!("游标遍历消息失败: {err}"))?;
    println!(
        "[inspect-db] 游标顺序摘要: count={}, has_more={}, next_cursor={:?}",
        cursor_batch.messages.len(),
        cursor_batch.has_more,
        cursor_batch
            .next_cursor
            .as_ref()
            .map(|c| format!("{}:{}", c.shard, c.local_id))
    );

    if let Some(target_session) = session_filter {
        let page = db
            .read_session_messages(target_session, None, limit)
            .map_err(|err| format!("读取会话 {target_session} 消息失败: {err}"))?;
        println!(
            "[inspect-db] 会话 {target_session} 富消息摘要 ({} 条, has_more={}):",
            page.messages.len(),
            page.has_more
        );
        for msg in &page.messages {
            print_rich_message(msg);
        }
    } else {
        println!(
            "[inspect-db] 富消息/合并转发/只读卡片摘要 ({} 条):",
            cursor_batch.messages.len()
        );
        for msg in &cursor_batch.messages {
            print_rich_message(msg);
        }
    }

    Ok(())
}

fn print_inventory(inv: &chatfolio_core_db::AccountDbInventory) {
    let flag = |opt: &Option<PathBuf>| -> &'static str {
        if opt.is_some() { "present" } else { "missing" }
    };
    let msg_names: Vec<&str> = inv.message_shards.iter().map(|(n, _)| n.as_str()).collect();
    let media_names: Vec<&str> = inv.media_shards.iter().map(|(n, _)| n.as_str()).collect();
    println!("[inspect-db] 数据库清单 ({}):", inv.db_dir.display());
    println!(
        "  contact.db={}, session.db={}, head_image.db={}, hardlink.db={}",
        flag(&inv.contact_db),
        flag(&inv.session_db),
        flag(&inv.head_image_db),
        flag(&inv.hardlink_db)
    );
    println!(
        "  message_shards={} {:?} (msg_tables={}, name2id_shards={}), media_shards={} {:?} (voice_tables={})",
        msg_names.len(),
        msg_names,
        inv.msg_table_count,
        inv.name2id_shard_count,
        media_names.len(),
        media_names,
        inv.voice_table_count
    );
    if !inv.missing_auxiliary.is_empty() {
        println!("  missing_auxiliary={:?}", inv.missing_auxiliary);
    }
}

fn print_auxiliary_summary(
    db: &AccountDb,
    contacts: &[chatfolio_core_db::ContactInfo],
) -> Result<(), String> {
    let voices = db
        .list_voice_blobs()
        .map_err(|err| format!("读取 media_*.db 语音索引失败: {err}"))?;
    println!("[inspect-db] 附属库 media_*.db 语音 BLOB: {} 条", voices.len());
    for v in voices.iter().take(5) {
        println!(
            "  - shard={}, chat={}, local_id={:?}, server_id={:?}, bytes={}, is_silk_v3={}",
            v.shard,
            v.chat_name.as_deref().unwrap_or("-"),
            v.local_id,
            v.server_id,
            v.byte_len,
            v.is_silk_v3
        );
    }

    let mut avatar_hits = 0_usize;
    for c in contacts.iter().take(10) {
        if let Ok(Some(head)) = db.read_head_image(&c.username) {
            avatar_hits += 1;
            println!(
                "[inspect-db] 附属库 head_image.db 命中: user={}, bytes={}, md5={}",
                head.username,
                head.bytes.len(),
                head.md5.as_deref().unwrap_or("-")
            );
        }
    }
    if avatar_hits == 0 {
        println!("[inspect-db] 附属库 head_image.db: 未命中前 10 个联系人缓存");
    }

    let attachments = db
        .list_hardlink_attachments(None)
        .map_err(|err| format!("读取 hardlink.db 失败: {err}"))?;
    let local_ok = attachments.iter().filter(|a| a.exists_locally).count();
    println!(
        "[inspect-db] 附属库 hardlink.db 附件映射: {} 条 (本地存在 {local_ok} 条)",
        attachments.len()
    );
    for att in attachments.iter().take(10) {
        println!(
            "  - [{:?}] md5={}, rel={}, exists_locally={}",
            att.category, att.md5, att.relative_path, att.exists_locally
        );
    }
    Ok(())
}

fn print_rich_message(msg: &RichMessageRecord) {
    let rec = &msg.record;
    let content_desc = describe_parsed_content(&msg.content);
    println!(
        "  - [{} #{}] session={} sender={}({}) self={} raw_type={} zstd={} kind={:?} | {}",
        msg.shard,
        rec.local_id,
        rec.session_id,
        rec.sender_name,
        rec.sender_id,
        rec.is_self,
        msg.raw_type,
        msg.was_zstd_compressed,
        rec.kind,
        content_desc
    );
    if let ParsedContent::MergedForward { items, .. } = &msg.content {
        print_forwarded_items(items, 2);
    }
}

fn describe_parsed_content(content: &ParsedContent) -> String {
    match content {
        ParsedContent::Text { text } => format!("Text: {text}"),
        ParsedContent::Image { md5, length, .. } => {
            format!("Image(md5={}, len={length:?})", md5.as_deref().unwrap_or("-"))
        }
        ParsedContent::Voice {
            length_ms,
            voice_format,
            transcript,
            ..
        } => match transcript.as_deref() {
            Some(t) if !t.is_empty() => format!(
                "Voice(length_ms={length_ms:?}, fmt={voice_format:?}, transcript={t})"
            ),
            _ => format!("Voice(length_ms={length_ms:?}, fmt={voice_format:?})"),
        },
        ParsedContent::Video {
            md5,
            play_length_sec,
            ..
        } => format!(
            "Video(md5={}, sec={play_length_sec:?})",
            md5.as_deref().unwrap_or("-")
        ),
        ParsedContent::File {
            file_name,
            size_bytes,
            ..
        } => format!("File({file_name}, size={size_bytes:?})"),
        ParsedContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            ..
        } => format!(
            "Quote({text} <- {}: {quoted_content})",
            quoted_sender.as_deref().unwrap_or("-")
        ),
        ParsedContent::Link { title, card, .. } => {
            format!("Link({title}, card={:?})", card.category)
        }
        ParsedContent::Emoji {
            md5,
            product_id,
            width,
            height,
            ..
        } => format!(
            "Emoji(md5={}, pack={}, {width:?}x{height:?})",
            md5.as_deref().unwrap_or("-"),
            product_id.as_deref().unwrap_or("-")
        ),
        ParsedContent::MergedForward {
            title,
            items,
            truncated_by_depth,
        } => format!(
            "MergedForward({title}, items={}, truncated={truncated_by_depth})",
            items.len()
        ),
        ParsedContent::Card(card) => format!(
            "Card({:?}: {} / {})",
            card.category,
            card.title,
            card.subtitle.as_deref().unwrap_or("-")
        ),
        ParsedContent::System { text } => format!("System: {text}"),
        ParsedContent::Unknown { raw_type, summary } => {
            format!("Unknown(raw_type={raw_type}): {summary}")
        }
    }
}

fn print_forwarded_items(items: &[chatfolio_core_db::ForwardedItem], indent: usize) {
    let pad = " ".repeat(indent * 2);
    for item in items {
        println!(
            "{pad}* {} [{}] ({:?}): {}",
            item.sender_name, item.timestamp_label, item.kind, item.summary
        );
        if !item.children.is_empty() {
            print_forwarded_items(&item.children, indent + 1);
        }
    }
}

pub fn print_help() {
    println!("用法: chatfolio-cli inspect-db [选项]");
    println!("  --discover                   只读探测本机候选微信账号列表（无参数时默认执行）");
    println!("  --workspace <dir>            工作目录根路径");
    println!("  --account <account_id>       账号隔离标识（打开 accounts/<account_id>/db）");
    println!("  --source <xwechat_dir>       可选只读关联离线 xwechat_files 目录或账号目录");
    println!("  --session <session_id>       可选指定会话 ID 展示完整富消息分页");
    println!("  --limit <n>                  最大展示消息条数（默认 {DEFAULT_LIMIT}）");
    println!("  --synthesize-demo <dir>      在指定目录现场生成全套合成库并立刻巡检（零真实隐私）");
}
