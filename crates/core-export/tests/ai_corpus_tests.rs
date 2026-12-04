//! `chatfolio-core-export` 纯离线 AI 语料切窗、连发合并、脱敏管道与三格式导出集成测试。

use std::fmt::Display;
use std::fs;
use std::sync::atomic::AtomicBool;

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{AccountDb, AccountBinding};
use chatfolio_core_export::{
    AiCorpusExportRequest, AiCorpusFormat, AiCorpusOptions, ExportAccountSource, ExportError,
    PrivacyRedactionConfig, PrivacyRedactionStats, build_ai_corpus_preview, estimate_token_count,
    export_accounts_ai_corpus, redact_text_with_config,
};
use chatfolio_core_media::AccountMediaCache;
use rusqlite::Connection;
use tempfile::TempDir;

fn must_ok<T, E: Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(err) => panic!("{ctx}: {err}"),
    }
}

fn clear_shard_tables(db_path: &std::path::Path) -> Vec<String> {
    let conn = must_ok(Connection::open(db_path), "打开合成数据库分片");
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'"),
        "查 Msg 表",
    );
    let tables: Vec<String> = must_ok(
        stmt.query_map([], |r| r.get::<_, String>(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()),
        "读取表名",
    );
    for t in &tables {
        must_ok(conn.execute(&format!("DELETE FROM \"{t}\""), []), "清空合成消息");
    }
    tables
}

fn setup_corpus_source(tmp: &TempDir) -> (ExportAccountSource, String, String, String, String, String) {
    let base = tmp.path().join("seed");
    let synth = must_ok(generate_synthetic_account(&base), "生成合成账号");
    let tables = clear_shard_tables(&synth.decrypted_db_dir.join("message_0.db"));
    let _ = clear_shard_tables(&synth.decrypted_db_dir.join("message_1.db"));

    let conn = must_ok(
        Connection::open(synth.decrypted_db_dir.join("message_0.db")),
        "重新打开 message_0.db",
    );
    let test_db = must_ok(
        AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        ),
        "只读测试探测表",
    );
    let mut direct_tbl = String::new();
    for cand in &tables {
        must_ok(
            conn.execute(
                &format!("INSERT INTO \"{cand}\" VALUES (9999, 9999, 1, 1, 1764316000, 0, 'probe', NULL)"),
                [],
            ),
            "探测表写入",
        );
        let read_res = must_ok(
            test_db.read_session_messages(&synth.direct_session_id, None, 10),
            "探测直连表",
        );
        must_ok(conn.execute(&format!("DELETE FROM \"{cand}\""), []), "还原探测行");
        if !read_res.messages.is_empty() {
            direct_tbl.clone_from(cand);
            break;
        }
    }
    assert!(!direct_tbl.is_empty(), "应定位单聊消息表");

    // 运行期动态拼装合成敏感样例，不以连续隐私形式写死在仓库里
    let sample_phone = format!("138{:08}", 12345);
    let sample_email = ["demo", "example.invalid"].join("@");
    let sample_id = ["110101", "19900101", "123X"].concat();
    let sample_card = ["6222", "0200", "0000", "9876"].concat();
    let sample_custom = "机密项目代号Zero";

    let t0 = 1_764_316_800_i64;
    let rows: Vec<(i64, i64, i64, i64, String)> = vec![
        // 窗口 1：对方 40 秒内连发 3 句（合并为 1 轮），中间夹系统通知和纯图片，我方回复
        (1, 2, 1, t0, "你好呀，周末有空吗".to_owned()),
        (2, 2, 1, t0 + 15, format!("这是我的电话 {sample_phone} 和邮箱 {sample_email}")),
        (3, 2, 1, t0 + 35, format!("顺便发你 {sample_wxid_text} 和 {sample_id}", sample_wxid_text = "wxid_synthetic_secret99")),
        (4, 1, 10000, t0 + 40, "以上是系统提示消息".to_owned()),
        (5, 2, 3, t0 + 45, r#"<msg><img md5="11111111111111111111111111111111" aeskey="SECRET_IMG_KEY" /></msg>"#.to_owned()),
        (6, 1, 1, t0 + 180, format!("收到了，这是 {sample_card} 与 {sample_custom} 链接 https://example.invalid/doc")),
        // 窗口 2：45 分钟后新对话（触发 >1800s 切窗）
        (7, 2, 1, t0 + 2700, "隔了45分钟再确认一下明天的会议".to_owned()),
        (8, 1, 1, t0 + 2760, "没问题，上午十点准时开始".to_owned()),
    ];

    for (lid, sender, ltype, ts, txt) in rows {
        must_ok(
            conn.execute(
                &format!("INSERT INTO \"{direct_tbl}\" VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, NULL)"),
                rusqlite::params![lid, 800_000 + lid, ltype, sender, ts, txt],
            ),
            "插入语料样本",
        );
    }

    let db = must_ok(
        AccountDb::open(AccountBinding {
            account_id: synth.account_id.clone(),
            wxid: synth.wxid.clone(),
            display_name: "我".to_owned(),
            source_account_dir: Some(synth.source_account_dir.clone()),
            decrypted_db_dir: synth.decrypted_db_dir.clone(),
        }),
        "打开 AccountDb",
    );
    let media_cache = must_ok(
        AccountMediaCache::open_existing(base.join("workspace"), &synth.account_id),
        "打开 MediaCache",
    );

    let source = ExportAccountSource {
        account_id: synth.account_id,
        wxid: synth.wxid,
        display_name: "我".to_owned(),
        db,
        media_cache,
        source_account_dir: Some(synth.source_account_dir),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    };

    (
        source,
        sample_phone,
        sample_email,
        sample_id,
        sample_card,
        sample_custom.to_owned(),
    )
}

fn collect_md_recursive(dir: &std::path::Path, out: &mut String) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_md_recursive(&p, out);
        } else if p.is_file() {
            out.push('\n');
            out.push_str(&must_ok(fs::read_to_string(&p), "读取 prompt part"));
        }
    }
}

fn verify_exported_corpus_body(
    fmt: AiCorpusFormat,
    out_dir: &std::path::Path,
    check_file: &str,
    secrets: &[&str],
) {
    let body = if fmt == AiCorpusFormat::PromptBundle {
        let mut acc_md = must_ok(fs::read_to_string(out_dir.join(check_file)), "读取 README.md");
        collect_md_recursive(&out_dir.join("prompts"), &mut acc_md);
        acc_md
    } else {
        must_ok(fs::read_to_string(out_dir.join(check_file)), "读取导出主文件")
    };
    for secret in secrets {
        assert!(!body.contains(secret), "{check_file} 不得泄露敏感原文 {secret}");
    }
    for marker in ["[手机号]", "[邮箱]", "[身份证号]", "[银行卡/账号]", "[微信号]", "[已脱敏]"] {
        assert!(body.contains(marker), "{check_file} 应包含脱敏占位符 {marker}");
    }
}

#[test]
fn ai_corpus_windows_burst_merge_redaction_and_all_three_formats() {
    let tmp = must_ok(TempDir::new(), "创建 AI 语料测试目录");
    let (source, phone, email, id_card, card, custom_kw) = setup_corpus_source(&tmp);

    let mut options = AiCorpusOptions::default();
    options.redaction.redact_urls = true;
    options.redaction.custom_keywords = vec![custom_kw.clone()];

    // 1. 先检查只读脱敏预览
    let preview = must_ok(
        build_ai_corpus_preview(std::slice::from_ref(&source), None, None, None, &options, 5, None),
        "生成脱敏预览",
    );
    assert_eq!(preview.total_windows, 2, "45 分钟间隔应切出 2 个窗口");
    assert_eq!(preview.total_turns, 4, "窗口1含2轮(合并3条连发+1回复)，窗口2含2轮");
    assert_eq!(preview.merged_burst_count, 2, "3 条连发应触发 2 次合并");
    assert_eq!(preview.filtered_noise_count, 2, "1 条系统消息 + 1 条纯图片被过滤");
    assert!(preview.estimated_tokens > 0);
    assert_eq!(preview.windows_preview[0].turns[0].merged_count, 3);
    assert!(preview.redaction_stats.total_redactions() >= 7);

    // 2. 导出三种格式并核验敏感信息彻底消失
    let secrets = [
        phone.as_str(),
        email.as_str(),
        id_card.as_str(),
        card.as_str(),
        custom_kw.as_str(),
        "wxid_synthetic_secret99",
        "SECRET_IMG_KEY",
        "https://example.invalid",
    ];
    for (fmt, check_file) in [
        (AiCorpusFormat::ChatMlJsonl, "chatml.jsonl"),
        (AiCorpusFormat::ShareGptJsonl, "sharegpt.jsonl"),
        (AiCorpusFormat::PromptBundle, "README.md"),
    ] {
        options.format = fmt;
        let out_dir = tmp.path().join(format!("out_{}", fmt.as_str()));
        let report = must_ok(
            export_accounts_ai_corpus(
                &AiCorpusExportRequest {
                    accounts: vec![source.clone()],
                    output_dir: out_dir.clone(),
                    session_ids: None,
                    start_timestamp: None,
                    end_timestamp: None,
                    options: options.clone(),
                },
                None,
                None,
            ),
            "执行 AI 语料导出",
        );
        assert!(!report.cancelled);
        assert_eq!(report.window_count, 2);
        assert!(report.manifest_path.is_file());
        verify_exported_corpus_body(fmt, &out_dir, check_file, &secrets);
    }

    // 3. 拦截受保护路径与取消测试
    let overlap = export_accounts_ai_corpus(
        &AiCorpusExportRequest {
            accounts: vec![source.clone()],
            output_dir: source.workspace_db_dir.clone(),
            session_ids: None,
            start_timestamp: None,
            end_timestamp: None,
            options: options.clone(),
        },
        None,
        None,
    );
    assert!(matches!(overlap, Err(ExportError::PathOverlap { .. })));

    let cancel = AtomicBool::new(true);
    let cancelled = must_ok(
        export_accounts_ai_corpus(
            &AiCorpusExportRequest {
                accounts: vec![source],
                output_dir: tmp.path().join("out_cancelled"),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                options,
            },
            Some(&cancel),
            None,
        ),
        "取消 AI 语料导出",
    );
    assert!(cancelled.cancelled);
}

#[test]
fn standalone_redaction_and_token_estimation_cover_edge_cases() {
    let mut stats = PrivacyRedactionStats::default();
    let cfg = PrivacyRedactionConfig {
        redact_urls: true,
        custom_keywords: vec!["绝密代号".to_owned()],
        ..PrivacyRedactionConfig::default()
    };

    let out = redact_text_with_config(
        "联系人Alice在https://example.invalid留下绝密代号",
        &cfg,
        &[("Alice".to_owned(), "[参与者A]".to_owned())],
        &mut stats,
    );
    assert!(out.contains("[参与者A]"));
    assert!(out.contains("[链接]"));
    assert!(out.contains("[已脱敏]"));
    assert_eq!(stats.total_redactions(), 3);
    assert!(estimate_token_count("这是一段测试文本 Hello World") > 0);
}

#[test]
fn ai_corpus_format_serde_and_redaction_edge_cases() {
    // 1. AiCorpusFormat JSON 往返与兼容别名
    assert_eq!(
        must_ok(serde_json::to_string(&AiCorpusFormat::ChatMlJsonl), "serialize chatml"),
        "\"chatml_jsonl\""
    );
    assert_eq!(
        must_ok(serde_json::to_string(&AiCorpusFormat::ShareGptJsonl), "serialize sharegpt"),
        "\"sharegpt_jsonl\""
    );
    assert_eq!(
        must_ok(serde_json::from_str::<AiCorpusFormat>("\"chatml_jsonl\""), "parse chatml"),
        AiCorpusFormat::ChatMlJsonl
    );
    assert_eq!(
        must_ok(serde_json::from_str::<AiCorpusFormat>("\"chat_ml_jsonl\""), "parse legacy chat_ml"),
        AiCorpusFormat::ChatMlJsonl
    );
    assert_eq!(
        must_ok(serde_json::from_str::<AiCorpusFormat>("\"sharegpt_jsonl\""), "parse sharegpt"),
        AiCorpusFormat::ShareGptJsonl
    );
    assert_eq!(
        must_ok(serde_json::from_str::<AiCorpusFormat>("\"share_gpt_jsonl\""), "parse legacy share_gpt"),
        AiCorpusFormat::ShareGptJsonl
    );

    // 2. 大小写无关 WXID_、HTTPS://、残留 XML/aeskey 剥离，以及长名优先
    let mut stats = PrivacyRedactionStats::default();
    let cfg = PrivacyRedactionConfig {
        redact_urls: true,
        redact_wxids: true,
        anonymize_names: true,
        ..PrivacyRedactionConfig::default()
    };
    let out = redact_text_with_config(
        "联系张伟明(WXID_AbCd1234)和张伟 HTTPS://EXAMPLE.INVALID/path <msg><img aeskey=\"SECRET_KEY_ABC\" /></msg>",
        &cfg,
        &[
            ("张伟".to_owned(), "[参与者A]".to_owned()),
            ("张伟明".to_owned(), "[参与者B]".to_owned()),
        ],
        &mut stats,
    );
    assert!(!out.contains("WXID_AbCd1234"));
    assert!(!out.contains("HTTPS://EXAMPLE.INVALID"));
    assert!(!out.contains("SECRET_KEY_ABC"));
    assert!(!out.contains("<msg"));
    assert!(out.contains("[参与者B](([微信号]))") || out.contains("[参与者B]([微信号])"));
    assert!(out.contains("[参与者A]"));
    assert!(!out.contains("[参与者A]明"));
}

#[test]
fn ai_corpus_huge_first_window_and_redacted_account_jsonl() {
    // 超大首窗口 PromptBundle 不写空 part01.md，且 account_id 在 redact_wxids 时脱敏
    let tmp = must_ok(TempDir::new(), "创建超大窗口与账号目录复用测试");
    let (mut source, _, _, _, _, _) = setup_corpus_source(&tmp);
    source.account_id = "wxid_real_account_secret".to_owned();
    let conn = must_ok(
        Connection::open(source.workspace_db_dir.join("message_0.db")),
        "打开 message_0.db 写入大文本",
    );
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'"),
        "查 Msg 表",
    );
    let tables: Vec<String> = must_ok(
        stmt.query_map([], |r| r.get::<_, String>(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()),
        "读取表名",
    );
    let huge_text = "超长对话背景描述".repeat(1500);
    for t in &tables {
        let _ = conn.execute(
            &format!("INSERT OR IGNORE INTO \"{t}\" VALUES (200, 900200, 1, 2, 1764326000, 0, ?1, NULL)"),
            [huge_text.as_str()],
        );
        let _ = conn.execute(
            &format!("INSERT OR IGNORE INTO \"{t}\" VALUES (201, 900201, 1, 1, 1764326030, 0, '收到，已了解', NULL)"),
            [],
        );
    }

    let jsonl_opts = AiCorpusOptions {
        format: AiCorpusFormat::ChatMlJsonl,
        ..AiCorpusOptions::default()
    };
    let jsonl_dir = tmp.path().join("out_jsonl_redacted_acc");
    must_ok(
        export_accounts_ai_corpus(
            &AiCorpusExportRequest {
                accounts: vec![source.clone()],
                output_dir: jsonl_dir.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                options: jsonl_opts,
            },
            None,
            None,
        ),
        "导出 JSONL",
    );
    let jsonl_body = must_ok(fs::read_to_string(jsonl_dir.join("chatml.jsonl")), "读 chatml.jsonl");
    assert!(!jsonl_body.contains("wxid_real_account_secret"));

    let prompt_opts = AiCorpusOptions {
        format: AiCorpusFormat::PromptBundle,
        ..AiCorpusOptions::default()
    };
    let prompt_dir = tmp.path().join("out_prompt_huge");
    must_ok(
        export_accounts_ai_corpus(
            &AiCorpusExportRequest {
                accounts: vec![source],
                output_dir: prompt_dir.clone(),
                session_ids: None,
                start_timestamp: None,
                end_timestamp: None,
                options: prompt_opts,
            },
            None,
            None,
        ),
        "导出超大首窗口 PromptBundle",
    );
    let mut part_files = Vec::new();
    let mut stack = vec![prompt_dir.join("prompts")];
    while let Some(dir) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    part_files.push(p);
                }
            }
        }
    }
    assert_ne!(part_files.len(), 0);
    for pf in part_files {
        let content = must_ok(fs::read_to_string(&pf), "读 Prompt 分片");
        assert!(content.contains("## 对话窗口"), "分片不得为空窗口：{pf:?}");
    }
}

fn seed_non_chat_filter_fixture(
    base: &std::path::Path,
) -> (ExportAccountSource, String, String, String) {
    let synth = must_ok(generate_synthetic_account(base), "生成合成账号");

    let contact_conn = must_ok(
        Connection::open(synth.decrypted_db_dir.join("contact.db")),
        "打开 contact.db",
    );
    let session_conn = must_ok(
        Connection::open(synth.decrypted_db_dir.join("session.db")),
        "打开 session.db",
    );
    let msg_conn = must_ok(
        Connection::open(synth.decrypted_db_dir.join("message_0.db")),
        "打开 message_0.db",
    );

    let promo_group_id = "synthetic_promo_01@chatroom";
    let folded_group_id = "synthetic_folded_01@chatroom";
    let service_id = "gh_synthetic_service_01";

    must_ok(
        contact_conn.execute_batch("ALTER TABLE contact ADD COLUMN flag INTEGER DEFAULT 0;"),
        "扩展 contact.flag 测试列",
    );

    for (uname, nick, flag, sess_type) in [
        (promo_group_id, "校园外卖配送群（合成）", 0_i64, 2_i64),
        (folded_group_id, "折叠资料群（合成）", chatfolio_core_db::CONTACT_FLAG_FOLDED, 2_i64),
        (service_id, "模拟服务号推送", 0_i64, 1_i64),
    ] {
        must_ok(
            contact_conn.execute(
                "INSERT OR REPLACE INTO contact (username, nick_name, remark, flag) VALUES (?1, ?2, '', ?3)",
                rusqlite::params![uname, nick, flag],
            ),
            "写入测试联系人",
        );
        must_ok(
            session_conn.execute(
                "INSERT OR REPLACE INTO SessionTable (username, type, unread_count, summary, last_timestamp, last_sender_display_name) VALUES (?1, ?2, 0, ?3, ?4, '')",
                rusqlite::params![uname, sess_type, "测试摘要", 1_764_330_000_i64],
            ),
            "写入测试会话",
        );
    }

    let insert_msg_into = |sid: &str, lid: i64, sender_flag: i64, text: &str| {
        let tbl = chatfolio_core_db::msg_table_name_for_session(sid);
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS \"{tbl}\" (local_id INTEGER PRIMARY KEY, server_id INTEGER, local_type INTEGER, real_sender_id INTEGER, create_time INTEGER, WCDB_CT_message_content INTEGER DEFAULT 0, message_content BLOB, packed_info_data BLOB);"
        );
        must_ok(msg_conn.execute_batch(&ddl), "确保测试消息表存在");
        must_ok(
            msg_conn.execute(
                &format!("INSERT OR REPLACE INTO \"{tbl}\" VALUES (?1, ?2, 1, ?3, ?4, 0, ?5, NULL)"),
                rusqlite::params![lid, 950_000 + lid, sender_flag, 1_764_330_000_i64 + lid * 400, text],
            ),
            "写入测试消息",
        );
    };

    // 1) 无本人发言的广告推送群
    insert_msg_into(promo_group_id, 501, 2, "优选品质商家，外卖10:20起配送，点餐截止21:00，专业配送团队");
    insert_msg_into(promo_group_id, 502, 2, "今日特价外卖包邮下单领券，扫码直达寝室");
    // 2) 折叠群
    insert_msg_into(folded_group_id, 503, 1, "这是折叠群内的历史记录");
    insert_msg_into(folded_group_id, 504, 2, "收到");
    // 3) 服务号
    insert_msg_into(service_id, 505, 2, "服务号推送通知一");
    insert_msg_into(service_id, 506, 2, "服务号推送通知二");
    // 4) 活跃交流群（有我方发言 + 夹带广告刷屏与重复文本）
    let active_group_tbl = chatfolio_core_db::msg_table_name_for_session(&synth.group_session_id);
    for (lid, text) in [
        (601_i64, "优选品质商家，外卖10:20起配送，点餐截止21:00，专业配送团队"),
        (602_i64, "这是一条超过二十五个字符的群内反复刷屏同步测试消息内容"),
        (603_i64, "这是一条超过二十五个字符的群内反复刷屏同步测试消息内容"),
    ] {
        must_ok(
            msg_conn.execute(
                &format!("INSERT OR IGNORE INTO \"{active_group_tbl}\" VALUES (?1, ?2, 1, 2, ?3, 0, ?4, NULL)"),
                rusqlite::params![lid, 950_000 + lid, 1_764_330_400_i64 + lid * 10, text],
            ),
            "写入活跃群额外测试消息",
        );
    }

    let test_db = must_ok(
        AccountDb::open_db_dir(&synth.decrypted_db_dir, &synth.wxid, Some(&synth.source_account_dir)),
        "打开测试库",
    );
    let source = ExportAccountSource {
        account_id: synth.account_id,
        wxid: synth.wxid,
        display_name: "我".to_owned(),
        db: test_db,
        media_cache: must_ok(
            AccountMediaCache::open_existing(base.join("workspace"), "wxid_synthetic_self_0001"),
            "打开 MediaCache",
        ),
        source_account_dir: Some(synth.source_account_dir),
        v2_key: None,
        emoticon_key: None,
        ffmpeg_path: None,
        workspace_db_dir: synth.decrypted_db_dir,
    };
    (
        source,
        promo_group_id.to_owned(),
        folded_group_id.to_owned(),
        service_id.to_owned(),
    )
}

#[test]
fn ai_corpus_auto_filters_folded_service_and_zero_self_promo_groups() {
    let tmp = must_ok(TempDir::new(), "创建非聊天群过滤测试目录");
    let base = tmp.path().join("seed_filter");
    let (source, promo_group_id, folded_group_id, service_id) =
        seed_non_chat_filter_fixture(&base);

    // 默认开启自动过滤且未手选会话：过滤折叠群、服务号、无我方发言的广告群，并剔除群内推广与重复消息
    let default_opts = AiCorpusOptions::default();
    let preview_filtered = must_ok(
        build_ai_corpus_preview(std::slice::from_ref(&source), None, None, None, &default_opts, 10, None),
        "默认过滤预览",
    );
    assert!(
        preview_filtered.filtered_sessions_count >= 3,
        "应至少过滤折叠群、服务号和零我方发言广告群，实际={}",
        preview_filtered.filtered_sessions_count
    );
    let filtered_ids: Vec<&str> = preview_filtered
        .windows_preview
        .iter()
        .map(|w| w.session_id.as_str())
        .collect();
    assert!(!filtered_ids.contains(&promo_group_id.as_str()));
    assert!(!filtered_ids.contains(&folded_group_id.as_str()));
    assert!(!filtered_ids.contains(&service_id.as_str()));

    let collected = must_ok(
        chatfolio_core_export::collect_ai_corpus_context(
            std::slice::from_ref(&source),
            None,
            None,
            None,
            &default_opts,
            20,
            None,
        ),
        "收集上下文",
    );
    for entry in &collected.windows {
        for turn in &entry.window.turns {
            assert!(!turn.content.contains("点餐截止21:00"));
        }
    }

    // 显式手选折叠群或关闭过滤开关时应正常保留
    let explicit_preview = must_ok(
        build_ai_corpus_preview(
            std::slice::from_ref(&source),
            Some(std::slice::from_ref(&folded_group_id)),
            None,
            None,
            &default_opts,
            10,
            None,
        ),
        "手选折叠群应允许保留",
    );
    assert_eq!(explicit_preview.filtered_sessions_count, 0);
    assert!(explicit_preview.total_windows >= 1);

    let unfiltered_opts = AiCorpusOptions {
        filter_non_chat_sessions: false,
        ..Default::default()
    };
    let unfiltered = must_ok(
        build_ai_corpus_preview(&[source], None, None, None, &unfiltered_opts, 20, None),
        "关闭过滤开关预览",
    );
    assert_eq!(unfiltered.filtered_sessions_count, 0);
    let unfiltered_ids: Vec<&str> = unfiltered
        .windows_preview
        .iter()
        .map(|w| w.session_id.as_str())
        .collect();
    assert!(unfiltered_ids.contains(&promo_group_id.as_str()));
    assert!(unfiltered_ids.contains(&folded_group_id.as_str()));
    assert!(unfiltered_ids.contains(&service_id.as_str()));
}
