use std::collections::BTreeSet;
use std::fs;

use memotrace_core_db::synthetic::generate_synthetic_account;
use memotrace_core_db::{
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

    // 模拟真实微信 4.2 db_storage 同目录存在的 *_fts.db 与 message_resource.db
    for extra in [
        "contact_fts.db",
        "message_fts.db",
        "message_resource.db",
        "biz_message_0.db",
    ] {
        fs::copy(db_dir.join("message_0.db"), db_dir.join(extra))?;
    }

    let inv = memotrace_core_db::scan_account_db_dir(db_dir)?;
    let msg_names: Vec<&str> = inv.message_shards.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(msg_names, vec!["message_0.db", "message_1.db"]);
    assert_eq!(
        inv.contact_db.as_deref().and_then(|p| p.file_name()).and_then(|s| s.to_str()),
        Some("contact.db")
    );
    Ok(())
}
