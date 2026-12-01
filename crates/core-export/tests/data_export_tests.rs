//! `chatfolio-core-export` Markdown 归档与增量游标 JSON 导出集成测试（零真实隐私数据、零 `.unwrap()` / `.expect()`）。

use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{AccountBinding, AccountDb, MessageKind, MessageRecord};
use chatfolio_core_export::{
    ExportAccountSource, ExportCursor, ExportCursorFile, ExportError, ExportFormat, ExportProgress,
    ExportSummary, JsonExportRequest, MarkdownExportRequest, MediaExportOptions,
    export_accounts_json, export_accounts_markdown, summarize_single_record,
    validate_export_output_dir,
};
use chatfolio_core_media::{AccountMediaCache, DecodeOutcome, WXAM_HEADER_PREFIX};
use rusqlite::Connection;
use tempfile::TempDir;

fn must_ok<T, E: Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(err) => panic!("{ctx}: {err}"),
    }
}

fn open_fast_test_db(path: &Path, ctx: &str) -> Connection {
    let conn = must_ok(Connection::open(path), ctx);
    must_ok(
        conn.execute_batch(
            "PRAGMA synchronous = OFF;
             PRAGMA journal_mode = MEMORY;
             BEGIN;",
        ),
        "开启测试库事务写盘模式",
    );
    conn
}

fn commit_fast_test_db(conn: &Connection) {
    must_ok(conn.execute_batch("COMMIT;"), "提交测试库事务");
}

fn synthetic_jpeg_bytes(payload_len: usize) -> Vec<u8> {
    let mut img = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00];
    for idx in img.len()..payload_len {
        let b = u8::try_from((idx * 31 + 7) % 251).unwrap_or(0);
        img.push(b);
    }
    img.extend_from_slice(&[0xFF, 0xD9]);
    img
}

fn synthetic_png_bytes() -> Vec<u8> {
    vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00,
    ]
}

fn synthetic_wxam_bytes() -> Vec<u8> {
    let hevc = [
        0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60, 0x00, 0x00, 0x00,
        0x01, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x44, 0x01,
        0xC1, 0x73, 0xD1, 0x89, 0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAF, 0x12, 0x34, 0x56, 0x78,
    ];
    let offset = 16_u32;
    let len = u32::try_from(hevc.len()).unwrap_or(0);
    let mut wxgf = Vec::with_capacity(16 + hevc.len());
    wxgf.extend_from_slice(WXAM_HEADER_PREFIX);
    wxgf.extend_from_slice(&1_u32.to_le_bytes());
    wxgf.extend_from_slice(&offset.to_le_bytes());
    wxgf.extend_from_slice(&len.to_le_bytes());
    wxgf.extend_from_slice(&hevc);
    wxgf
}

fn synthetic_valid_tencent_silk() -> Vec<u8> {
    let mut silk = Vec::new();
    silk.push(0x02);
    silk.extend_from_slice(b"#!SILK_V3");
    silk.extend_from_slice(&0_i16.to_le_bytes());
    silk.extend_from_slice(&0_i16.to_le_bytes());
    silk.extend_from_slice(&(-1_i16).to_le_bytes());
    silk
}

fn collect_files_with_ext(dir: &Path, target_ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_with_ext(&path, target_ext, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some(target_ext) {
            out.push(path);
        }
    }
}

fn open_synthetic_source_with_override(
    base_dir: &Path,
    account_id_override: Option<&str>,
    wxid_override: Option<&str>,
) -> (ExportAccountSource, PathBuf, PathBuf, String, String) {
    let synth = must_ok(generate_synthetic_account(base_dir), "生成合成账号");
    let account_id = account_id_override.unwrap_or(&synth.account_id).to_owned();
    let wxid = wxid_override.unwrap_or(&synth.wxid).to_owned();
    let binding = AccountBinding {
        account_id: account_id.clone(),
        wxid: wxid.clone(),
        display_name: format!("演示用户({account_id})"),
        source_account_dir: Some(synth.source_account_dir.clone()),
        decrypted_db_dir: synth.decrypted_db_dir.clone(),
    };
    let db = must_ok(AccountDb::open(binding), "只读打开合成 AccountDb");
    let media_cache = must_ok(
        AccountMediaCache::open_existing(base_dir.join("workspace"), &account_id),
        "绑定 AccountMediaCache",
    );
    let source = ExportAccountSource {
        account_id,
        wxid,
        display_name: "我(合成账号)".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir.clone()),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir.clone(),
    };
    (
        source,
        synth.decrypted_db_dir,
        synth.source_account_dir,
        synth.direct_session_id,
        synth.group_session_id,
    )
}

fn find_direct_msg_table(conn: &Connection) -> String {
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name"),
        "查询消息表",
    );
    let mut rows = must_ok(stmt.query([]), "执行表查询");
    while let Ok(Some(row)) = rows.next() {
        let name: String = must_ok(row.get(0), "读取表名");
        let count: i64 = must_ok(
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{name}\""), [], |r| r.get(0)),
            "统计行数",
        );
        if count >= 5 {
            return name;
        }
    }
    panic!("未找到单聊消息表");
}

fn inject_markdown_and_media_records(db_dir: &Path, source_account_dir: &Path) {
    let valid_v1_md5 = "44444444444444444444444444444444";
    let wxam_md5 = "55555555555555555555555555555555";
    let emoji_md5 = "66666666666666666666666666666666";

    inject_test_media_fixtures(db_dir, source_account_dir, valid_v1_md5, wxam_md5, emoji_md5);
    inject_test_messages(db_dir, valid_v1_md5, wxam_md5, emoji_md5);
}

fn inject_test_media_fixtures(
    db_dir: &Path,
    source_account_dir: &Path,
    valid_v1_md5: &str,
    wxam_md5: &str,
    emoji_md5: &str,
) {
    let attach_dir = source_account_dir.join("msg").join("attach").join("2026-11");
    let jpeg = synthetic_jpeg_bytes(420);
    let v1_xor: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x5A).collect();
    must_ok(fs::write(attach_dir.join("v1_shared.dat"), v1_xor), "写入 V1 图片");

    let wxam_bytes = synthetic_wxam_bytes();
    must_ok(fs::write(attach_dir.join("wxam_orig.dat"), wxam_bytes), "写入 WxAM 原图");
    let thumb_v1: Vec<u8> = synthetic_jpeg_bytes(180).iter().map(|&b| b ^ 0x33).collect();
    must_ok(
        fs::write(attach_dir.join("wxam_orig_t.dat"), thumb_v1),
        "写入 WxAM 缩略图",
    );

    let emoji_dir = source_account_dir
        .join("business")
        .join("emoticon")
        .join("Persist")
        .join(&emoji_md5[..2]);
    must_ok(fs::create_dir_all(&emoji_dir), "创建本地表情目录");
    must_ok(
        fs::write(emoji_dir.join(emoji_md5), synthetic_png_bytes()),
        "写入本地明文表情 PNG",
    );

    let hardlink_conn = open_fast_test_db(&db_dir.join("hardlink.db"), "打开 hardlink.db");
    must_ok(
        hardlink_conn.execute(
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'v1_shared.dat', 420, NULL, 1)",
            [valid_v1_md5],
        ),
        "插入 V1 hardlink",
    );
    must_ok(
        hardlink_conn.execute(
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'wxam_orig.dat', 64, NULL, 1)",
            [wxam_md5],
        ),
        "插入 WxAM 原图 hardlink",
    );
    must_ok(
        hardlink_conn.execute(
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'wxam_orig_t.dat', 180, NULL, 1)",
            [wxam_md5],
        ),
        "插入 WxAM 缩略图 hardlink",
    );
    commit_fast_test_db(&hardlink_conn);

    let media_conn = open_fast_test_db(&db_dir.join("media_0.db"), "打开 media_0.db");
    must_ok(
        media_conn.execute(
            "UPDATE VoiceInfo SET voice_data = ?1 WHERE server_id = 700003",
            [synthetic_valid_tencent_silk()],
        ),
        "更新合成语音为有效 SILK v3",
    );
    commit_fast_test_db(&media_conn);
}

fn inject_test_messages(db_dir: &Path, valid_v1_md5: &str, wxam_md5: &str, emoji_md5: &str) {
    let msg_conn = open_fast_test_db(&db_dir.join("message_0.db"), "打开 message_0.db");
    let table_name = find_direct_msg_table(&msg_conn);

    let md_injection = "# 伪标题\n| 列1 | 列2 |\n[恶意链接](javascript:alert(1)) <img onerror=alert(1)> *斜体* `代码`";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (20, 700020, 1, 2, 1764403200, 0, ?1, NULL)"),
            [md_injection],
        ),
        "插入 Markdown 转义测试文本",
    );

    let img_with_aes = format!(
        r#"<msg><img md5="{valid_v1_md5}" aeskey="TOP_SECRET_MD_AES_KEY_123" cdnthumbaeskey="SECRET_THUMB_999" length="420" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (21, 700021, 3, 2, 1764403210, 0, ?1, NULL)"),
            [img_with_aes.as_bytes()],
        ),
        "插入带 aeskey 的 V1 图片消息",
    );

    let wxam_img = format!(
        r#"<msg><img md5="{wxam_md5}" aeskey="WXAM_SECRET_KEY_XYZ" length="64" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (22, 700022, 3, 1, 1764403220, 0, ?1, NULL)"),
            [wxam_img.as_bytes()],
        ),
        "插入 WxAM 降级图片消息",
    );

    let quote_sensitive = r#"<msg><appmsg><type>57</type><title>回复引文</title><refermsg><type>3</type><svrid>700021</svrid><displayname>Alice</displayname><content><msg><img aeskey="QUOTE_SECRET_AES_KEY_789" /></msg></content></refermsg></appmsg></msg>"#;
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (23, 700023, 49, 1, 1764403230, 0, ?1, NULL)"),
            [quote_sensitive.as_bytes()],
        ),
        "插入含敏感 XML 的引用消息",
    );

    let local_emoji = format!(
        r#"<msg><emoji md5="{emoji_md5}" productid="com.synthetic.local" cdnurl="https://example.invalid/cdn" width="120" height="120" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (24, 700024, 47, 2, 1764403240, 0, ?1, NULL)"),
            [local_emoji.as_bytes()],
        ),
        "插入本地表情消息",
    );

    let unsafe_link = r"<msg><appmsg><type>5</type><title>危险脚本链接</title><des>不应渲染为点击链接</des><url>javascript:alert(1)</url></appmsg></msg>";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (25, 700025, 49, 2, 1764403250, 0, ?1, NULL)"),
            [unsafe_link.as_bytes()],
        ),
        "插入不安全协议链接消息",
    );
    commit_fast_test_db(&msg_conn);
}

#[test]
fn markdown_export_covers_16_kinds_escaping_relative_dedup_assets_and_text_only() {
    let tmp = must_ok(TempDir::new(), "创建 Markdown 测试临时目录");
    let (src_a, db_a, src_dir_a, _, _) = open_synthetic_source_with_override(
        &tmp.path().join("acct_a"),
        Some("wxid_synthetic_md_a"),
        None,
    );
    inject_markdown_and_media_records(&db_a, &src_dir_a);

    let (src_b, db_b, src_dir_b, _, _) = open_synthetic_source_with_override(
        &tmp.path().join("acct_b"),
        Some("wxid_synthetic_md_b"),
        None,
    );
    inject_markdown_and_media_records(&db_b, &src_dir_b);

    let out_media = tmp.path().join("md_with_media");
    let req_media = MarkdownExportRequest {
        accounts: vec![src_a.clone(), src_b.clone()],
        output_dir: out_media.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::all(),
    };
    let report = must_ok(
        export_accounts_markdown(&req_media, None, None),
        "执行带媒体 Markdown 导出",
    );
    assert!(!report.cancelled);
    assert_eq!(report.account_count, 2);
    assert_eq!(report.session_count, 4);
    assert!(report.assets_written >= 3);
    assert!(report.assets_deduplicated >= 3);
    assert!(report.decoded_media > 0);
    assert!(report.fallback_media > 0);
    assert!(report.missing_media > 0);

    let readme = must_ok(fs::read_to_string(&report.readme_path), "读取 README.md");
    assert!(readme.contains("## 账号与会话索引"));
    assert!(readme.contains("wxid_synthetic_md_a"));
    assert!(readme.contains("wxid_synthetic_md_b"));
    assert!(!readme.to_ascii_lowercase().contains("aeskey"));
    assert!(!readme.to_ascii_lowercase().contains("aes_key"));

    let mut md_files = Vec::new();
    collect_files_with_ext(&out_media.join("accounts"), "md", &mut md_files);
    assert_eq!(md_files.len(), 4);

    let mut combined_md = String::new();
    for path in &md_files {
        let content = must_ok(fs::read_to_string(path), "读取会话 Markdown");
        assert!(!content.to_ascii_lowercase().contains("aes_key"));
        assert!(!content.to_ascii_lowercase().contains("aeskey"));
        assert!(!content.contains("TOP_SECRET_MD_AES_KEY_123"));
        assert!(!content.contains("QUOTE_SECRET_AES_KEY_789"));
        assert!(!content.contains("<refermsg"));
        assert!(content.contains("## 2025-11-28"));
        combined_md.push_str(&content);
    }

    // 验证全部 16 种消息排版与 MergedForward 嵌套缩进
    assert!(combined_md.contains("![图片](../../assets/"));
    assert!(combined_md.contains("[语音 WAV](../../assets/"));
    assert!(combined_md.contains("![表情](../../assets/"));
    assert!(combined_md.contains("![图片缩略图](../../assets/"));
    assert!(combined_md.contains("ffmpeg"));
    assert!(combined_md.contains("[文件] report.pdf"));
    assert!(combined_md.contains("[ChatFolio 架构文档](https://example.invalid/doc)"));
    assert!(combined_md.contains("> 引用 Alice："));
    assert!(combined_md.contains("**[合并转发] 项目周会记录**"));
    assert!(combined_md.contains("  - **Charlie**"));
    assert!(combined_md.contains("[系统消息]"));
    assert!(combined_md.contains("[红包]"));
    assert!(combined_md.contains("[转账]"));
    assert!(combined_md.contains("[通话]"));
    assert!(combined_md.contains("[位置]"));
    assert!(combined_md.contains("[小程序]"));
    assert!(combined_md.contains("[未知消息 type=9999]"));

    // 验证 Markdown 注入转义与不安全链接拦截
    assert!(combined_md.contains("\\# 伪标题"));
    assert!(combined_md.contains("\\| 列1 \\| 列2 \\|"));
    assert!(combined_md.contains("\\<img onerror=alert\\(1\\)\\>"));
    assert!(!combined_md.contains("](javascript:alert(1))"));
    assert!(combined_md.contains("非 HTTP 链接已纯文本化"));

    // 验证纯文本模式不写出任何 assets/
    let out_text_only = tmp.path().join("md_text_only");
    let req_text = MarkdownExportRequest {
        accounts: vec![src_a],
        output_dir: out_text_only.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
    };
    let text_report = must_ok(
        export_accounts_markdown(&req_text, None, None),
        "执行纯文本 Markdown 导出",
    );
    assert_eq!(text_report.assets_written, 0);
    assert_eq!(text_report.assets_deduplicated, 0);
    assert!(!out_text_only.join("assets").exists());
}

fn append_same_second_and_newer_delta(db_dir: &Path, group_table: &str) {
    let conn1 = open_fast_test_db(&db_dir.join("message_1.db"), "打开 message_1.db");
    must_ok(
        conn1.execute(
            &format!("INSERT INTO \"{group_table}\" VALUES (200, 800201, 1, 2, 1764320000, 0, ?1, NULL)"),
            ["同秒同local_id跨分片消息_R2_shard1"],
        ),
        "插入同秒同 local_id 跨分片消息",
    );
    must_ok(
        conn1.execute(
            &format!("INSERT INTO \"{group_table}\" VALUES (202, 800203, 1, 2, 1764320050, 0, ?1, NULL)"),
            ["后续新秒消息_R2_shard1"],
        ),
        "插入后续新秒消息",
    );
    commit_fast_test_db(&conn1);
    drop(conn1);

    let conn0 = open_fast_test_db(&db_dir.join("message_0.db"), "再次打开 message_0.db");
    must_ok(
        conn0.execute(
            &format!("INSERT INTO \"{group_table}\" VALUES (201, 800202, 1, 1, 1764320000, 0, ?1, NULL)"),
            ["同秒更高local_id消息_R2_shard0"],
        ),
        "插入同秒更高 local_id 消息",
    );
    commit_fast_test_db(&conn0);
}

fn assert_json_dir_sanitized(out_dir: &Path, expected_files: usize) {
    let mut jsons = Vec::new();
    collect_files_with_ext(&out_dir.join("accounts"), "json", &mut jsons);
    assert_eq!(jsons.len(), expected_files);
    for p in &jsons {
        let raw = must_ok(fs::read_to_string(p), "读取会话 JSON");
        assert!(!raw.to_ascii_lowercase().contains("aeskey"));
        assert!(!raw.to_ascii_lowercase().contains("aes_key"));
        assert!(!raw.contains("TOP_SECRET_MD_AES_KEY_123"));
        assert!(!raw.contains("<refermsg"));
    }
}

fn read_cursor_file(path: &Path) -> ExportCursorFile {
    let bytes = must_ok(fs::read(path), "读取 cursor.json");
    must_ok(serde_json::from_slice(&bytes), "解析 cursor.json")
}

fn run_json_round(
    src: &ExportAccountSource,
    output_dir: PathBuf,
    media: MediaExportOptions,
    cursor_path: Option<PathBuf>,
    cursor_out_path: Option<PathBuf>,
) -> chatfolio_core_export::JsonExportReport {
    must_ok(
        export_accounts_json(
            &JsonExportRequest {
                accounts: vec![reopen_source(src)],
                output_dir,
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media,
                cursor_path,
                cursor_out_path,
                since_timestamp: None,
            },
            None,
            None,
        ),
        "执行 JSON 导出轮次",
    )
}

#[test]
fn json_export_two_round_same_second_cross_shard_cursor_and_zero_delta_idempotency() {
    let tmp = must_ok(TempDir::new(), "创建 JSON 增量游标测试目录");
    let base = tmp.path().join("synth_ws");
    let (src_r1, db_dir, src_dir, direct_id, group_id) =
        open_synthetic_source_with_override(&base, None, None);
    inject_markdown_and_media_records(&db_dir, &src_dir);

    let conn0 = open_fast_test_db(&db_dir.join("message_0.db"), "打开 message_0.db");
    let group_table = find_table_for_session(&conn0, &group_id);
    must_ok(
        conn0.execute(
            &format!("INSERT INTO \"{group_table}\" VALUES (200, 800200, 1, 2, 1764320000, 0, ?1, NULL)"),
            ["同秒第一轮消息_R1_shard0"],
        ),
        "插入第一轮同秒基准消息",
    );
    commit_fast_test_db(&conn0);
    drop(conn0);

    let out_r1 = tmp.path().join("json_r1");
    let r1 = run_json_round(&src_r1, out_r1.clone(), MediaExportOptions::all(), None, None);
    assert!(!r1.cancelled);
    assert_eq!(r1.session_count, 2);
    assert_eq!(r1.skipped_by_cursor, 0);
    assert!(r1.assets_written >= 3);
    let cursor_r1 = read_cursor_file(&r1.cursor_out_path);
    assert_eq!(cursor_r1.schema_version, 1);
    assert_json_dir_sanitized(&out_r1, 2);

    append_same_second_and_newer_delta(&db_dir, &group_table);

    let out_r2 = tmp.path().join("json_r2");
    let custom_r2_cursor = tmp.path().join("r2_cursor.json");
    let r2 = run_json_round(
        &src_r1,
        out_r2.clone(),
        MediaExportOptions::none(),
        Some(r1.cursor_out_path.clone()),
        Some(custom_r2_cursor.clone()),
    );
    assert_eq!(r2.total_messages, 3);
    assert_eq!(r2.session_count, 1);
    assert_eq!(r2.skipped_by_cursor, r1.total_messages);
    assert_eq!(r2.global_next_since, Some(1_764_403_250));

    let mut r2_jsons = Vec::new();
    collect_files_with_ext(&out_r2.join("accounts"), "json", &mut r2_jsons);
    assert_eq!(r2_jsons.len(), 1);
    let r2_body = must_ok(fs::read_to_string(&r2_jsons[0]), "读取第二轮会话 JSON");
    assert!(r2_body.contains("同秒同local_id跨分片消息_R2_shard1"));
    assert!(r2_body.contains("同秒更高local_id消息_R2_shard0"));
    assert!(r2_body.contains("后续新秒消息_R2_shard1"));
    assert!(!r2_body.contains("同秒第一轮消息_R1_shard0"));

    let cursor_r2 = read_cursor_file(&custom_r2_cursor);
    let direct_key = format!("{}::{direct_id}", src_r1.account_id);
    let group_key = format!("{}::{group_id}", src_r1.account_id);
    assert_eq!(cursor_r2.sessions.get(&direct_key), cursor_r1.sessions.get(&direct_key));
    assert_eq!(
        cursor_r2.sessions.get(&group_key).map(|w| w.last_timestamp),
        Some(1_764_320_050)
    );
    assert_eq!(
        cursor_r2.sessions.get(&group_key).map(|w| w.exported_count),
        cursor_r1.sessions.get(&group_key).map(|w| w.exported_count + 3)
    );

    let r3 = run_json_round(
        &src_r1,
        tmp.path().join("json_r3"),
        MediaExportOptions::none(),
        Some(custom_r2_cursor),
        None,
    );
    assert_eq!(r3.total_messages, 0);
    assert_eq!(r3.session_count, 0);
    assert_eq!(r3.skipped_by_cursor, r1.total_messages + 3);
    assert_eq!(r3.global_next_since, r2.global_next_since);
    assert_eq!(read_cursor_file(&r3.cursor_out_path).sessions, cursor_r2.sessions);
}

#[test]
fn json_export_since_timestamp_filter_skips_older_messages() {
    let tmp = must_ok(TempDir::new(), "创建 since_timestamp 测试目录");
    let base = tmp.path().join("synth_ws");
    let (src, _, _, _, group_id) = open_synthetic_source_with_override(&base, None, None);

    let r_since = must_ok(
        export_accounts_json(
            &JsonExportRequest {
                accounts: vec![src],
                output_dir: tmp.path().join("json_since"),
                session_ids: Some(vec![group_id]),
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::none(),
                cursor_path: None,
                cursor_out_path: None,
                since_timestamp: Some(1_764_317_500),
            },
            None,
            None,
        ),
        "执行 since_timestamp 导出",
    );
    assert_eq!(r_since.total_messages, 1);
    assert_eq!(r_since.skipped_by_cursor, 8);
    assert_eq!(r_since.global_next_since, Some(1_764_317_500));
}

#[test]
fn export_errors_on_missing_or_invalid_cursor_and_overlap_paths() {
    let tmp = must_ok(TempDir::new(), "创建安全边界测试目录");
    let base = tmp.path().join("synth");
    let (src, db_dir, src_dir, _, _) = open_synthetic_source_with_override(&base, None, None);

    let missing_cursor = tmp.path().join("nonexistent_cursor.json");
    let req_missing = JsonExportRequest {
        accounts: vec![src.clone()],
        output_dir: tmp.path().join("out_missing_cursor"),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
        cursor_path: Some(missing_cursor),
        cursor_out_path: None,
        since_timestamp: None,
    };
    assert!(export_accounts_json(&req_missing, None, None).is_err());

    let bad_cursor = tmp.path().join("bad_cursor.json");
    must_ok(fs::write(&bad_cursor, b"{not valid json"), "写入损坏游标");
    let req_bad = JsonExportRequest {
        accounts: vec![src.clone()],
        output_dir: tmp.path().join("out_bad_cursor"),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
        cursor_path: Some(bad_cursor),
        cursor_out_path: None,
        since_timestamp: None,
    };
    assert!(export_accounts_json(&req_bad, None, None).is_err());

    let md_overlap = MarkdownExportRequest {
        accounts: vec![src.clone()],
        output_dir: db_dir.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
    };
    assert!(matches!(
        export_accounts_markdown(&md_overlap, None, None),
        Err(ExportError::PathOverlap { .. })
    ));

    let cursor_in_src = src_dir.join("cursor.json");
    let json_cursor_overlap = JsonExportRequest {
        accounts: vec![src],
        output_dir: tmp.path().join("safe_out"),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
        cursor_path: None,
        cursor_out_path: Some(cursor_in_src.clone()),
        since_timestamp: None,
    };
    assert!(matches!(
        export_accounts_json(&json_cursor_overlap, None, None),
        Err(ExportError::PathOverlap { .. })
    ));
    assert!(!cursor_in_src.exists());
    assert!(validate_export_output_dir(&tmp.path().join("safe_out"), &[db_dir, src_dir]).is_ok());
}

#[test]
fn export_cancel_preserves_existing_cursor_and_keeps_compat_types() {
    let tmp = must_ok(TempDir::new(), "创建取消保真测试目录");
    let base = tmp.path().join("synth");
    let (src, _, _, _, _) = open_synthetic_source_with_override(&base, None, None);

    let existing_cursor_path = tmp.path().join("protected_cursor.json");
    let sentinel = r#"{"schema_version":1,"generated_at_unix":1,"global_next_since":42,"sessions":{}}"#;
    must_ok(
        fs::write(&existing_cursor_path, sentinel),
        "写入已有游标占位文件",
    );

    let cancel_flag = AtomicBool::new(false);
    let on_progress = |p: &ExportProgress| {
        if p.phase == "exporting_messages" {
            cancel_flag.store(true, Ordering::Relaxed);
        }
    };
    let req_cancel = JsonExportRequest {
        accounts: vec![src],
        output_dir: tmp.path().join("out_cancelled"),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::none(),
        cursor_path: None,
        cursor_out_path: Some(existing_cursor_path.clone()),
        since_timestamp: None,
    };
    let cancelled_report = must_ok(
        export_accounts_json(&req_cancel, Some(&cancel_flag), Some(&on_progress)),
        "执行中途取消 JSON 导出",
    );
    assert!(cancelled_report.cancelled);
    assert_eq!(
        must_ok(fs::read_to_string(&existing_cursor_path), "读取未被覆写游标"),
        sentinel
    );

    let cursor = ExportCursor {
        session_id: "wxid_synthetic_alice".to_owned(),
        since_timestamp: Some(100),
        next_since: Some(200),
    };
    assert_eq!(cursor.next_since, Some(200));
    let msg = MessageRecord {
        local_id: 1,
        server_id: 2,
        session_id: "s1".to_owned(),
        sender_id: "u1".to_owned(),
        sender_name: "U1".to_owned(),
        is_self: false,
        timestamp: 150,
        kind: MessageKind::Image,
        text: String::new(),
    };
    let outcome = DecodeOutcome::FallbackThumbnail {
        thumbnail_path: None,
        reason: "本地缩略图回退".to_owned(),
    };
    let summary: ExportSummary = summarize_single_record(ExportFormat::Markdown, &msg, Some(&outcome));
    assert_eq!(summary.format, ExportFormat::Markdown);
    assert_eq!(summary.fallback_media, 1);
}

fn find_table_for_session(conn: &Connection, session_id: &str) -> String {
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name"),
        "查询会话表",
    );
    let mut rows = must_ok(stmt.query([]), "执行表查询");
    let mut names = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        names.push(must_ok(row.get::<_, String>(0), "读取表名"));
    }
    if session_id.ends_with("@chatroom") {
        let direct = find_direct_msg_table(conn);
        if let Some(other) = names.into_iter().find(|n| n != &direct) {
            return other;
        }
    }
    find_direct_msg_table(conn)
}

fn reopen_source(orig: &ExportAccountSource) -> ExportAccountSource {
    let binding = orig.db.binding().clone();
    let db = must_ok(AccountDb::open(binding), "重新只读打开 AccountDb");
    let media_cache = must_ok(
        AccountMediaCache::open_existing(
            orig.media_cache
                .cache_dir()
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .unwrap_or_else(|| Path::new(".")),
            &orig.account_id,
        ),
        "重新绑定 MediaCache",
    );
    ExportAccountSource {
        account_id: orig.account_id.clone(),
        wxid: orig.wxid.clone(),
        display_name: orig.display_name.clone(),
        db,
        media_cache,
        source_account_dir: orig.source_account_dir.clone(),
        v2_key: orig.v2_key.clone(),
        emoticon_key: orig.emoticon_key.clone(),
        ffmpeg_path: orig.ffmpeg_path.clone(),
        workspace_db_dir: orig.workspace_db_dir.clone(),
    }
}

#[test]
fn sanitize_rich_message_strips_xml_and_aeskey_across_media_and_cards() {
    use chatfolio_core_db::{CardCategory, InfoCard, ParsedContent, RichMessageRecord};
    use chatfolio_core_export::sanitize_rich_message;

    let rich_video = RichMessageRecord {
        shard: "message_0.db::Msg_demo".to_owned(),
        raw_type: 43,
        full_local_type: 43,
        compress_flag: 0,
        was_zstd_compressed: false,
        record: MessageRecord {
            local_id: 901,
            server_id: 901,
            session_id: "wxid_synthetic_alice".to_owned(),
            sender_id: "wxid_synthetic_alice".to_owned(),
            sender_name: "Alice".to_owned(),
            is_self: false,
            timestamp: 1_764_317_111,
            kind: MessageKind::Video,
            text: "<msg><videomsg aeskey=\"SECRET_VIDEO_AESKEY\" /></msg>".to_owned(),
        },
        content: ParsedContent::Video {
            md5: None,
            length: Some(1234),
            play_length_sec: Some(5),
            thumb_length: None,
        },
    };
    let sanitized_video = sanitize_rich_message(rich_video, None, None);
    assert!(!sanitized_video.text.contains("SECRET_VIDEO_AESKEY"));
    assert!(!sanitized_video.text.contains("<msg"));

    let details = vec![("aeskey".to_owned(), "SECRET_CARD_KEY".to_owned())];
    let rich_card = RichMessageRecord {
        shard: "message_0.db::Msg_demo".to_owned(),
        raw_type: 49,
        full_local_type: 49,
        compress_flag: 0,
        was_zstd_compressed: false,
        record: MessageRecord {
            local_id: 902,
            server_id: 902,
            session_id: "wxid_synthetic_alice".to_owned(),
            sender_id: "wxid_synthetic_alice".to_owned(),
            sender_name: "Alice".to_owned(),
            is_self: false,
            timestamp: 1_764_317_112,
            kind: MessageKind::Link,
            text: "<msg><appmsg aeskey=\"SECRET_LINK_KEY\"></appmsg></msg>".to_owned(),
        },
        content: ParsedContent::Card(InfoCard {
            category: CardCategory::MiniProgram,
            title: "小程序".to_owned(),
            subtitle: Some("<msg>aeskey=LEAK</msg>".to_owned()),
            details,
        }),
    };
    let sanitized_card = sanitize_rich_message(rich_card, None, None);
    assert!(!sanitized_card.text.contains("SECRET_LINK_KEY"));
    assert!(!sanitized_card.text.contains("<msg"));
}

#[test]
fn invalid_avatar_bytes_skip_broken_png_and_emit_warning() {
    let tmp = must_ok(TempDir::new(), "创建临时目录");
    let synth = must_ok(generate_synthetic_account(tmp.path()), "生成合成账号");

    let head_conn = open_fast_test_db(
        &synth.decrypted_db_dir.join("head_image.db"),
        "打开头像库",
    );
    must_ok(
        head_conn.execute(
            "UPDATE head_image SET image_buffer = ?1 WHERE username = 'wxid_synthetic_alice'",
            [b"NOT_A_VALID_IMAGE_HEADER".as_slice()],
        ),
        "写入无效头像字节",
    );
    commit_fast_test_db(&head_conn);
    drop(head_conn);

    let db = must_ok(
        AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        ),
        "打开库",
    );
    let media_cache = must_ok(
        AccountMediaCache::open_existing(tmp.path().join("workspace"), &synth.account_id),
        "打开缓存",
    );
    let out_dir = tmp.path().join("json_avatar_check");
    let report = must_ok(
        export_accounts_json(
            &JsonExportRequest {
                accounts: vec![ExportAccountSource {
                    account_id: synth.account_id.clone(),
                    wxid: synth.wxid.clone(),
                    display_name: "我".to_owned(),
                    db,
                    media_cache,
                    source_account_dir: Some(synth.source_account_dir.clone()),
                    v2_key: None,
                    emoticon_key: None,
                    ffmpeg_path: None,
                    workspace_db_dir: synth.decrypted_db_dir.clone(),
                }],
                output_dir: out_dir,
                session_ids: Some(vec![synth.direct_session_id]),
                start_timestamp: None,
                end_timestamp: None,
                since_timestamp: None,
                cursor_path: None,
                cursor_out_path: None,
                media: MediaExportOptions {
                    include_avatars: true,
                    ..MediaExportOptions::none()
                },
            },
            None,
            None,
        ),
        "导出 JSON",
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("缺少合法图像魔数头")),
        "无效头像字节应发出警告并回退首字母: {:?}",
        report.warnings
    );
}

fn prepare_synthetic_video_source(base: &Path, mp4_len: usize) -> ExportAccountSource {
    let synth = must_ok(generate_synthetic_account(base), "生成合成账号");
    let video_dir = synth.source_account_dir.join("msg").join("video").join("2025-11");
    must_ok(fs::create_dir_all(&video_dir), "创建视频目录");
    let mut mp4_bytes = vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2'];
    mp4_bytes.resize(mp4_len, 0x55);
    must_ok(
        fs::write(video_dir.join(format!("{}.mp4", synth.missing_video_md5)), &mp4_bytes),
        "写入合成 MP4",
    );
    let db = must_ok(
        AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        ),
        "打开合成库",
    );
    let media_cache = must_ok(
        AccountMediaCache::open_existing(base.join("workspace"), &synth.account_id),
        "打开缓存",
    );
    ExportAccountSource {
        account_id: synth.account_id,
        wxid: synth.wxid,
        display_name: "测试我".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    }
}

#[test]
fn markdown_and_json_export_videos_files_dedup_and_budget_limits() {
    let tmp = must_ok(TempDir::new(), "创建 Markdown/JSON 视频与预算测试目录");
    let source = prepare_synthetic_video_source(&tmp.path().join("synth"), 80);

    let md_out = tmp.path().join("md_video_file");
    let md_report = must_ok(
        export_accounts_markdown(
            &MarkdownExportRequest {
                accounts: vec![source.clone()],
                output_dir: md_out.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions {
                    include_images: false,
                    include_avatars: false,
                    include_emojis: false,
                    include_voices: false,
                    include_videos: true,
                    include_files: true,
                    max_single_file_bytes: Some(128),
                    max_total_media_bytes: Some(100),
                },
            },
            None,
            None,
        ),
        "Markdown 视频附件导出",
    );
    assert_eq!(md_report.assets_written, 2);
    assert_eq!(md_report.asset_bytes, 100);

    let mut md_files = Vec::new();
    collect_files_with_ext(&md_out.join("accounts"), "md", &mut md_files);
    assert!(!md_files.is_empty(), "应生成 Markdown 会话文件");
    let combined_md: String = md_files
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined_md.contains("[视频](../../assets/"), "Markdown 应包含视频相对链接");
    assert!(combined_md.contains("离线附件：[report.pdf](../../assets/"), "Markdown 应包含附件相对链接");

    let json_report = must_ok(
        export_accounts_json(
            &JsonExportRequest {
                accounts: vec![source],
                output_dir: tmp.path().join("json_budget_cap"),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                since_timestamp: None,
                cursor_path: None,
                cursor_out_path: None,
                media: MediaExportOptions {
                    include_images: false,
                    include_avatars: false,
                    include_emojis: false,
                    include_voices: false,
                    include_videos: true,
                    include_files: true,
                    max_single_file_bytes: None,
                    max_total_media_bytes: Some(40),
                },
            },
            None,
            None,
        ),
        "JSON 总预算上限导出",
    );
    assert_eq!(json_report.assets_written, 1);
    assert!(
        json_report.warnings.iter().any(|w| w.contains("总媒体预算")),
        "总预算超限应写入警告: {:?}",
        json_report.warnings
    );
}
