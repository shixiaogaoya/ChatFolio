use std::collections::BTreeSet;
use std::fs;

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountDb, AttachmentCategory, CardCategory, DiscoverConfig, MAX_FORWARD_DEPTH, MessageCursor,
    MessageKind, MessageRecord, ParsedContent, SourceKind, discover_accounts, open_offline_source,
    open_readonly_sqlite, parse_message_payload,
};
use tempfile::tempdir;

#[test]
fn construct_baseline_message_record_compat() {
    let msg = MessageRecord {
        local_id: 1,
        server_id: 10001,
        session_id: "chat_group_synthetic".to_owned(),
        sender_id: "wxid_synthetic_alice".to_owned(),
        sender_name: "Alice".to_owned(),
        is_self: false,
        timestamp: 1_764_316_800,
        kind: MessageKind::Text,
        text: "测试消息".to_owned(),
    };
    assert_eq!(msg.kind, MessageKind::Text);
    assert!(!msg.is_self);
}

#[test]
fn discover_and_bind_offline_source_readonly() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    // 干扰目录（all_users 应被忽略，第二个账号应被识别）
    fs::create_dir_all(synth.xwechat_root.join("all_users").join("config"))?;
    let second_acc = synth.xwechat_root.join("wxid_synthetic_second_1a2b");
    fs::create_dir_all(second_acc.join("db_storage"))?;

    let cfg_path = tmp.path().join("config.json");
    let cfg_json = serde_json::json!({
        "source_xwechat_dir": synth.xwechat_root,
        "accounts_dir": synth.workspace_accounts_dir
    });
    fs::write(&cfg_path, serde_json::to_string_pretty(&cfg_json)?)?;

    let cfg = DiscoverConfig {
        include_windows_defaults: false,
        include_windows_registry: false,
        extra_xwechat_roots: Vec::new(),
        config_paths: vec![cfg_path],
        workspace_accounts_dir: None,
    };
    let discovered = discover_accounts(&cfg)?;
    assert_eq!(discovered.len(), 2);
    assert!(discovered.iter().all(|a| a.source_kind == SourceKind::AutoConfig));

    // 多账号不传 selector 应报错提示明确指定
    let ambiguous = open_offline_source(&synth.xwechat_root, None, &synth.workspace_accounts_dir);
    assert!(ambiguous.is_err());

    // 指定账号成功绑定
    let binding = open_offline_source(
        &synth.xwechat_root,
        Some(&synth.account_id),
        &synth.workspace_accounts_dir,
    )?;
    assert_eq!(binding.wxid, synth.wxid);
    assert_eq!(binding.decrypted_db_dir, synth.decrypted_db_dir);

    // 直接传入单账号目录也无需 selector
    let single_binding = open_offline_source(
        &synth.source_account_dir,
        None,
        &synth.workspace_accounts_dir,
    )?;
    assert_eq!(single_binding.account_id, synth.account_id);

    Ok(())
}

#[test]
fn read_sessions_and_cross_shard_group_messages() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let binding = open_offline_source(
        &synth.source_account_dir,
        None,
        &synth.workspace_accounts_dir,
    )?;
    let db = AccountDb::open(binding)?;

    let profile = db.profile();
    assert_eq!(profile.wxid, synth.wxid);
    assert_eq!(profile.display_name, "我(合成账号)");
    assert_eq!(profile.message_shard_count, 2);

    let sessions = db.list_sessions()?;
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].session_id, synth.group_session_id);
    assert!(sessions[0].is_group);
    assert_eq!(sessions[0].title, "研发合成测试群");
    assert_eq!(sessions[1].session_id, synth.direct_session_id);
    assert_eq!(sessions[1].title, "阿丽丝(备注)");

    // 分页拉取群聊（跨越 message_0.db 与 message_1.db）
    let mut all_group = Vec::new();
    let mut cursor = None;
    loop {
        let page = db.read_session_messages(&synth.group_session_id, cursor, 3)?;
        all_group.extend(page.messages);
        if !page.has_more {
            break;
        }
        cursor = page.next_cursor;
    }

    assert_eq!(all_group.len(), 9);
    // 验证时间单调递增且跨越两个分片
    for pair in all_group.windows(2) {
        assert!(
            (pair[0].record.timestamp, pair[0].record.local_id)
                <= (pair[1].record.timestamp, pair[1].record.local_id)
        );
    }
    assert!(all_group[0].shard.starts_with("message_0.db::"));
    assert!(all_group[2].shard.starts_with("message_1.db::"));

    // 发送者补齐与 is_self 校验
    assert_eq!(all_group[0].record.sender_id, "wxid_synthetic_alice");
    assert_eq!(all_group[0].record.sender_name, "阿丽丝(备注)");
    assert!(!all_group[0].record.is_self);
    assert_eq!(all_group[0].record.text, "群聊第1条消息（分片0）");

    assert_eq!(all_group[1].record.sender_id, synth.wxid);
    assert!(all_group[1].record.is_self);

    // 倒序读取验证
    let desc_page = db.read_session_messages_desc(&synth.group_session_id, None, 20)?;
    assert_eq!(desc_page.messages.len(), 9);
    assert_eq!(
        desc_page.messages[0].record.local_id,
        all_group[8].record.local_id
    );

    Ok(())
}

#[test]
fn read_auxiliary_voice_head_image_and_hardlink() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // media_*.db 语音 SILK BLOB
    let voices = db.list_voice_blobs()?;
    assert_eq!(voices.len(), 1);
    assert!(voices[0].is_silk_v3);
    let silk = db.read_voice_silk_blob(
        Some(&synth.direct_session_id),
        Some(synth.voice_local_id),
        Some(synth.voice_server_id),
    )?;
    let Some(silk_bytes) = silk else {
        panic!("expected synthetic SILK blob");
    };
    assert!(silk_bytes.starts_with(b"#!SILK_V3"));

    // head_image.db 本地头像，缺失返回 None
    let alice_head = db.read_head_image("wxid_synthetic_alice")?;
    let Some(alice_entry) = alice_head else {
        panic!("expected alice head image");
    };
    assert!(alice_entry.bytes.starts_with(b"\x89PNG"));
    assert_eq!(db.read_head_image("wxid_synthetic_bob")?, None);

    // hardlink.db 本地附件映射：存在的返回 true，缺失的返回 false 绝不联网
    let all_links = db.list_hardlink_attachments(None)?;
    assert_eq!(all_links.len(), 3);

    let Some(img_link) = db.resolve_hardlink_by_md5(&synth.existing_image_md5)? else {
        panic!("expected image hardlink");
    };
    assert_eq!(img_link.category, AttachmentCategory::Image);
    assert!(img_link.exists_locally);

    let Some(video_link) = db.resolve_hardlink_by_md5(&synth.missing_video_md5)? else {
        panic!("expected video hardlink");
    };
    assert_eq!(video_link.category, AttachmentCategory::Video);
    assert!(!video_link.exists_locally);

    let file_links = db.list_hardlink_attachments(Some(AttachmentCategory::File))?;
    assert_eq!(file_links.len(), 1);
    assert!(file_links[0].exists_locally);

    Ok(())
}

#[test]
fn decode_zstd_xml_merged_forward_cards_and_malformed() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let direct_msgs = db.read_session_messages(&synth.direct_session_id, None, 50)?.messages;
    assert_eq!(direct_msgs.len(), 10);

    assert_eq!(direct_msgs[0].record.kind, MessageKind::Text);
    assert_eq!(direct_msgs[1].record.kind, MessageKind::Image);
    assert_eq!(direct_msgs[2].record.kind, MessageKind::Voice);
    assert_eq!(direct_msgs[3].record.kind, MessageKind::File);
    assert_eq!(direct_msgs[4].record.kind, MessageKind::Quote);
    assert_eq!(direct_msgs[5].record.kind, MessageKind::Link);
    assert_eq!(direct_msgs[6].record.kind, MessageKind::Emoji);
    if let ParsedContent::Emoji {
        local_cache_key,
        card,
        ..
    } = &direct_msgs[6].content
    {
        assert_eq!(
            local_cache_key.as_deref(),
            Some("emoji/com.synthetic.pack/eeee4444eeee4444eeee4444eeee4444")
        );
        assert_eq!(card.category, CardCategory::Emoji);
    } else {
        panic!("expected ParsedContent::Emoji");
    }

    // Zstd 解压 + MergedForward 嵌套展开
    assert_eq!(direct_msgs[7].record.kind, MessageKind::MergedForward);
    assert!(direct_msgs[7].was_zstd_compressed);
    if let ParsedContent::MergedForward {
        title,
        items,
        truncated_by_depth,
    } = &direct_msgs[7].content
    {
        assert_eq!(title, "项目周会记录");
        assert!(!truncated_by_depth);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].children.len(), 1);
        assert_eq!(items[1].children[0].sender_name, "Charlie");
    } else {
        panic!("expected ParsedContent::MergedForward");
    }

    // 红包与转账只读卡片
    assert_eq!(direct_msgs[8].record.kind, MessageKind::RedPacket);
    assert!(matches!(
        &direct_msgs[8].content,
        ParsedContent::Card(c) if c.category == CardCategory::RedPacket && c.title == "恭喜发财，大吉大利"
    ));
    assert_eq!(direct_msgs[9].record.kind, MessageKind::Transfer);
    assert!(matches!(
        &direct_msgs[9].content,
        ParsedContent::Card(c) if c.category == CardCategory::Transfer && c.title == "￥88.00"
    ));

    // 群聊中的视频、通话、位置、小程序、系统消息、未知残缺 XML 与 Zstd 群消息
    let group_msgs = db.read_session_messages(&synth.group_session_id, None, 50)?.messages;
    assert_eq!(group_msgs[2].record.kind, MessageKind::Video);
    assert_eq!(group_msgs[3].record.kind, MessageKind::Call);
    assert_eq!(group_msgs[4].record.kind, MessageKind::Location);
    assert_eq!(group_msgs[5].record.kind, MessageKind::MiniProgram);
    assert_eq!(group_msgs[6].record.kind, MessageKind::System);
    assert_eq!(group_msgs[7].record.kind, MessageKind::Unknown(9999));
    assert_eq!(group_msgs[8].record.kind, MessageKind::Text);
    assert!(group_msgs[8].was_zstd_compressed);
    assert_eq!(group_msgs[8].record.text, "Zstd压缩群消息");

    Ok(())
}

#[test]
fn merged_forward_depth_guard_and_protobuf_fallback() {
    // 构造深度超过 MAX_FORWARD_DEPTH 的嵌套转发，验证安全截断而不栈溢出
    let mut inner = String::from("<recordinfo><datalist><dataitem datatype=\"1\"><sourcename>End</sourcename><datadesc>leaf</datadesc></dataitem></datalist></recordinfo>");
    for level in 0..=(MAX_FORWARD_DEPTH + 2) {
        inner = format!(
            "<recordinfo><datalist><dataitem datatype=\"17\"><sourcename>L{level}</sourcename><datatitle>层{level}</datatitle>{inner}</dataitem></datalist></recordinfo>"
        );
    }
    let full_xml = format!("<msg><appmsg><type>19</type><title>深层转发</title><recorditem>{inner}</recorditem></appmsg></msg>");
    let decoded = parse_message_payload(49, full_xml.as_bytes(), 0, None, false);
    assert_eq!(decoded.kind, MessageKind::MergedForward);
    assert!(matches!(
        decoded.content,
        ParsedContent::MergedForward {
            truncated_by_depth: true,
            ..
        }
    ));

    // Protobuf 线格式消息体（field 1 = 字符串 "来自Protobuf的文本"）
    let text = "来自Protobuf的文本".as_bytes();
    let mut proto = vec![0x0a, u8::try_from(text.len()).unwrap_or(0)];
    proto.extend_from_slice(text);
    let pb_decoded = parse_message_payload(1, &proto, 0, None, false);
    assert_eq!(pb_decoded.kind, MessageKind::Text);
    assert_eq!(pb_decoded.text, "来自Protobuf的文本");
}

#[test]
fn cursor_traversal_covers_all_messages_deterministically() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let mut seen_keys = BTreeSet::new();
    let mut cursor: Option<MessageCursor> = None;
    let mut total = 0usize;

    loop {
        let batch = db.read_messages_after_cursor(cursor.as_ref(), 4)?;
        for msg in &batch.messages {
            let key = (msg.shard.clone(), msg.record.local_id);
            assert!(seen_keys.insert(key), "游标遍历不应重复返回记录");
            total += 1;
        }
        if !batch.has_more {
            break;
        }
        cursor = batch.next_cursor;
    }

    // 单聊 10 条 + 群聊分片0 2 条 + 群聊分片1 7 条 = 19 条
    assert_eq!(total, 19);
    Ok(())
}

#[test]
fn graceful_degradation_when_auxiliary_dbs_missing() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    // 仅复制 message_0.db 到一个缺失附属库的账号目录
    let partial_db_dir = tmp.path().join("partial_account").join("db");
    fs::create_dir_all(&partial_db_dir)?;
    fs::copy(
        synth.decrypted_db_dir.join("message_0.db"),
        partial_db_dir.join("message_0.db"),
    )?;

    let db = AccountDb::open_db_dir(&partial_db_dir, &synth.wxid, None)?;
    assert!(db.inventory().missing_auxiliary.len() >= 5);
    assert_eq!(db.list_sessions()?, Vec::new());
    assert_eq!(db.list_voice_blobs()?, Vec::new());
    assert_eq!(db.read_head_image("wxid_synthetic_alice")?, None);
    assert_eq!(db.list_hardlink_attachments(None)?, Vec::new());

    let batch = db.read_messages_after_cursor(None, 50)?;
    assert_eq!(batch.messages.len(), 12);

    // 验证只读连接禁止写入
    let ro_conn = open_readonly_sqlite(&partial_db_dir.join("message_0.db"))?;
    let write_res = ro_conn.execute(
        "INSERT INTO Name2Id (id, user_name) VALUES (999, 'forbidden')",
        [],
    );
    assert!(write_res.is_err());

    Ok(())
}

#[test]
fn scan_db_dir_ignores_fts_and_resource_auxiliary_dbs() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db_dir = &synth.decrypted_db_dir;

    // 模拟真实微信 4.2 db_storage 同目录存在的 *_fts.db、message_resource.db、chatbot_message.db 与 biz_message_0.db
    for extra in [
        "contact_fts.db",
        "message_fts.db",
        "message_resource.db",
        "chatbot_message.db",
        "biz_message_0.db",
    ] {
        fs::copy(db_dir.join("message_0.db"), db_dir.join(extra))?;
    }

    let inv = chatfolio_core_db::scan_account_db_dir(db_dir)?;
    let msg_names: Vec<&str> = inv.message_shards.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        msg_names,
        vec!["message_0.db", "message_1.db", "biz_message_0.db"]
    );
    assert_eq!(
        inv.contact_db.as_deref().and_then(|p| p.file_name()).and_then(|s| s.to_str()),
        Some("contact.db")
    );
    Ok(())
}

#[test]
fn hardlink_rejects_escape_absolute_unc_and_junction_paths() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    let outside_dir = tmp.path().join("outside_secret");
    fs::create_dir_all(&outside_dir)?;
    let outside_file = outside_dir.join("leak.txt");
    fs::write(&outside_file, b"outside")?;

    let junction_path = synth.source_account_dir.join("escape_junction");
    #[cfg(windows)]
    let junction_created = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&junction_path)
        .arg(&outside_dir)
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let junction_created = false;

    let hardlink_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("hardlink.db"))?;
    let mut malicious_cases: Vec<(&str, Option<&str>, &str)> = vec![
        ("11111111111111111111111111111101", Some(r"C:\Windows\System32\drivers\etc"), "hosts"),
        ("11111111111111111111111111111102", Some(r"\\evil.invalid\share"), "leak.dat"),
        ("11111111111111111111111111111103", None, "C:drive_rel.dat"),
        ("11111111111111111111111111111104", None, "../../outside_secret/leak.txt"),
        ("11111111111111111111111111111105", Some("/etc"), "passwd"),
    ];
    if junction_created {
        malicious_cases.push(("11111111111111111111111111111106", Some("escape_junction"), "leak.txt"));
    }

    for (idx, (md5, dir_entry, file_name)) in malicious_cases.iter().enumerate() {
        let dir_id = i64::try_from(idx + 100)?;
        if let Some(dir_val) = dir_entry {
            hardlink_conn.execute(
                "INSERT INTO dir2id (id, username) VALUES (?1, ?2);",
                rusqlite::params![dir_id, *dir_val],
            )?;
            hardlink_conn.execute(
                "INSERT INTO file_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, ?2, 16, NULL, ?3);",
                rusqlite::params![*md5, *file_name, dir_id],
            )?;
        } else {
            hardlink_conn.execute(
                "INSERT INTO file_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, ?2, 16, NULL, NULL);",
                rusqlite::params![*md5, *file_name],
            )?;
        }
    }
    drop(hardlink_conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    for (md5, dir_entry, file_name) in &malicious_cases {
        let item = db.resolve_hardlink_by_md5(md5)?;
        let Some(att) = item else {
            panic!("expected hardlink row for {dir_entry:?}/{file_name}");
        };
        assert_eq!(
            att.resolved_path, None,
            "越界/UNC/重解析点路径必须拒绝解析: {dir_entry:?}/{file_name}"
        );
        assert!(
            !att.exists_locally,
            "越界/UNC/重解析点路径禁止触发存在校验: {dir_entry:?}/{file_name}"
        );
    }

    // 正常账号内附件仍解析成功
    let safe_img = db.resolve_hardlink_by_md5(&synth.existing_image_md5)?;
    assert!(safe_img.is_some_and(|a| a.exists_locally && a.resolved_path.is_some()));
    Ok(())
}

#[test]
fn cross_shard_pagination_preserves_same_timestamp_and_local_id_in_both_directions()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    let pre_db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let existing = pre_db.read_session_messages(&synth.group_session_id, None, 20)?;
    let group_table = existing
        .messages
        .first()
        .and_then(|m| m.shard.split("::").nth(1))
        .ok_or("missing group table name")?
        .to_owned();
    drop(pre_db);

    let dup_ts = 1_764_399_999_i64;
    let dup_local_id = 888_i64;
    for (shard_name, text) in [
        ("message_0.db", "同键跨片消息-shard0"),
        ("message_1.db", "同键跨片消息-shard1"),
    ] {
        let conn = rusqlite::Connection::open(synth.decrypted_db_dir.join(shard_name))?;
        conn.execute(
            &format!(
                "INSERT INTO \"{group_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (?1, ?2, 1, 1, ?3, 0, ?4, NULL);"
            ),
            rusqlite::params![dup_local_id, dup_local_id + 100_000, dup_ts, text],
        )?;
    }

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let mut asc_msgs = Vec::new();
    let mut asc_cursor = None;
    loop {
        let page = db.read_session_messages(&synth.group_session_id, asc_cursor, 1)?;
        asc_msgs.extend(page.messages);
        if !page.has_more {
            break;
        }
        asc_cursor = page.next_cursor;
    }
    assert_eq!(asc_msgs.len(), 11);
    assert!(asc_msgs.iter().any(|m| m.record.text == "同键跨片消息-shard0"));
    assert!(asc_msgs.iter().any(|m| m.record.text == "同键跨片消息-shard1"));

    let mut desc_msgs = Vec::new();
    let mut desc_cursor = None;
    loop {
        let page = db.read_session_messages_desc(&synth.group_session_id, desc_cursor, 1)?;
        desc_msgs.extend(page.messages);
        if !page.has_more {
            break;
        }
        desc_cursor = page.next_cursor;
    }
    assert_eq!(desc_msgs.len(), 11);
    assert!(desc_msgs.iter().any(|m| m.record.text == "同键跨片消息-shard0"));
    assert!(desc_msgs.iter().any(|m| m.record.text == "同键跨片消息-shard1"));

    let asc_keys: Vec<_> = asc_msgs
        .iter()
        .map(|m| (m.shard.clone(), m.record.local_id))
        .collect();
    let mut desc_keys_rev: Vec<_> = desc_msgs
        .iter()
        .map(|m| (m.shard.clone(), m.record.local_id))
        .collect();
    desc_keys_rev.reverse();
    assert_eq!(asc_keys, desc_keys_rev);
    Ok(())
}

#[test]
fn incremental_cursor_picks_up_new_rows_written_to_earlier_shard_tables()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let mut cursor: Option<MessageCursor> = None;
    let mut total = 0_usize;
    let mut direct_table = None;
    loop {
        let batch = db.read_messages_after_cursor(cursor.as_ref(), 4)?;
        for msg in &batch.messages {
            if msg.record.session_id == synth.direct_session_id && direct_table.is_none() {
                direct_table = msg.shard.split("::").nth(1).map(str::to_owned);
            }
        }
        total += batch.messages.len();
        cursor = batch.next_cursor;
        if !batch.has_more {
            break;
        }
    }
    assert_eq!(total, 19);
    let real_table = direct_table.ok_or("missing direct message table name")?;

    // 向字典序更靠前（message_0.db）的单聊消息表追加一条新消息，验证不会被游标跳过
    let conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("message_0.db"))?;
    conn.execute(
        &format!(
            "INSERT INTO \"{real_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (999, 999999, 1, 1, 1764400000, 0, '新增前表消息', NULL);"
        ),
        [],
    )?;
    drop(conn);

    let delta = db.read_messages_after_cursor(cursor.as_ref(), 10)?;
    assert!(!delta.has_more);
    assert_eq!(delta.messages.len(), 1);
    assert_eq!(delta.messages[0].record.local_id, 999);
    assert_eq!(delta.messages[0].record.text, "新增前表消息");

    let empty_next = db.read_messages_after_cursor(delta.next_cursor.as_ref(), 10)?;
    assert_eq!(
        empty_next.messages,
        [] as [chatfolio_core_db::RichMessageRecord; 0]
    );
    Ok(())
}

#[test]
fn close_connections_releases_file_locks_for_atomic_db_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let db_clone = db.clone();

    // 触发所有常用库句柄缓存
    assert_eq!(db.list_sessions()?.len(), 2);
    assert_eq!(
        db_clone
            .read_session_messages_desc(&synth.group_session_id, None, 10)?
            .messages
            .len(),
        9
    );
    assert!(db.read_head_image("wxid_synthetic_alice")?.is_some());
    assert!(db.resolve_hardlink_by_md5(&synth.existing_image_md5)?.is_some());
    assert!(
        db.read_voice_silk_blob(
            Some(&synth.direct_session_id),
            Some(synth.voice_local_id),
            Some(synth.voice_server_id),
        )?
        .is_some()
    );

    // 显式关闭后，Windows 下应可立即通过删除+重命名原子替换明文库而不报文件锁错误
    db.close_connections();

    let session_path = synth.decrypted_db_dir.join("session.db");
    let replacement_tmp = synth.decrypted_db_dir.join("session.db.tmp");
    let conn = rusqlite::Connection::open(&replacement_tmp)?;
    conn.execute_batch(
        "CREATE TABLE SessionTable (
            username TEXT PRIMARY KEY,
            summary TEXT,
            last_timestamp INTEGER,
            last_sender_display_name TEXT
        );",
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, '替换后的最新摘要', 1764400100, 'Alice')",
        [&synth.direct_session_id],
    )?;
    drop(conn);

    fs::remove_file(&session_path)?;
    fs::rename(&replacement_tmp, &session_path)?;

    // 替换后通过原克隆句柄再次查询，应读取到新文件内容
    let updated_sessions = db_clone.list_sessions()?;
    assert_eq!(updated_sessions.len(), 1);
    assert_eq!(updated_sessions[0].session_id, synth.direct_session_id);
    assert_eq!(
        updated_sessions[0].last_message_preview.as_deref(),
        Some("替换后的最新摘要")
    );

    Ok(())
}

#[test]
fn hardlink_md5_pushdown_returns_multi_candidates_and_supports_case_and_blob()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    let thumb_file = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("2026-11")
        .join("synthetic_img_t.dat");
    fs::write(&thumb_file, b"\x07\x08V2\x08\x07SYNTHETIC_THUMB")?;

    let blob_md5_hex = "aabbccdd00112233445566778899aabb";
    let blob_md5_raw: [u8; 16] = [
        0xaa, 0xbb, 0xcc, 0xdd, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa,
        0xbb,
    ];
    let blob_img_file = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("2026-11")
        .join("blob_img.dat");
    fs::write(&blob_img_file, b"SYNTHETIC_BLOB_MD5_IMG")?;

    let hardlink_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("hardlink.db"))?;
    // 同一 MD5 追加一条大写形式的缩略图候选与一条越界逃逸候选
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, 'synthetic_img_t.dat', 22, NULL, 1)",
        [synth.existing_image_md5.to_ascii_uppercase()],
    )?;
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, '../../outside_escape_t.dat', 10, NULL, NULL)",
        [&synth.existing_image_md5],
    )?;
    // 16 字节原始 BLOB MD5
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, 'blob_img.dat', 22, NULL, 1)",
        [blob_md5_raw.as_slice()],
    )?;
    drop(hardlink_conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let candidates = db.resolve_hardlinks_by_md5(&synth.existing_image_md5.to_ascii_uppercase())?;
    assert_eq!(candidates.len(), 3);

    let local_candidates: Vec<_> = candidates.iter().filter(|c| c.exists_locally).collect();
    assert_eq!(local_candidates.len(), 2);
    assert!(local_candidates.iter().any(|c| c.file_name == "synthetic_img.dat"));
    assert!(local_candidates.iter().any(|c| c.file_name == "synthetic_img_t.dat"));

    let escaped = candidates
        .iter()
        .find(|c| c.file_name == "../../outside_escape_t.dat");
    assert!(escaped.is_some_and(|c| c.resolved_path.is_none() && !c.exists_locally));

    // 16 字节 BLOB MD5 条件下推命中
    let blob_hits = db.resolve_hardlinks_by_md5(blob_md5_hex)?;
    assert_eq!(blob_hits.len(), 1);
    assert!(blob_hits[0].exists_locally);
    assert_eq!(blob_hits[0].md5, blob_md5_hex);

    // 空白 MD5 返回空
    assert_eq!(
        db.resolve_hardlinks_by_md5("   ")?,
        [] as [chatfolio_core_db::HardlinkAttachment; 0]
    );
    assert_eq!(db.resolve_hardlink_by_md5("")?, None);

    Ok(())
}

#[test]
fn probe_local_thumbnail_by_md5_finds_safe_variants_and_blocks_escapes()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // 1. 尚无缩略图时返回 None
    assert_eq!(db.probe_local_thumbnail_by_md5(&synth.existing_image_md5)?, None);

    // 2. 在 hardlink 原图同目录放置 `<stem>_t.dat` 缩略图变体，探测应命中规范化安全路径
    let sibling_thumb = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("2026-11")
        .join("synthetic_img_t.dat");
    fs::write(&sibling_thumb, b"SYNTHETIC_THUMB")?;
    let probed_sibling = db.probe_local_thumbnail_by_md5(&synth.existing_image_md5)?;
    assert_eq!(probed_sibling, Some(fs::canonicalize(&sibling_thumb)?));

    // 3. hardlink.db 直接关联缩略图路径（即使文件名不含 md5）应优先命中
    let linked_thumb_md5 = "66666666666666666666666666666666";
    let linked_thumb_file = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("2026-11")
        .join("custom_preview_t.dat");
    fs::write(&linked_thumb_file, b"HARDLINK_DIRECT_THUMB")?;
    let hardlink_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("hardlink.db"))?;
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, 'custom_preview_t.dat', 21, NULL, 1)",
        [linked_thumb_md5],
    )?;
    drop(hardlink_conn);
    let probed_direct = db.probe_local_thumbnail_by_md5(linked_thumb_md5)?;
    assert_eq!(probed_direct, Some(fs::canonicalize(&linked_thumb_file)?));

    // 4. 无 hardlink 记录时，兜底在 msg/attach 安全子目录内定位 `<md5>_t.dat`
    let orphan_md5 = "44444444444444444444444444444444";
    let orphan_thumb = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("2026-11")
        .join(format!("{orphan_md5}_t.dat"));
    fs::write(&orphan_thumb, b"ORPHAN_THUMB")?;
    let probed_orphan = db.probe_local_thumbnail_by_md5(orphan_md5)?;
    assert_eq!(probed_orphan, Some(fs::canonicalize(&orphan_thumb)?));

    // 4. 拒绝路径穿越及非十六进制 MD5 输入
    assert_eq!(db.probe_local_thumbnail_by_md5("../../outside_secret/leak")?, None);
    assert_eq!(db.probe_local_thumbnail_by_md5("..\\evil")?, None);
    assert_eq!(db.probe_local_thumbnail_by_md5("not_a_hex_md5!")?, None);

    // 5. 拒绝经 Windows Junction 逃逸至 source_account_dir 外的缩略图
    let escape_md5 = "55555555555555555555555555555555";
    let outside_dir = tmp.path().join("outside_thumb_secret");
    fs::create_dir_all(&outside_dir)?;
    fs::write(
        outside_dir.join(format!("{escape_md5}_t.dat")),
        b"SECRET_OUTSIDE_THUMB",
    )?;

    let junction_path = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join("escape_thumb_junction");
    #[cfg(windows)]
    let junction_created = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&junction_path)
        .arg(&outside_dir)
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let junction_created = false;

    if junction_created {
        assert_eq!(
            db.probe_local_thumbnail_by_md5(escape_md5)?,
            None,
            "重解析点/Junction 指向源账号目录外的缩略图必须被严格拒绝"
        );
    }

    Ok(())
}

#[test]
fn voice_silk_blob_where_pushdown_handles_filters_and_variants()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    // 追加多条语音记录（包括文本 chat_name、空 BLOB 与不同 local_id/server_id）
    let media_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("media_0.db"))?;
    let mut alt_silk = b"\x02#!SILK_V3".to_vec();
    alt_silk.extend_from_slice(b"ALT_VOICE_PAYLOAD");
    media_conn.execute(
        "INSERT INTO VoiceInfo (chat_name_id, local_id, server_id, create_time, voice_data) VALUES (1, 9, 700009, 1764316950, ?1)",
        [alt_silk.as_slice()],
    )?;
    // 同 local_id 但空 voice_data 应被 WHERE 过滤跳过
    media_conn.execute(
        "INSERT INTO VoiceInfo (chat_name_id, local_id, server_id, create_time, voice_data) VALUES (1, 10, 700010, 1764316960, ?1)",
        [&[][..]],
    )?;
    // 另一张使用文本 chat_name 的语音表
    let mut text_chat_silk = b"#!SILK_V3".to_vec();
    text_chat_silk.extend_from_slice(b"TEXT_CHAT_VOICE");
    media_conn.execute_batch(
        "CREATE TABLE voice_extra (
            chat_name TEXT,
            msg_local_id INTEGER,
            svr_id INTEGER,
            data BLOB
        );",
    )?;
    media_conn.execute(
        "INSERT INTO voice_extra VALUES (?1, 42, 900042, ?2)",
        rusqlite::params![&synth.group_session_id, text_chat_silk.as_slice()],
    )?;
    drop(media_conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // 三个条件全空必须报错
    assert!(db.read_voice_silk_blob(None, None, None).is_err());

    // 按 server_id 精准命中第二条语音
    let hit_alt = db.read_voice_silk_blob(Some(&synth.direct_session_id), Some(9), Some(700_009))?;
    assert_eq!(hit_alt, Some(alt_silk));

    // 空 BLOB 记录返回 None
    assert_eq!(db.read_voice_silk_blob(Some(&synth.direct_session_id), Some(10), Some(700_010))?, None);

    // 不存在的组合返回 None
    assert_eq!(db.read_voice_silk_blob(Some("wxid_synthetic_nonexistent"), Some(9), Some(700_009))?, None);

    // 文本 chat_name 表精准命中
    let hit_text = db.read_voice_silk_blob(Some(&synth.group_session_id), Some(42), Some(900_042))?;
    assert_eq!(hit_text, Some(text_chat_silk));

    Ok(())
}

#[test]
fn session_last_message_preview_supports_summary_digest_missing_column_and_serde_compat()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. JSON 向后兼容：旧版无 last_message_preview 字段反序列化为 None
    let legacy_json = r#"{"session_id":"wxid_synthetic_alice","title":"Alice","is_group":false,"last_timestamp":1764317200}"#;
    let parsed: chatfolio_core_db::ChatSession = serde_json::from_str(legacy_json)?;
    assert_eq!(parsed.last_message_preview, None);

    // 2. 合成库默认包含 summary 列
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let sessions = db.list_sessions()?;
    assert_eq!(
        sessions[0].last_message_preview.as_deref(),
        Some("群聊最新消息")
    );
    assert_eq!(
        sessions[1].last_message_preview.as_deref(),
        Some("单聊最新消息")
    );
    db.close_connections();

    // 3. 仅有 digest 列时自动提取 digest，且空白摘要归一化为 None
    let session_path = synth.decrypted_db_dir.join("session.db");
    fs::remove_file(&session_path)?;
    let conn = rusqlite::Connection::open(&session_path)?;
    conn.execute_batch(
        "CREATE TABLE SessionTable (
            username TEXT PRIMARY KEY,
            digest TEXT,
            last_timestamp INTEGER
        );",
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, '来自 digest 列的预览', 1764317600)",
        [&synth.group_session_id],
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, '   ', 1764317500)",
        [&synth.direct_session_id],
    )?;
    drop(conn);

    let digest_sessions = db.list_sessions()?;
    assert_eq!(
        digest_sessions[0].last_message_preview.as_deref(),
        Some("来自 digest 列的预览")
    );
    assert_eq!(digest_sessions[1].last_message_preview, None);
    db.close_connections();

    // 4. 既无 summary 也无 digest 列时优雅降级返回 None
    fs::remove_file(&session_path)?;
    let conn = rusqlite::Connection::open(&session_path)?;
    conn.execute_batch(
        "CREATE TABLE SessionTable (
            username TEXT PRIMARY KEY,
            last_timestamp INTEGER
        );",
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, 1764317700)",
        [&synth.direct_session_id],
    )?;
    drop(conn);

    let no_preview_sessions = db.list_sessions()?;
    assert_eq!(no_preview_sessions.len(), 1);
    assert_eq!(no_preview_sessions[0].last_message_preview, None);

    Ok(())
}

#[test]
fn wechat4_hardlink_prefix_resolution_and_hc_sibling_thumbnails()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    let sess_dir_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let month_dir = "2026-11";
    let img_dir = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join(sess_dir_hash)
        .join(month_dir)
        .join("Img");
    fs::create_dir_all(&img_dir)?;

    let stem_h = "abcdef0123456789abcdef0123456701";
    let orig_h = img_dir.join(format!("{stem_h}_h.dat"));
    let thumb_h = img_dir.join(format!("{stem_h}_t.dat"));
    fs::write(&orig_h, b"WECHAT4_IMG_HD")?;
    fs::write(&thumb_h, b"WECHAT4_IMG_THUMB")?;

    let stem_c = "abcdef0123456789abcdef0123456702";
    let orig_c = img_dir.join(format!("{stem_c}_c.dat"));
    let thumb_c = img_dir.join(format!("{stem_c}_t.jpg"));
    fs::write(&orig_c, b"WECHAT4_IMG_COMP")?;
    fs::write(&thumb_c, b"WECHAT4_IMG_THUMB_JPG")?;

    let file_dir = synth.source_account_dir.join("msg").join("file").join(month_dir);
    fs::create_dir_all(&file_dir)?;
    let doc_file = file_dir.join("wechat4_spec.docx");
    fs::write(&doc_file, b"PK\x03\x04SYNTHETIC_DOCX")?;

    let video_dir = synth.source_account_dir.join("msg").join("video").join(month_dir);
    fs::create_dir_all(&video_dir)?;
    let video_file = video_dir.join("wechat4_clip.mp4");
    fs::write(&video_file, b"\x00\x00\x00\x18ftypmp42")?;

    let md5_img_h = "77777777777777777777777777777701";
    let md5_img_c = "77777777777777777777777777777702";
    let md5_file = "77777777777777777777777777777703";
    let md5_video = "77777777777777777777777777777704";

    let hardlink_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("hardlink.db"))?;
    hardlink_conn.execute(
        "INSERT INTO dir2id (id, username) VALUES (50, ?1)",
        [sess_dir_hash],
    )?;
    hardlink_conn.execute(
        "INSERT INTO dir2id (id, username) VALUES (51, ?1)",
        [month_dir],
    )?;
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, ?2, 14, 50, 51)",
        rusqlite::params![md5_img_h, format!("{stem_h}_h.dat")],
    )?;
    hardlink_conn.execute(
        "INSERT INTO image_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, ?2, 16, 50, 51)",
        rusqlite::params![md5_img_c, format!("{stem_c}_c.dat")],
    )?;
    hardlink_conn.execute(
        "INSERT INTO file_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, 'wechat4_spec.docx', 18, 51, NULL)",
        [md5_file],
    )?;
    hardlink_conn.execute(
        "INSERT INTO video_hardlink_info_v4 (md5, file_name, file_size, dir1, dir2) VALUES (?1, 'wechat4_clip.mp4', 12, 51, NULL)",
        [md5_video],
    )?;
    drop(hardlink_conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // 1. 微信 4.x 无 msg/attach 前缀的 dir1+dir2 自动探测命中 msg/attach/<dir1>/<dir2>/Img/<file_name>
    let Some(att_h) = db.resolve_hardlink_by_md5(md5_img_h)? else {
        panic!("expected image _h hardlink");
    };
    assert!(att_h.exists_locally);
    assert_eq!(att_h.resolved_path, Some(fs::canonicalize(&orig_h)?));

    let Some(att_c) = db.resolve_hardlink_by_md5(md5_img_c)? else {
        panic!("expected image _c hardlink");
    };
    assert!(att_c.exists_locally);
    assert_eq!(att_c.resolved_path, Some(fs::canonicalize(&orig_c)?));

    // 2. file_hardlink_info_v4 -> msg/file/<dir1>/<file_name> 与 video_hardlink_info_v4 -> msg/video/<dir1>/<file_name>
    let Some(att_file) = db.resolve_hardlink_by_md5(md5_file)? else {
        panic!("expected file hardlink");
    };
    assert!(att_file.exists_locally);
    assert_eq!(att_file.resolved_path, Some(fs::canonicalize(&doc_file)?));

    let Some(att_video) = db.resolve_hardlink_by_md5(md5_video)? else {
        panic!("expected video hardlink");
    };
    assert!(att_video.exists_locally);
    assert_eq!(att_video.resolved_path, Some(fs::canonicalize(&video_file)?));

    // 3. 剥离 _h / _c 后缀命中兄弟缩略图 {base_stem}_t.dat / {base_stem}_t.jpg
    assert_eq!(
        db.probe_local_thumbnail_by_md5(md5_img_h)?,
        Some(fs::canonicalize(&thumb_h)?)
    );
    assert_eq!(
        db.probe_local_thumbnail_by_md5(md5_img_c)?,
        Some(fs::canonicalize(&thumb_c)?)
    );

    Ok(())
}

#[test]
fn probe_image_candidates_by_packed_stem_end_to_end()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    // 在 message_0.db 写入一条无 hardlink 记录的图片消息，仅 packed_info_data 携带嵌套 [0x0a, 0x20, <32-hex>]
    let pre_db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let direct_msgs = pre_db
        .read_session_messages(&synth.direct_session_id, None, 1)?
        .messages;
    let direct_table = direct_msgs
        .first()
        .and_then(|m| m.shard.split("::").nth(1))
        .ok_or("missing direct message table name")?
        .to_owned();
    let sess_md5 = direct_table
        .strip_prefix("Msg_")
        .ok_or("unexpected msg table prefix")?
        .to_ascii_lowercase();
    drop(pre_db);

    let xml_md5 = "88888888888888888888888888888888";
    let packed_stem = "f0e1d2c3b4a5968778695a4b3c2d1e0f";
    let mut inner = vec![0x0a_u8, 0x20_u8];
    inner.extend_from_slice(packed_stem.as_bytes());
    let mut packed_blob = vec![0x1a_u8, u8::try_from(inner.len())?];
    packed_blob.extend_from_slice(&inner);

    // 2026-11-15 00:00:00 UTC -> 东八区 2026-11-15
    let msg_ts = 1_794_700_800_i64;
    let img_xml = format!(
        r#"<msg><img md5="{xml_md5}" aeskey="synthetic_never_expose" length="2048" hdlength="512" /></msg>"#
    );
    let msg_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("message_0.db"))?;
    msg_conn.execute(
        &format!(
            "INSERT INTO \"{direct_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (501, 700501, 3, 2, ?1, 0, ?2, ?3)"
        ),
        rusqlite::params![msg_ts, img_xml.as_bytes(), packed_blob.as_slice()],
    )?;
    drop(msg_conn);

    // 在 msg/attach/<sess_md5>/2026-11/Img/ 下仅放置缩略图 <stem>_t.dat
    let img_dir = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join(&sess_md5)
        .join("2026-11")
        .join("Img");
    fs::create_dir_all(&img_dir)?;
    let thumb_path = img_dir.join(format!("{packed_stem}_t.dat"));
    fs::write(&thumb_path, b"PACKED_STEM_THUMB")?;

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let page = db.read_session_messages(&synth.direct_session_id, None, 50)?;
    let img_msg = page
        .messages
        .iter()
        .find(|m| m.record.local_id == 501)
        .ok_or("missing packed image message")?;
    let extracted_stem = match &img_msg.content {
        ParsedContent::Image {
            md5,
            local_file_stem,
            ..
        } => {
            assert_eq!(md5.as_deref(), Some(xml_md5));
            local_file_stem
                .as_deref()
                .ok_or("expected local_file_stem from packed_info_data")?
                .to_owned()
        }
        other => panic!("expected ParsedContent::Image, got {other:?}"),
    };
    assert_eq!(extracted_stem, packed_stem);

    // 仅存在缩略图时返回 (None, Some(thumb))
    let (orig_none, thumb_hit) = db.probe_image_candidates_by_packed_stem(
        &synth.direct_session_id,
        Some(msg_ts),
        &extracted_stem.to_ascii_uppercase(),
    )?;
    assert_eq!(orig_none, None);
    assert_eq!(thumb_hit, Some(fs::canonicalize(&thumb_path)?));

    // 补充 _c.dat 与 _h.dat 后按 _h.dat > .dat > _c.dat 优先命中原图
    let compressed_file = img_dir.join(format!("{packed_stem}_c.dat"));
    fs::write(&compressed_file, b"PACKED_ORIG_C")?;
    let (compressed_hit, _) = db.probe_image_candidates_by_packed_stem(
        &synth.direct_session_id,
        Some(msg_ts),
        &extracted_stem,
    )?;
    assert_eq!(compressed_hit, Some(fs::canonicalize(&compressed_file)?));

    let hd_file = img_dir.join(format!("{packed_stem}_h.dat"));
    fs::write(&hd_file, b"PACKED_ORIG_H")?;
    let (hd_hit, thumb_hit_after) = db.probe_image_candidates_by_packed_stem(
        &synth.direct_session_id,
        Some(msg_ts),
        &extracted_stem,
    )?;
    assert_eq!(hd_hit, Some(fs::canonicalize(&hd_file)?));
    assert_eq!(thumb_hit_after, Some(fs::canonicalize(&thumb_path)?));

    Ok(())
}

#[test]
fn quote_messages_strip_embedded_xml_and_aeskey_in_db_read()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let pre_db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let direct_table = pre_db
        .read_session_messages(&synth.direct_session_id, None, 1)?
        .messages
        .first()
        .and_then(|m| m.shard.split("::").nth(1))
        .ok_or("missing direct message table name")?
        .to_owned();
    drop(pre_db);

    let msg_ts = 1_794_700_810_i64;
    let quote_img_xml = r"<msg><appmsg><type>57</type><title>赞同</title><refermsg><type>3</type><svrid>700501</svrid><displayname>Alice</displayname><content>&lt;?xml version=&quot;1.0&quot;?&gt;&lt;msg&gt;&lt;img aeskey=&quot;LEAK_TEST_KEY&quot; cdnthumbaeskey=&quot;LEAK_THUMB_KEY&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
    let quote_link_xml = r"<msg><appmsg><type>57</type><title>看看这篇</title><refermsg><type>49</type><svrid>700502</svrid><displayname>Alice</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;5&lt;/type&gt;&lt;title&gt;归档手册&lt;/title&gt;&lt;appattach&gt;&lt;aeskey&gt;LEAK_LINK_KEY&lt;/aeskey&gt;&lt;/appattach&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
    let msg_conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("message_0.db"))?;
    msg_conn.execute(
        &format!(
            "INSERT INTO \"{direct_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (502, 700502, 49, 1, ?1, 0, ?2, NULL)"
        ),
        rusqlite::params![msg_ts, quote_img_xml.as_bytes()],
    )?;
    msg_conn.execute(
        &format!(
            "INSERT INTO \"{direct_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (503, 700503, 49, 1, ?1, 0, ?2, NULL)"
        ),
        rusqlite::params![msg_ts + 10, quote_link_xml.as_bytes()],
    )?;
    drop(msg_conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let page = db.read_session_messages(&synth.direct_session_id, None, 50)?;

    let quote_img = page
        .messages
        .iter()
        .find(|m| m.record.local_id == 502)
        .ok_or("missing quote image message")?;
    assert!(!quote_img.record.text.to_ascii_lowercase().contains("aeskey"));
    assert!(!quote_img.record.text.contains("<?xml"));
    assert!(!quote_img.record.text.contains("<msg"));
    assert!(matches!(
        &quote_img.content,
        ParsedContent::Quote { quoted_content, .. } if quoted_content == "[图片]"
    ));

    let quote_link = page
        .messages
        .iter()
        .find(|m| m.record.local_id == 503)
        .ok_or("missing quote link message")?;
    assert!(!quote_link.record.text.to_ascii_lowercase().contains("aeskey"));
    assert!(!quote_link.record.text.contains("<msg"));
    assert!(matches!(
        &quote_link.content,
        ParsedContent::Quote { quoted_content, .. } if quoted_content == "[链接] 归档手册"
    ));

    Ok(())
}

#[test]
fn probe_image_candidates_by_packed_stem_fallback_and_blocks_escapes()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let direct_msgs = db
        .read_session_messages(&synth.direct_session_id, None, 1)?
        .messages;
    let sess_md5 = direct_msgs
        .first()
        .and_then(|m| m.shard.split("::").nth(1))
        .and_then(|t| t.strip_prefix("Msg_"))
        .ok_or("missing direct session md5")?
        .to_ascii_lowercase();

    // 无 timestamp 时按目录名倒序兜底探测历史月份
    let older_stem = "102030405060708090a0b0c0d0e0f012";
    let older_dir = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join(&sess_md5)
        .join("2025-08")
        .join("Img");
    fs::create_dir_all(&older_dir)?;
    let older_thumb = older_dir.join(format!("{older_stem}_t.dat"));
    fs::write(&older_thumb, b"OLDER_MONTH_THUMB")?;
    let (older_orig, older_thumb_hit) =
        db.probe_image_candidates_by_packed_stem(&synth.direct_session_id, None, older_stem)?;
    assert_eq!(older_orig, None);
    assert_eq!(older_thumb_hit, Some(fs::canonicalize(&older_thumb)?));

    // 严格拒绝非法 stem（穿越、过短、非十六进制）
    let msg_ts = 1_794_700_800_i64;
    assert_eq!(
        db.probe_image_candidates_by_packed_stem(
            &synth.direct_session_id,
            Some(msg_ts),
            "../../escape"
        )?,
        (None, None)
    );
    assert_eq!(
        db.probe_image_candidates_by_packed_stem(&synth.direct_session_id, Some(msg_ts), "abcdef")?,
        (None, None)
    );
    assert_eq!(
        db.probe_image_candidates_by_packed_stem(
            &synth.direct_session_id,
            Some(msg_ts),
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        )?,
        (None, None)
    );

    // 拒绝经 Windows Junction 逃逸至 source_account_dir 外的目录
    let escape_stem = "99887766554433221100aabbccddeeff";
    let outside_dir = tmp.path().join("outside_packed_secret");
    fs::create_dir_all(&outside_dir)?;
    fs::write(outside_dir.join(format!("{escape_stem}_t.dat")), b"OUTSIDE")?;
    let junction_month = synth
        .source_account_dir
        .join("msg")
        .join("attach")
        .join(&sess_md5)
        .join("2026-12");
    #[cfg(windows)]
    let junction_ok = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&junction_month)
        .arg(&outside_dir)
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(not(windows))]
    let junction_ok = false;
    if junction_ok {
        assert_eq!(
            db.probe_image_candidates_by_packed_stem(
                &synth.direct_session_id,
                Some(msg_ts),
                escape_stem
            )?,
            (None, None),
            "重解析点/Junction 逃逸目录必须被严格拒绝"
        );
    }

    Ok(())
}

#[test]
fn non_message_msg_prefixed_aux_table_does_not_break_cursor_reads()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let conn = rusqlite::Connection::open(synth.decrypted_db_dir.join("message_0.db"))?;
    conn.execute_batch(
        "CREATE TABLE msg_aux_meta (id INTEGER PRIMARY KEY, note TEXT);
         INSERT INTO msg_aux_meta (note) VALUES ('aux');",
    )?;
    drop(conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    let page = db.read_messages_after_cursor(None, 50)?;
    assert_eq!(page.messages.len(), 19);
    Ok(())
}

#[test]
fn list_sessions_filters_placeholders_and_marks_folded_groups()
-> Result<(), Box<dyn std::error::Error>> {
    use chatfolio_core_db::CONTACT_FLAG_FOLDED;

    let tmp = tempdir()?;
    let db_dir = tmp.path().join("with_flag");
    std::fs::create_dir_all(&db_dir)?;

    let contact_conn = rusqlite::Connection::open(db_dir.join("contact.db"))?;
    contact_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE contact(username TEXT PRIMARY KEY, alias TEXT, nick_name TEXT, remark TEXT, head_img_md5 TEXT, flag INTEGER);
         INSERT INTO contact VALUES ('wxid_synthetic_direct', NULL, '普通好友', NULL, NULL, 2);
         INSERT INTO contact VALUES ('synthetic_folded@chatroom', NULL, '已折叠群', NULL, NULL, 268435458);
         INSERT INTO contact VALUES ('synthetic_normal@chatroom', NULL, '普通群', NULL, NULL, 2);
         COMMIT;",
    )?;
    drop(contact_conn);

    let session_conn = rusqlite::Connection::open(db_dir.join("session.db"))?;
    session_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE SessionTable(username TEXT PRIMARY KEY, last_timestamp INTEGER, summary TEXT, last_sender_display_name TEXT);
         INSERT INTO SessionTable VALUES ('@placeholder_foldgroup', 1764320900, '已折叠群: 最新消息', '');
         INSERT INTO SessionTable VALUES ('wxid_synthetic_direct', 1764320800, '在吗', '普通好友');
         INSERT INTO SessionTable VALUES ('synthetic_folded@chatroom', 1764320700, '最新消息', '成员A');
         INSERT INTO SessionTable VALUES ('synthetic_normal@chatroom', 1764320600, '群消息', '成员B');
         COMMIT;",
    )?;
    drop(session_conn);

    let db = AccountDb::open_db_dir(&db_dir, "wxid_synthetic_owner", None)?;
    assert_eq!(
        db.resolve_contact("synthetic_folded@chatroom")
            .map(|c| c.flag & CONTACT_FLAG_FOLDED != 0),
        Some(true)
    );
    let sessions = db.list_sessions()?;
    assert_eq!(sessions.len(), 3);
    assert!(
        !sessions
            .iter()
            .any(|s| s.session_id.starts_with("@placeholder_")),
        "@placeholder_* 系统占位行必须被过滤"
    );
    let folded = sessions
        .iter()
        .find(|s| s.session_id == "synthetic_folded@chatroom")
        .ok_or("missing folded group")?;
    assert!(folded.is_folded);
    assert!(
        sessions
            .iter()
            .filter(|s| s.session_id != "synthetic_folded@chatroom")
            .all(|s| !s.is_folded)
    );

    // 缺少 flag 列的旧版 contact 表应安全回退 flag=0 与 is_folded=false
    let legacy_dir = tmp.path().join("legacy_no_flag");
    std::fs::create_dir_all(&legacy_dir)?;
    let legacy_contact = rusqlite::Connection::open(legacy_dir.join("contact.db"))?;
    legacy_contact.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE contact(username TEXT PRIMARY KEY, nick_name TEXT);
         INSERT INTO contact VALUES ('legacy_group@chatroom', '旧版群');
         COMMIT;",
    )?;
    drop(legacy_contact);

    let legacy_session = rusqlite::Connection::open(legacy_dir.join("session.db"))?;
    legacy_session.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE SessionTable(username TEXT PRIMARY KEY, last_timestamp INTEGER, summary TEXT);
         INSERT INTO SessionTable VALUES ('@placeholder_foldgroup', 1764320500, '占位');
         INSERT INTO SessionTable VALUES ('legacy_group@chatroom', 1764320400, '消息');
         COMMIT;",
    )?;
    drop(legacy_session);

    let legacy_db = AccountDb::open_db_dir(&legacy_dir, "wxid_synthetic_owner", None)?;
    let legacy_sessions = legacy_db.list_sessions()?;
    assert_eq!(legacy_sessions.len(), 1);
    assert!(!legacy_sessions[0].is_folded);
    assert_eq!(
        legacy_db
            .resolve_contact("legacy_group@chatroom")
            .map(|c| c.flag),
        Some(0)
    );

    Ok(())
}

fn setup_biz_and_self_test_dbs(db_dir: &std::path::Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let msg_dir = db_dir.join("message");
    let contact_dir = db_dir.join("contact");
    let session_dir = db_dir.join("session");
    let head_dir = db_dir.join("head_image");
    std::fs::create_dir_all(&msg_dir)?;
    std::fs::create_dir_all(&contact_dir)?;
    std::fs::create_dir_all(&session_dir)?;
    std::fs::create_dir_all(&head_dir)?;

    let contact_conn = rusqlite::Connection::open(contact_dir.join("contact.db"))?;
    contact_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE contact(username TEXT PRIMARY KEY, alias TEXT, nick_name TEXT, remark TEXT, head_img_md5 TEXT, flag INTEGER);
         CREATE TABLE biz_info(username TEXT PRIMARY KEY, type INTEGER);
         INSERT INTO contact VALUES ('wxid_synthetic_me', 'alias_me', '我的昵称', NULL, 'aabbccddeeff00112233445566778899', 1);
         INSERT INTO contact VALUES ('gh_service_01', NULL, '某银行服务号', NULL, NULL, 3);
         INSERT INTO contact VALUES ('gh_sub_01', NULL, '某科技订阅号', NULL, '11223344556677889900aabbccddeeff', 3);
         INSERT INTO biz_info VALUES ('gh_service_01', 1);
         INSERT INTO biz_info VALUES ('gh_sub_01', 0);
         COMMIT;",
    )?;
    drop(contact_conn);

    let head_conn = rusqlite::Connection::open(head_dir.join("head_image.db"))?;
    head_conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;")?;
    let png_bytes = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
    head_conn.execute(
        "CREATE TABLE head_image(username TEXT PRIMARY KEY, md5 TEXT, image_buffer BLOB, update_time INTEGER);",
        [],
    )?;
    head_conn.execute(
        "INSERT INTO head_image VALUES ('wxid_synthetic_me', 'aabbccddeeff00112233445566778899', ?1, 1764320000);",
        [&png_bytes],
    )?;
    head_conn.execute(
        "INSERT INTO head_image VALUES ('alias_fallback_sub', '11223344556677889900aabbccddeeff', ?1, 1764320000);",
        [&png_bytes],
    )?;
    head_conn.execute_batch("COMMIT;")?;
    drop(head_conn);

    let session_conn = rusqlite::Connection::open(session_dir.join("session.db"))?;
    session_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE SessionTable(username TEXT PRIMARY KEY, last_timestamp INTEGER, summary TEXT, last_sender_display_name TEXT);
         INSERT INTO SessionTable VALUES ('brandservicesessionholder', 1764320900, '通知', '某银行服务号');
         INSERT INTO SessionTable VALUES ('brandsessionholder', 1764320850, '文章', '');
         INSERT INTO SessionTable VALUES ('gh_service_01', 1764320800, '服务通知摘要', '');
         INSERT INTO SessionTable VALUES ('gh_sub_01', 1764320700, '推送摘要', '');
         INSERT INTO SessionTable VALUES ('notifymessage', 1764320600, '支付通知', '不应该成为标题');
         COMMIT;",
    )?;
    drop(session_conn);

    // 在 biz_message_0.db 中写入 gh_service_01 的消息表（Msg_<md5("gh_service_01")>）
    let biz_msg_conn = rusqlite::Connection::open(msg_dir.join("biz_message_0.db"))?;
    let service_table = "Msg_78c43abc58025b9c150733571c39a052";
    biz_msg_conn.execute_batch(&format!(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE {service_table}(local_id INTEGER PRIMARY KEY, server_id INTEGER, local_type INTEGER, create_time INTEGER, real_sender_id INTEGER, message_content TEXT, WCDB_CT_message_content INTEGER);
         INSERT INTO {service_table} VALUES (1, 1001, 1, 1764320800, 1, '来自服务号的消息', 0);
         COMMIT;"
    ))?;
    drop(biz_msg_conn);
    Ok(png_bytes)
}

#[test]
fn biz_message_shards_biz_info_classification_and_self_identity_work()
-> Result<(), Box<dyn std::error::Error>> {
    use chatfolio_core_db::{
        SessionKind, read_account_self_avatar, read_account_self_identity,
    };

    let tmp = tempdir()?;
    let db_dir = tmp.path().join("biz_and_self");
    let png_bytes = setup_biz_and_self_test_dbs(&db_dir)?;

    let db = AccountDb::open_db_dir(&db_dir, "wxid_synthetic_me", None)?;
    assert_eq!(db.inventory().message_shards.len(), 1);

    let sessions = db.list_sessions()?;
    assert_eq!(sessions.len(), 3);
    assert!(
        !sessions
            .iter()
            .any(|s| s.session_id == "brandservicesessionholder"
                || s.session_id == "brandsessionholder"),
        "存在订阅号子项时应过滤品牌折叠占位行"
    );

    let srv = sessions
        .iter()
        .find(|s| s.session_id == "gh_service_01")
        .ok_or("missing service session")?;
    assert_eq!(srv.session_kind, SessionKind::ServiceAccount);

    let sub = sessions
        .iter()
        .find(|s| s.session_id == "gh_sub_01")
        .ok_or("missing subscription session")?;
    assert_eq!(sub.session_kind, SessionKind::SubscriptionAccount);
    // gh_sub_01 在 head_image 中无 username 直接匹配，应按 contact.head_img_md5 兜底命中
    assert!(db.read_head_image("gh_sub_01")?.is_some());

    let notify = sessions
        .iter()
        .find(|s| s.session_id == "notifymessage")
        .ok_or("missing notifymessage")?;
    assert_eq!(notify.session_kind, SessionKind::System);
    assert_eq!(notify.title, "notifymessage");

    let page = db.read_session_messages_desc("gh_service_01", None, 10)?;
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].record.text, "来自服务号的消息");

    let cursor_batch = db.read_messages_after_cursor(None, 10)?;
    assert_eq!(cursor_batch.messages.len(), 1);

    let identity = read_account_self_identity(&db_dir, "wxid_synthetic_me")?;
    assert_eq!(identity.nick_name.as_deref(), Some("我的昵称"));
    assert_eq!(identity.alias.as_deref(), Some("alias_me"));
    assert_eq!(identity.display_name.as_deref(), Some("我的昵称"));
    assert!(identity.has_avatar);

    let avatar = read_account_self_avatar(&db_dir, "wxid_synthetic_me")?
        .ok_or("missing self avatar")?;
    assert_eq!(avatar.bytes, png_bytes);

    Ok(())
}

#[test]
fn emoticon_db_discovery_and_lookup_excludes_urls_and_keys() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    let emoticon_db_path = synth.decrypted_db_dir.join("emoticon.db");
    let conn = rusqlite::Connection::open(&emoticon_db_path)?;
    conn.execute_batch(
        "CREATE TABLE kNonStoreEmoticonTable (
            md5 TEXT PRIMARY KEY,
            caption TEXT,
            width INTEGER,
            height INTEGER,
            product_id TEXT,
            ext TEXT,
            cdn_url TEXT,
            aes_key TEXT
        );",
    )?;
    conn.execute(
        "INSERT INTO kNonStoreEmoticonTable VALUES (?1, ?2, 240, 240, 'com.synthetic.pack', 'gif', 'https://example.invalid/emoji.gif', 'LEAKED_AES_KEY')",
        ["AABBCCDDEEFF00112233445566778899", "大笑"],
    )?;
    conn.execute(
        "INSERT INTO kNonStoreEmoticonTable VALUES (?1, ?2, 128, 128, 'com.synthetic.pack', '.webp', 'https://example.invalid/ignore', 'BAD_KEY')",
        ["11223344556677889900aabbccddeeff", "https://example.invalid/caption_url"],
    )?;
    drop(conn);

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    assert_eq!(db.inventory().emoticon_db.as_deref(), Some(emoticon_db_path.as_path()));

    let found = db
        .lookup_emoticon_by_md5("aabbccddeeff00112233445566778899")?
        .ok_or("expected emoticon record")?;
    assert_eq!(found.caption.as_deref(), Some("大笑"));
    assert_eq!(found.width, Some(240));
    assert_eq!(found.height, Some(240));
    assert_eq!(found.product_id.as_deref(), Some("com.synthetic.pack"));
    assert_eq!(found.ext.as_deref(), Some("gif"));

    let listed = db.list_emoticon_records(10)?;
    assert_eq!(listed.len(), 2);
    let url_caption_item = listed
        .iter()
        .find(|item| item.md5 == "11223344556677889900aabbccddeeff")
        .ok_or("missing second emoticon item")?;
    assert_eq!(url_caption_item.caption, None, "含 URL 的 caption 必须被清洗");
    assert_eq!(url_caption_item.ext.as_deref(), Some("webp"));

    let listed_json = serde_json::to_string(&listed)?;
    assert!(!listed_json.contains("example.invalid"));
    assert!(!listed_json.contains("LEAKED_AES_KEY"));
    assert_eq!(db.lookup_emoticon_by_md5("../bad")?, None);

    Ok(())
}

#[test]
fn probe_local_video_and_file_attachment_handles_fallback_and_blocks_escapes()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;

    // 1. msg/video/2026-11 回退探测视频与缩略图（无 hardlink）
    let no_hl_video_md5 = "1234567890abcdef1234567890abcdef";
    let video_dir = synth.source_account_dir.join("msg").join("video").join("2026-11");
    fs::create_dir_all(&video_dir)?;
    let expected_video = video_dir.join(format!("{no_hl_video_md5}.mp4"));
    let expected_thumb = video_dir.join(format!("{no_hl_video_md5}.jpg"));
    fs::write(&expected_video, b"SYNTHETIC_MP4_PAYLOAD")?;
    fs::write(&expected_thumb, b"\xFF\xD8\xFF\xE0SYNTHETIC_JPG")?;

    // 2. msg/file/2026-11 回退与 hardlink.db 命中（含 report.pdf）
    let file_dir = synth.source_account_dir.join("msg").join("file").join("2026-11");
    fs::create_dir_all(&file_dir)?;
    let report_pdf = file_dir.join("report.pdf");
    fs::write(&report_pdf, b"%PDF-1.4\nSYNTHETIC_PDF")?;
    let fallback_doc = file_dir.join("fallback_notes.txt");
    fs::write(&fallback_doc, b"notes")?;

    let outside_dir = tmp.path().join("outside_escape");
    fs::create_dir_all(&outside_dir)?;
    fs::write(outside_dir.join("secret.mp4"), b"OUTSIDE")?;

    #[cfg(windows)]
    {
        let junc = synth.source_account_dir.join("msg").join("video").join("2099-01");
        let _ = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&junc)
            .arg(&outside_dir)
            .output();
    }

    let binding = open_offline_source(
        &synth.source_account_dir,
        None,
        &synth.workspace_accounts_dir,
    )?;
    let db = AccountDb::open(binding)?;

    let (vid, thumb) = db.probe_local_video_candidates(Some(no_hl_video_md5), Some(1_764_317_400))?;
    assert_eq!(vid, Some(fs::canonicalize(&expected_video)?));
    assert_eq!(thumb, Some(fs::canonicalize(&expected_thumb)?));

    // 通过 hardlink.db 命中 report.pdf
    let hit_hl = db.probe_local_file_attachment(
        Some(&synth.existing_file_md5),
        Some("report.pdf"),
        Some(1_764_316_950),
    )?;
    assert_eq!(hit_hl, Some(fs::canonicalize(&report_pdf)?));

    // 通过文件名回退命中 msg/file/2026-11/fallback_notes.txt
    let hit_fb = db.probe_local_file_attachment(
        None,
        Some("fallback_notes.txt"),
        Some(1_764_316_950),
    )?;
    assert_eq!(hit_fb, Some(fs::canonicalize(&fallback_doc)?));

    // 拦截路径穿越与越界
    assert_eq!(
        db.probe_local_file_attachment(None, Some("../escape.pdf"), None)?,
        None
    );
    assert_eq!(
        db.probe_local_video_candidates(Some("../bad"), None)?,
        (None, None)
    );
    assert_eq!(
        db.probe_local_video_candidates(Some("secret"), None)?,
        (None, None)
    );

    Ok(())
}

#[test]
fn list_sessions_reads_unread_count_and_handles_missing_or_negative_values()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let db_dir = tmp.path().join("with_unread");
    std::fs::create_dir_all(&db_dir)?;

    let session_conn = rusqlite::Connection::open(db_dir.join("session.db"))?;
    session_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE SessionTable(username TEXT PRIMARY KEY, unread_count INTEGER, last_timestamp INTEGER, summary TEXT);
         INSERT INTO SessionTable VALUES ('wxid_synthetic_read', 0, 1764320900, '已读消息');
         INSERT INTO SessionTable VALUES ('wxid_synthetic_unread', 5, 1764320800, '未读消息');
         INSERT INTO SessionTable VALUES ('wxid_synthetic_neg', -3, 1764320700, '负数钳位');
         COMMIT;",
    )?;
    drop(session_conn);

    let db = AccountDb::open_db_dir(&db_dir, "wxid_synthetic_owner", None)?;
    let sessions = db.list_sessions()?;
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0].session_id, "wxid_synthetic_read");
    assert_eq!(sessions[0].unread_count, 0);
    assert_eq!(sessions[1].session_id, "wxid_synthetic_unread");
    assert_eq!(sessions[1].unread_count, 5);
    assert_eq!(sessions[2].session_id, "wxid_synthetic_neg");
    assert_eq!(sessions[2].unread_count, 0);

    // 缺少 unread_count 列的旧表应安全回退 0
    let legacy_dir = tmp.path().join("legacy_no_unread");
    std::fs::create_dir_all(&legacy_dir)?;
    let legacy_conn = rusqlite::Connection::open(legacy_dir.join("session.db"))?;
    legacy_conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;
         CREATE TABLE SessionTable(username TEXT PRIMARY KEY, last_timestamp INTEGER, summary TEXT);
         INSERT INTO SessionTable VALUES ('wxid_synthetic_legacy', 1764320600, '旧表摘要');
         COMMIT;",
    )?;
    drop(legacy_conn);

    let legacy_db = AccountDb::open_db_dir(&legacy_dir, "wxid_synthetic_owner", None)?;
    let legacy_sessions = legacy_db.list_sessions()?;
    assert_eq!(legacy_sessions.len(), 1);
    assert_eq!(legacy_sessions[0].unread_count, 0);

    Ok(())
}
