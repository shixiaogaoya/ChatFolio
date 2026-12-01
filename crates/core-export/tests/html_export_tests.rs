//! `chatfolio-core-export` 离线分片 HTML 导出集成测试（零真实隐私数据、零 `.unwrap()` / `.expect()`）。

use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountBinding, AccountDb, AnnualReportQuery, MessageKind, MessageRecord,
    compute_annual_report,
};
use chatfolio_core_export::{
    AnnualReportHtmlRequest, ExportAccountSource, ExportCursor, ExportError, ExportFormat,
    ExportProgress, ExportSummary, HtmlExportRequest, HtmlThemeDefault, MediaExportOptions,
    export_accounts_html, export_annual_report_html, summarize_single_record,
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

fn collect_js_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_js_files_recursive(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("js") {
            out.push(path);
        }
    }
}

fn build_source_from_synthetic(
    base_dir: &Path,
    account_id_override: Option<&str>,
    wxid_override: Option<&str>,
) -> ExportAccountSource {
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
    ExportAccountSource {
        account_id,
        wxid,
        display_name: "我(合成账号)".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    }
}

fn inject_extra_media_fixtures(
    db_dir: &Path,
    source_account_dir: &Path,
    valid_v1_md5: &str,
    wxam_md5: &str,
    emoji_md5: &str,
) {
    let attach_dir = source_account_dir.join("msg").join("attach").join("2026-11");
    let jpeg = synthetic_jpeg_bytes(400);
    let v1_xor: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x5A).collect();
    must_ok(fs::write(attach_dir.join("v1_valid.dat"), v1_xor), "写入 V1 图片");

    let wxam_bytes = synthetic_wxam_bytes();
    must_ok(
        fs::write(attach_dir.join("wxam_orig.dat"), wxam_bytes),
        "写入 WxAM 原图",
    );
    let thumb_v1: Vec<u8> = synthetic_jpeg_bytes(200).iter().map(|&b| b ^ 0x33).collect();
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
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'v1_valid.dat', 400, NULL, 1)",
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
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'wxam_orig_t.dat', 200, NULL, 1)",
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

fn inject_extra_export_test_records(
    db_dir: &Path,
    source_account_dir: &Path,
    direct_session_id: &str,
) {
    let valid_v1_md5 = "44444444444444444444444444444444";
    let wxam_md5 = "55555555555555555555555555555555";
    let emoji_md5 = "66666666666666666666666666666666";

    inject_extra_media_fixtures(
        db_dir,
        source_account_dir,
        valid_v1_md5,
        wxam_md5,
        emoji_md5,
    );

    let msg_conn = open_fast_test_db(&db_dir.join("message_0.db"), "打开 message_0.db");
    let table_name = find_msg_table_for_direct(&msg_conn);

    let xss_payload = "防注入验证 </script><img onerror=alert(1)> <!-- comment --> \u{2028}行\u{2029}段";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (20, 700020, 1, 2, 1764403200, 0, ?1, NULL)"),
            [xss_payload],
        ),
        "插入 JSONP 逃逸测试文本",
    );

    let img_with_aes = format!(
        r#"<msg><img md5="{valid_v1_md5}" aeskey="TOP_SECRET_IMAGE_AES_KEY_123456" cdnthumbaeskey="THUMB_SECRET_999" length="400" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (21, 700021, 3, 2, 1764403210, 0, ?1, NULL)"),
            [img_with_aes.as_bytes()],
        ),
        "插入带 aeskey 的 V1 图片消息",
    );

    let wxam_img = format!(
        r#"<msg><img md5="{wxam_md5}" aeskey="WXAM_SECRET_KEY_ABC" length="64" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (22, 700022, 3, 1, 1764403220, 0, ?1, NULL)"),
            [wxam_img.as_bytes()],
        ),
        "插入无 ffmpeg 降级 WxAM 图片消息",
    );

    let quote_sensitive = r#"<msg><appmsg><type>57</type><title>回复你的图</title><refermsg><type>3</type><svrid>700021</svrid><displayname>Alice</displayname><content><msg><img aeskey="QUOTE_SECRET_AES_KEY_789" /></msg></content></refermsg></appmsg></msg>"#;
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

    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (25, 700025, 1, 2, 1764600000, 0, ?1, NULL)"),
            [format!("跨月消息 ({direct_session_id})")],
        ),
        "插入跨月消息",
    );
    commit_fast_test_db(&msg_conn);
}

fn find_msg_table_for_direct(conn: &Connection) -> String {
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

#[test]
fn html_export_covers_all_16_kinds_sanitizes_secrets_and_escapes_jsonp() {
    let tmp = must_ok(TempDir::new(), "创建临时目录");
    let base = tmp.path().join("acct_a");
    let synth = must_ok(generate_synthetic_account(&base), "生成合成账号");
    inject_extra_export_test_records(
        &synth.decrypted_db_dir,
        &synth.source_account_dir,
        &synth.direct_session_id,
    );

    let binding = AccountBinding {
        account_id: synth.account_id.clone(),
        wxid: synth.wxid.clone(),
        display_name: "合成测试号".to_owned(),
        source_account_dir: Some(synth.source_account_dir.clone()),
        decrypted_db_dir: synth.decrypted_db_dir.clone(),
    };
    let db = must_ok(AccountDb::open(binding), "打开 AccountDb");
    let media_cache = must_ok(
        AccountMediaCache::open_existing(base.join("workspace"), &synth.account_id),
        "打开只读 MediaCache",
    );

    let source = ExportAccountSource {
        account_id: synth.account_id.clone(),
        wxid: synth.wxid.clone(),
        display_name: "合成测试号".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir.clone()),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir.clone(),
    };

    let out_dir = tmp.path().join("html_out");
    let req = HtmlExportRequest {
        accounts: vec![source],
        output_dir: out_dir.clone(),
        session_ids: None,
        start_timestamp: None,
        end_timestamp: None,
        media: MediaExportOptions::all(),
        theme_default: HtmlThemeDefault::Dark,
    };

    let progress_calls = AtomicUsize::new(0);
    let report = must_ok(
        export_accounts_html(&req, None, Some(&|_: &ExportProgress| {
            progress_calls.fetch_add(1, Ordering::Relaxed);
        })),
        "执行 HTML 导出",
    );

    assert!(!report.cancelled);
    assert_eq!(report.account_count, 1);
    assert_eq!(report.session_count, 2);
    assert!(report.chunk_count >= 3, "应包含 2026-11、2026-12 与群聊分片");
    assert!(report.total_messages >= 20);
    assert!(report.decoded_media >= 3, "V1 图片 + 本地表情 + SILK 语音应解码成功");
    assert!(report.fallback_media >= 1, "无 ffmpeg 的 WxAM 应诚实降级缩略图");
    assert!(report.missing_media >= 1, "缺失原图/视频应诚实计入 missing_media");
    assert!(progress_calls.load(Ordering::Relaxed) >= 4);

    assert_exported_html_security_and_kinds(&out_dir, &report.index_html_path);
    assert!(!base.join("workspace").join("accounts").join(&synth.account_id).join("media-cache").exists());
}

fn assert_exported_html_security_and_kinds(out_dir: &Path, index_html_path: &Path) {
    let index_html = must_ok(fs::read_to_string(index_html_path), "读取 index.html");
    assert!(!index_html.contains("http://"));
    assert!(!index_html.contains("https://"));
    assert!(!index_html.contains("innerHTML"));
    assert!(!index_html.contains("outerHTML"));
    assert!(!index_html.contains("document.write"));
    assert!(index_html.contains("window.__CHATFOLIO_REGISTER_MANIFEST__"));
    assert!(index_html.contains("window.__CHATFOLIO_REGISTER_CHUNK__"));
    assert!(index_html.contains("data/manifest.js"));
    assert!(index_html.contains("audio"));

    let manifest_js = must_ok(
        fs::read_to_string(out_dir.join("data").join("manifest.js")),
        "读取 manifest.js",
    );
    assert!(manifest_js.starts_with("window.__CHATFOLIO_REGISTER_MANIFEST__("));
    assert!(manifest_js.contains("\"theme_default\":\"dark\""));

    let mut js_files = Vec::new();
    collect_js_files_recursive(&out_dir.join("data"), &mut js_files);
    assert!(js_files.len() >= 4);

    let mut combined_chunks = String::new();
    for path in &js_files {
        let content = must_ok(fs::read_to_string(path), "读取 JS 分片");
        assert!(!content.contains("TOP_SECRET_IMAGE_AES_KEY_123456"));
        assert!(!content.contains("THUMB_SECRET_999"));
        assert!(!content.contains("WXAM_SECRET_KEY_ABC"));
        assert!(!content.contains("QUOTE_SECRET_AES_KEY_789"));
        assert!(!content.contains("aeskey"));
        assert!(!content.contains('\u{2028}'));
        assert!(!content.contains('\u{2029}'));
        combined_chunks.push_str(&content);
    }

    assert!(combined_chunks.contains(r"<\/script><img onerror=alert(1)>"));
    assert!(combined_chunks.contains(r"<\!-- comment -->"));
    assert!(combined_chunks.contains(r"\u2028"));
    assert!(combined_chunks.contains(r"\u2029"));

    for kind_tag in [
        "\"type\":\"text\"",
        "\"type\":\"image\"",
        "\"type\":\"voice\"",
        "\"type\":\"video\"",
        "\"type\":\"file\"",
        "\"type\":\"link\"",
        "\"type\":\"quote\"",
        "\"type\":\"merged_forward\"",
        "\"type\":\"system\"",
        "\"type\":\"emoji\"",
        "\"type\":\"red_packet\"",
        "\"type\":\"transfer\"",
        "\"type\":\"call\"",
        "\"type\":\"location\"",
        "\"type\":\"mini_program\"",
        "\"type\":\"unknown\"",
    ] {
        assert!(
            combined_chunks.contains(kind_tag),
            "导出分片缺少消息类型 {kind_tag}"
        );
    }

    let assets_dir = out_dir.join("assets");
    let mut wav_count = 0_usize;
    for entry in must_ok(fs::read_dir(&assets_dir), "列举 assets 目录").flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("wav") {
            let bytes = must_ok(fs::read(&p), "读取导出 WAV");
            assert!(bytes.starts_with(b"RIFF"));
            assert_eq!(&bytes[8..12], b"WAVE");
            wav_count += 1;
        }
    }
    assert_eq!(wav_count, 1);
}

#[test]
fn export_deduplicates_assets_across_accounts_and_supports_text_only_mode() {
    let tmp = must_ok(TempDir::new(), "创建双账号临时目录");
    let acct_a = build_source_from_synthetic(
        &tmp.path().join("a"),
        Some("wxid_synthetic_multi_a"),
        Some("wxid_synthetic_self"),
    );
    let acct_b = build_source_from_synthetic(
        &tmp.path().join("b"),
        Some("wxid_synthetic_multi_b"),
        Some("wxid_synthetic_self"),
    );

    // 两个账号的 head_image.db 写入完全相同字节的合成 PNG 头像，验证跨账号 SHA-256 去重
    let out_full = tmp.path().join("out_full");
    let report_full = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![acct_a.clone(), acct_b.clone()],
                output_dir: out_full.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::all(),
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        ),
        "双账号导出",
    );
    assert_eq!(report_full.account_count, 2);
    assert_eq!(report_full.assets_written, 1, "跨账号相同头像字节应只写入 1 份");
    assert!(report_full.assets_deduplicated >= 3);

    // 纯文本轻量模式：不写入任何资产文件
    let out_none = tmp.path().join("out_none");
    let report_none = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![acct_a, acct_b],
                output_dir: out_none.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::none(),
                theme_default: HtmlThemeDefault::Light,
            },
            None,
            None,
        ),
        "纯文本导出",
    );
    assert_eq!(report_none.assets_written, 0);
    assert_eq!(report_none.assets_deduplicated, 0);
    assert_eq!(report_none.decoded_media, 0);
    assert_eq!(report_none.fallback_media, 0);
    assert_eq!(report_none.missing_media, 0);
    assert!(!out_none.join("assets").exists());
}

#[test]
fn filters_sessions_and_timestamps_and_supports_cooperative_cancel() {
    let tmp = must_ok(TempDir::new(), "创建筛选测试目录");
    let base = tmp.path().join("src");
    let synth = must_ok(generate_synthetic_account(&base), "生成合成账号");
    let source = build_source_from_synthetic(&tmp.path().join("src2"), None, None);
    let synth2_direct = "wxid_synthetic_alice".to_owned();

    // 1. 仅导出单聊 + 时间区间 [1764316800, 1764316900]（应精确命中共 3 条：local_id 1, 2, 3）
    let out_filtered = tmp.path().join("out_filtered");
    let filtered_report = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source.clone()],
                output_dir: out_filtered.clone(),
                session_ids: Some(vec![synth2_direct]),
                start_timestamp: Some(1_764_316_800),
                end_timestamp: Some(1_764_316_900),
                media: MediaExportOptions::none(),
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        ),
        "筛选导出",
    );
    assert_eq!(filtered_report.session_count, 1);
    assert_eq!(filtered_report.total_messages, 3);
    assert_eq!(filtered_report.chunk_count, 1);

    // 2. 协作式取消：在第 1 条分片写完前/后触发取消，不生成 manifest.js 且返回 cancelled = true
    let out_cancel = tmp.path().join("out_cancel");
    let cancel = AtomicBool::new(false);
    let cancel_report = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source],
                output_dir: out_cancel.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::none(),
                theme_default: HtmlThemeDefault::System,
            },
            Some(&cancel),
            Some(&|p: &ExportProgress| {
                if p.phase == "exporting_messages" {
                    cancel.store(true, Ordering::Relaxed);
                }
            }),
        ),
        "协作式取消测试",
    );
    assert!(cancel_report.cancelled);
    assert!(!out_cancel.join("data").join("manifest.js").exists());
    drop(synth);
}

#[test]
fn rejects_overlapping_source_or_workspace_db_output_directories() {
    let tmp = must_ok(TempDir::new(), "创建路径重叠测试目录");
    let source = build_source_from_synthetic(&tmp.path().join("repo"), None, None);
    let src_dir = source
        .source_account_dir
        .clone()
        .unwrap_or_else(|| tmp.path().to_path_buf());
    let xwechat_parent = src_dir
        .parent()
        .map_or_else(|| tmp.path().to_path_buf(), Path::to_path_buf);

    let bad_outputs = [
        src_dir.clone(),
        src_dir.join("export_inside"),
        xwechat_parent,
        source.workspace_db_dir.clone(),
        source.workspace_db_dir.join("nested_out"),
        source
            .workspace_db_dir
            .parent()
            .map_or_else(|| tmp.path().to_path_buf(), Path::to_path_buf),
    ];

    for bad_out in bad_outputs {
        let err = export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source.clone()],
                output_dir: bad_out.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::none(),
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        );
        assert!(
            matches!(err, Err(ExportError::PathOverlap { .. })),
            "重叠路径 {} 必须被拒绝",
            bad_out.display()
        );
    }

    // 独立兄弟目录允许写入
    let safe_dir = tmp.path().join("safe_exports");
    assert!(validate_export_output_dir(&safe_dir, &[src_dir, source.workspace_db_dir]).is_ok());
}

#[test]
fn preserves_existing_public_export_contracts() {
    let cursor = ExportCursor {
        session_id: "wxid_synthetic_alice".to_owned(),
        since_timestamp: Some(100),
        next_since: Some(200),
    };
    assert_eq!(cursor.next_since, Some(200));

    let msg = MessageRecord {
        local_id: 10,
        server_id: 20,
        session_id: "wxid_synthetic_alice".to_owned(),
        sender_id: "wxid_synthetic_alice".to_owned(),
        sender_name: "Alice".to_owned(),
        is_self: false,
        timestamp: 200,
        kind: MessageKind::Image,
        text: String::new(),
    };
    let outcome = DecodeOutcome::Decoded {
        kind: chatfolio_core_media::MediaKind::LegacyXorImage,
        output_path: "a.jpg".to_owned(),
    };
    let summary: ExportSummary = summarize_single_record(ExportFormat::Html, &msg, Some(&outcome));
    assert_eq!(summary.format, ExportFormat::Html);
    assert_eq!(summary.exported_messages, 1);
    assert_eq!(summary.decoded_media, 1);
    assert_eq!(summary.fallback_media, 0);
}

fn prepare_synthetic_video_source(base: &Path, mp4_len: usize) -> ExportAccountSource {
    let synth = must_ok(generate_synthetic_account(base), "生成合成账号");
    let video_dir = synth.source_account_dir.join("msg").join("video").join("2025-11");
    must_ok(fs::create_dir_all(&video_dir), "创建合成视频目录");
    let mut mp4_bytes = vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2'];
    mp4_bytes.resize(mp4_len, 0x41);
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
        "打开媒体缓存",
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

fn synthetic_gif_bytes() -> Vec<u8> {
    vec![
        b'G', b'I', b'F', b'8', b'9', b'a', 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0xFF, 0xFF, 0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
    ]
}

fn inject_html_enhance_fixtures(
    decrypted_db_dir: &Path,
    source_account_dir: &Path,
    missing_video_md5: &str,
) {
    let video_dir = source_account_dir.join("msg").join("video").join("2025-11");
    must_ok(fs::create_dir_all(&video_dir), "创建合成视频目录");
    let mut mp4_bytes = vec![
        0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2',
    ];
    mp4_bytes.resize(128, 0x41);
    must_ok(
        fs::write(video_dir.join(format!("{missing_video_md5}.mp4")), &mp4_bytes),
        "写入合成 MP4",
    );
    must_ok(
        fs::write(
            video_dir.join(format!("{missing_video_md5}_t.jpg")),
            synthetic_jpeg_bytes(160),
        ),
        "写入合成视频缩略图封面",
    );

    let gif_emoji_md5 = "77777777777777777777777777777777";
    let emoji_dir = source_account_dir
        .join("business")
        .join("emoticon")
        .join("Persist")
        .join(&gif_emoji_md5[..2]);
    must_ok(fs::create_dir_all(&emoji_dir), "创建 GIF 表情目录");
    must_ok(
        fs::write(emoji_dir.join(gif_emoji_md5), synthetic_gif_bytes()),
        "写入合成动图 GIF 表情",
    );

    let attach_dir = source_account_dir.join("msg").join("attach").join("2026-11");
    must_ok(fs::create_dir_all(&attach_dir), "创建合并转发图片附件目录");
    let fwd_img_md5 = "88888888888888888888888888888888";
    must_ok(
        fs::write(attach_dir.join("fwd_photo.jpg"), synthetic_jpeg_bytes(220)),
        "写入合并转发子图片",
    );
    let hl_conn = open_fast_test_db(&decrypted_db_dir.join("hardlink.db"), "打开 hardlink.db");
    must_ok(
        hl_conn.execute(
            "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'fwd_photo.jpg', 220, NULL, 1)",
            [fwd_img_md5],
        ),
        "插入合并转发子图片 hardlink",
    );
    commit_fast_test_db(&hl_conn);

    let msg_conn = open_fast_test_db(&decrypted_db_dir.join("message_0.db"), "打开 message_0.db");
    let table_name = find_msg_table_for_direct(&msg_conn);
    // 2026-12 月消息引用 2026-11 月的 700001
    let cross_quote = r"<msg><appmsg><type>57</type><title>回复11月原话 [微笑] [Doge]</title><refermsg><type>1</type><svrid>700001</svrid><displayname>Alice</displayname><content>早安 [捂脸]</content></refermsg></appmsg></msg>";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (30, 700030, 49, 1, 1764601000, 0, ?1, NULL)"),
            [cross_quote.as_bytes()],
        ),
        "插入跨月引用消息",
    );
    // 缺失引用目标测试
    let missing_quote = r"<msg><appmsg><type>57</type><title>引用不存在消息</title><refermsg><type>1</type><svrid>999999</svrid><displayname>Alice</displayname><content>已删原文</content></refermsg></appmsg></msg>";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (31, 700031, 49, 2, 1764602000, 0, ?1, NULL)"),
            [missing_quote.as_bytes()],
        ),
        "插入缺失原文引用消息",
    );
    // 动图表情
    let gif_xml = format!(
        r#"<msg><emoji md5="{gif_emoji_md5}" productid="com.synthetic.gif" width="128" height="128" /></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (32, 700032, 47, 1, 1764603000, 0, ?1, NULL)"),
            [gif_xml.as_bytes()],
        ),
        "插入动图 GIF 表情消息",
    );
    // 含图片子项的合并转发
    let fwd_xml = format!(
        r#"<msg><appmsg><type>19</type><title>带图合并转发</title><recorditem><recordinfo><datalist><dataitem datatype="2"><sourcename>Alice</sourcename><sourcetime>2026-12-01 12:00</sourcetime><datadesc>[图片]</datadesc><fullmd5>{fwd_img_md5}</fullmd5></dataitem></datalist></recordinfo></recorditem></appmsg></msg>"#
    );
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (33, 700033, 49, 2, 1764604000, 0, ?1, NULL)"),
            [fwd_xml.as_bytes()],
        ),
        "插入带子图片合并转发",
    );
    // 64 位超 2^53 server_id 原文与跨月引用，验证前端按字符串精确匹配
    must_ok(
        msg_conn.execute(
            &format!(
                "INSERT INTO \"{table_name}\" VALUES (34, 7890123456789012345, 1, 2, 1764316850, 0, '64位高精度ID原文', NULL)"
            ),
            [],
        ),
        "插入超 2^53 server_id 消息",
    );
    let big_quote = r"<msg><appmsg><type>57</type><title>引用64位大ID</title><refermsg><type>1</type><svrid>7890123456789012345</svrid><displayname>Alice</displayname><content>64位高精度ID原文</content></refermsg></appmsg></msg>";
    must_ok(
        msg_conn.execute(
            &format!("INSERT INTO \"{table_name}\" VALUES (35, 7890123456789012346, 49, 1, 1764604100, 0, ?1, NULL)"),
            [big_quote.as_bytes()],
        ),
        "插入引用 64 位大 ID 消息",
    );
    commit_fast_test_db(&msg_conn);
}

#[test]
fn html_export_enhancements_cover_timeline_quote_index_emoticons_and_forward_media() {
    let tmp = must_ok(TempDir::new(), "创建 HTML 增强特性测试目录");
    let base = tmp.path().join("synth");
    let synth = must_ok(generate_synthetic_account(&base), "生成合成账号");
    inject_html_enhance_fixtures(
        &synth.decrypted_db_dir,
        &synth.source_account_dir,
        &synth.missing_video_md5,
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
        "打开媒体缓存",
    );
    let source = ExportAccountSource {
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
    };

    let out_dir = tmp.path().join("html_enhanced_out");
    let report = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source],
                output_dir: out_dir.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::all_with_attachments(),
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        ),
        "执行 HTML 增强导出",
    );
    assert!(!report.cancelled);
    assert!(report.chunk_count >= 2, "应导出 2026-11 与 2026-12 分片");
    assert_enhanced_html_outputs(&out_dir);
}

fn assert_enhanced_html_outputs(out_dir: &Path) {
    let index_html = must_ok(
        fs::read_to_string(out_dir.join("index.html")),
        "读取 index.html",
    );
    assert!(!index_html.contains("http://"));
    assert!(!index_html.contains("https://"));
    assert!(!index_html.contains("innerHTML"));
    assert!(!index_html.contains("outerHTML"));
    assert!(!index_html.contains("document.write"));
    for marker in [
        "searchScopeSelect",
        "calendarPanel",
        "quote_target_months",
        "jumpBackBar",
        "WECHAT_EMOTICON_MAP",
        "[微笑]",
        "[捂脸]",
        "[Doge]",
        "wx-emoji",
        "lightboxVideo",
        "动图",
    ] {
        assert!(index_html.contains(marker), "index.html 缺少增强标识 {marker}");
    }

    let manifest_js = must_ok(
        fs::read_to_string(out_dir.join("data").join("manifest.js")),
        "读取 manifest.js",
    );
    assert!(manifest_js.contains("\"days\":[{\"date\":\"2025-11-"));
    assert!(manifest_js.contains("\"days\":[{\"date\":\"2025-12-"));
    assert!(
        manifest_js.contains("\"quote_target_months\":{\"700001\":\"2025-11\",\"7890123456789012345\":\"2025-11\"}"),
        "跨月引用与 64 位大 ID 应精确索引到 2025-11：{manifest_js}"
    );
    assert!(!manifest_js.contains("\"999999\""));

    let mut js_chunks = Vec::new();
    collect_js_files_recursive(&out_dir.join("data"), &mut js_chunks);
    let combined: String = js_chunks
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("\"server_id_str\":\"7890123456789012345\""));
    assert!(combined.contains("\"quoted_server_id_str\":\"7890123456789012345\""));
    assert!(combined.contains("\"poster_path\":\"assets/"), "视频应附带封面 poster_path");
    assert!(combined.contains("\"image/gif\""), "GIF 动图应标注 image/gif");
    assert!(combined.contains("\"带图合并转发\""));
    assert!(
        combined.contains("\"data_type\":2") && combined.contains("\"media\":{\"status\":\"decoded\""),
        "合并转发图片子项应完成离线解码"
    );
}

#[test]
fn html_export_with_videos_files_and_budget_skips_oversized_assets() {
    let tmp = must_ok(TempDir::new(), "创建视频与附件导出测试目录");
    let source = prepare_synthetic_video_source(&tmp.path().join("synth"), 96);

    let out_full = tmp.path().join("out_video_file_full");
    let report_full = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source.clone()],
                output_dir: out_full.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                media: MediaExportOptions::all_with_attachments(),
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        ),
        "全媒体导出",
    );
    assert!(report_full.assets_written >= 2);
    let index_html = must_ok(
        fs::read_to_string(out_full.join("index.html")),
        "读取 index.html",
    );
    assert!(index_html.contains(".media-video"));

    let mut js_chunks = Vec::new();
    collect_js_files_recursive(&out_full.join("data"), &mut js_chunks);
    let all_chunks_body: String = js_chunks
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all_chunks_body.contains("\"video/mp4\""), "应包含视频 MIME");
    assert!(all_chunks_body.contains("\"application/pdf\""), "应包含 PDF 附件 MIME");

    let report_limited = must_ok(
        export_accounts_html(
            &HtmlExportRequest {
                accounts: vec![source],
                output_dir: tmp.path().join("out_video_file_limited"),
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
                    max_single_file_bytes: Some(32),
                    max_total_media_bytes: Some(1024),
                },
                theme_default: HtmlThemeDefault::System,
            },
            None,
            None,
        ),
        "限流预算导出",
    );
    assert_eq!(report_limited.assets_written, 1, "仅 20B report.pdf 应被写出");
    assert!(
        report_limited
            .warnings
            .iter()
            .any(|w| w.contains("超过上限") && w.contains("跳过")),
        "超限视频应产生明确预算警告: {:?}",
        report_limited.warnings
    );
}

#[test]
fn annual_report_html_export_is_offline_safe_escaped_and_blocks_overlap() {
    let tmp = must_ok(TempDir::new(), "创建年度报告 HTML 导出测试目录");
    let synth_root = tmp.path().join("synth");
    let synth = must_ok(generate_synthetic_account(&synth_root), "生成合成账号");
    let db = must_ok(
        AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        ),
        "打开合成库",
    );

    let mut report = must_ok(
        compute_annual_report(
            &db,
            &AnnualReportQuery {
                year: Some(2025),
                peer_session_id: Some(synth.direct_session_id),
                include_folded_groups: false,
            },
            None,
        ),
        "计算双人年度报告",
    );
    report.persona.summary.push_str("</script><img onerror=alert(1)>");

    let protected = vec![synth.decrypted_db_dir.clone(), synth.source_account_dir];
    let out_dir = tmp.path().join("annual_out");
    let exported = must_ok(
        export_annual_report_html(&AnnualReportHtmlRequest {
            report,
            output_dir: out_dir,
            protected_dirs: protected.clone(),
            theme_default: HtmlThemeDefault::Light,
        }),
        "导出年度报告静态 HTML",
    );

    assert!(exported.html_path.is_file());
    assert!(exported.html_path.to_string_lossy().contains("annual-report-2025-duo.html"));
    let html = must_ok(fs::read_to_string(&exported.html_path), "读取年度报告 HTML");
    assert!(!html.contains("http://"));
    assert!(!html.contains("https://"));
    assert!(!html.contains("innerHTML"));
    assert!(!html.contains("outerHTML"));
    assert!(!html.contains("document.write"));
    assert!(html.contains(r"<\/script><img onerror=alert(1)>"));
    assert!(html.contains("window.__CHATFOLIO_ANNUAL_REPORT__"));

    let overlap = export_annual_report_html(&AnnualReportHtmlRequest {
        report: must_ok(
            compute_annual_report(&db, &AnnualReportQuery::default(), None),
            "重新生成个人报告",
        ),
        output_dir: synth.decrypted_db_dir,
        protected_dirs: protected,
        theme_default: HtmlThemeDefault::System,
    });
    assert!(matches!(overlap, Err(ExportError::PathOverlap { .. })));
}
