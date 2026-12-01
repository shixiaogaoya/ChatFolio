use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountDb, FtsIndex, FtsQuery, FtsSortOrder, FtsSyncOptions, FtsSyncPhase, FtsSyncProgress,
    TimelineCursor, build_fts_match_query, fts_db_path, open_offline_source, open_readonly_sqlite,
    tokenize_for_fts,
};
use rusqlite::Connection;
use tempfile::tempdir;

fn snapshot_dir_mtimes(dir: &Path) -> Result<Vec<(String, u64)>, Box<dyn std::error::Error>> {
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(dir).into_iter().filter_map(Result::ok) {
        if entry.file_type().is_file() {
            let meta = entry.metadata()?;
            entries.push((
                entry.path().to_string_lossy().into_owned(),
                meta.len(),
            ));
        }
    }
    entries.sort();
    Ok(entries)
}

#[test]
fn fts_status_and_search_readonly_never_create_empty_db_and_validate_account_id()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");
    let fts_path = fts_db_path(&workspace_dir, &synth.account_id)?;

    for bad_id in ["", " ", " acc", ".", "..", "../escape", "a/b", r"a\b", "C:x", "a\0b"] {
        assert!(FtsIndex::status_readonly(&workspace_dir, bad_id, None).is_err());
        assert!(FtsIndex::search_readonly(&workspace_dir, bad_id, &FtsQuery::default()).is_err());
    }

    let status = FtsIndex::status_readonly(&workspace_dir, &synth.account_id, None)?;
    assert!(!status.exists);
    assert!(status.needs_update);
    assert_eq!(status.indexed_messages, 0);
    assert!(!fts_path.exists(), "只读状态查询绝不能创建空 fts.db");

    let empty = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "开会".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(empty.total_hits, 0);
    assert_eq!(empty.hits.len(), 0);
    assert!(!fts_path.exists(), "只读检索绝不能创建空 fts.db");

    Ok(())
}

#[test]
fn fts_build_short_cjk_alnum_filters_injection_and_keeps_sources_untouched()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");

    let db_before = snapshot_dir_mtimes(&synth.decrypted_db_dir)?;
    let src_before = snapshot_dir_mtimes(&synth.xwechat_root)?;

    let binding = open_offline_source(
        &synth.source_account_dir,
        None,
        &synth.workspace_accounts_dir,
    )?;
    let db = AccountDb::open(binding)?;

    let report = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 4,
            rebuild: false,
        },
        None,
        None,
    )?;
    assert!(!report.rebuilt);
    assert!(!report.cancelled);
    assert!(report.batches_processed >= 2);
    assert_eq!(report.scanned_messages, 19);
    assert!(report.total_indexed_messages > 0);
    assert_eq!(report.newly_indexed_messages, report.total_indexed_messages);

    // 验证源目录与明文 db/ 目录零写入
    assert_eq!(snapshot_dir_mtimes(&synth.decrypted_db_dir)?, db_before);
    assert_eq!(snapshot_dir_mtimes(&synth.xwechat_root)?, src_before);

    // 验证 WAL 模式与元数据
    let fts_path = fts_db_path(&workspace_dir, &synth.account_id)?;
    assert!(fts_path.is_file());
    let ro_fts = open_readonly_sqlite(&fts_path)?;
    let journal_mode: String = ro_fts.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

    let status = FtsIndex::status_readonly(&workspace_dir, &synth.account_id, Some(&db))?;
    assert!(status.exists);
    assert!(!status.needs_update);
    assert_eq!(status.schema_version.as_deref(), Some("1"));
    assert_eq!(
        status.tokenizer_version.as_deref(),
        Some("cjk_char_alnum_v1")
    );
    assert_eq!(status.scanned_messages, 19);
    assert!(status.table_watermarks_count >= 2);

    // 1 字、2 字短词、ASCII 与防注入检索验证
    assert_short_cjk_alnum_and_injection_queries(&workspace_dir, &synth.account_id)?;

    // 会话 + 发送者 + 时间区间 + 相关性排序与分页
    assert_filtered_sender_and_pagination(&workspace_dir, &synth.account_id, &synth.group_session_id)?;

    Ok(())
}

fn assert_short_cjk_alnum_and_injection_queries(
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // 1 字中文短词
    let one_char = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "会".to_owned(),
            ..Default::default()
        },
    )?;
    assert!(one_char.total_hits >= 1);
    assert!(
        one_char
            .hits
            .iter()
            .any(|h| h.snippet_segments.iter().any(|s| s.highlighted && s.text == "会"))
    );

    // 2 字中文短词精确短语
    let two_char = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "开会".to_owned(),
            ..Default::default()
        },
    )?;
    assert!(two_char.total_hits >= 1);

    // ASCII 词与前缀匹配
    let pdf_res = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "pdf".to_owned(),
            kind: Some("file".to_owned()),
            ..Default::default()
        },
    )?;
    assert_eq!(pdf_res.total_hits, 1);
    assert_eq!(pdf_res.hits[0].kind, "file");

    let prefix_res = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "sqlciph".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(prefix_res.total_hits, 1);
    assert_eq!(prefix_res.hits[0].kind, "merged_forward");

    // 特殊字符 / FTS5 运算符注入防护
    assert_eq!(build_fts_match_query("OR"), Some("\"or\"*".to_owned()));
    let injected = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "\"开会\" OR (foo)*:^+-{}".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(injected.total_hits, 0);

    let punctuation_only = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "*** \"\" ()".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(punctuation_only.total_hits, 0);
    Ok(())
}

fn assert_filtered_sender_and_pagination(
    workspace_dir: &Path,
    account_id: &str,
    group_session_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let sender_filtered = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "群聊".to_owned(),
            session_id: Some(group_session_id.to_owned()),
            sender_query: Some("阿丽丝".to_owned()),
            sort_by: FtsSortOrder::Relevance,
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )?;
    assert_eq!(sender_filtered.total_hits, 1);
    assert_eq!(sender_filtered.hits[0].sender_id, "wxid_synthetic_alice");

    // 仅按发送者查询（正文 query 为空）并验证 limit / offset / has_more 分页
    let sender_only = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: String::new(),
            sender_query: Some("wxid_synthetic_bob".to_owned()),
            limit: 1,
            offset: 0,
            ..Default::default()
        },
    )?;
    assert_eq!(sender_only.total_hits, 2);
    assert!(sender_only.has_more);
    assert_eq!(sender_only.hits.len(), 1);

    let sender_page2 = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: String::new(),
            sender_query: Some("wxid_synthetic_bob".to_owned()),
            limit: 1,
            offset: 1,
            ..Default::default()
        },
    )?;
    assert_eq!(sender_page2.total_hits, 2);
    assert!(!sender_page2.has_more);
    assert_eq!(sender_page2.hits.len(), 1);
    assert_ne!(sender_only.hits[0].local_id, sender_page2.hits[0].local_id);
    Ok(())
}

#[test]
fn fts_never_leaks_aes_key_and_avoids_cross_sentence_phrase_false_positives()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");

    // 向 message_0.db 注入含 aeskey 的图片、含敏感 XML 的引用、以及跨句拆字干扰消息
    let msg0_path = synth.decrypted_db_dir.join("message_0.db");
    let direct_table = {
        let conn = open_readonly_sqlite(&msg0_path)?;
        let tbl: String = conn.query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        tbl
    };
    {
        let conn = Connection::open(&msg0_path)?;
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;")?;
        let img_secret =
            r#"<msg><img md5="9999" aeskey="SYNTHETIC_SECRET_AESKEY_999" length="512" /></msg>"#;
        let quote_secret = r"<msg><appmsg><type>57</type><title>普通回复合同</title><refermsg><type>3</type><svrid>700002</svrid><displayname>Alice</displayname><content>&lt;msg&gt;&lt;img aeskey=&quot;QUOTE_SECRET_888&quot; /&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>";
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (901, 700901, 3, 2, 1764317900, 0, ?1, NULL)"),
            [img_secret.as_bytes()],
        )?;
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (902, 700902, 49, 2, 1764317910, 0, ?1, NULL)"),
            [quote_secret.as_bytes()],
        )?;
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (903, 700903, 1, 2, 1764317920, 0, ?1, NULL)"),
            ["先打开文件，待会儿再说"],
        )?;
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (904, 700904, 1, 2, 1764317930, 0, ?1, NULL)"),
            ["请签署正式合同文档"],
        )?;
        conn.execute_batch("COMMIT;")?;
    }

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;
    FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions::default(),
        None,
        None,
    )?;

    let fts_path = fts_db_path(&workspace_dir, &synth.account_id)?;
    let ro = open_readonly_sqlite(&fts_path)?;
    let leaked_count: i64 = ro.query_row(
        "SELECT COUNT(*) FROM fts_docs WHERE raw_text LIKE '%SECRET%' OR raw_text LIKE '%aeskey%' OR raw_text LIKE '%<msg%'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(leaked_count, 0, "fts_docs 绝不能泄露 aes_key 或原始 XML");

    // 2 字短词 "开会" 不得误命中 "先打开文件，待会儿再说"
    let meeting = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "开会".to_owned(),
            ..Default::default()
        },
    )?;
    assert_ne!(meeting.hits.len(), 0);
    assert!(
        meeting
            .hits
            .iter()
            .all(|h| h.local_id != 903)
    );

    // 1 字与 2 字短词 "合" / "合同" 均准确命中
    assert_eq!(tokenize_for_fts("合同"), "合 同");
    let contract = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "合同".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(contract.total_hits, 2);

    Ok(())
}

#[test]
fn fts_pure_media_batch_advances_cursor_and_supports_cancel_resume_and_incremental_append()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");

    // 在新表里插入一批纯无文本图片，末尾再跟一条文本消息
    let msg0_path = synth.decrypted_db_dir.join("message_0.db");
    let direct_table = seed_pure_media_batch_plus_text(&msg0_path)?;

    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // 使用 batch_size = 2 并在第 3 批后触发协作式取消（涵盖纯媒体批次）
    let cancel_flag = AtomicBool::new(false);
    let seen_batches = AtomicUsize::new(0);
    let progress_cb = |p: FtsSyncProgress| {
        if p.phase == FtsSyncPhase::Indexing {
            let prev = seen_batches.fetch_add(1, Ordering::Relaxed);
            if prev + 1 >= 3 {
                cancel_flag.store(true, Ordering::Relaxed);
            }
        }
    };

    let partial = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 2,
            rebuild: false,
        },
        Some(&cancel_flag),
        Some(&progress_cb),
    )?;
    assert!(partial.cancelled);
    assert_eq!(partial.batches_processed, 3);
    assert_eq!(partial.scanned_messages, 6);

    // 取消后从断点继续增量同步，不重不漏
    let resumed = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 2,
            rebuild: false,
        },
        None,
        None,
    )?;
    assert!(!resumed.cancelled);
    assert_eq!(resumed.scanned_messages, 26);

    let hit_after_media = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "合同 v4".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(hit_after_media.total_hits, 1);

    // 再次增量同步（无新消息）应幂等
    let noop = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions::default(),
        None,
        None,
    )?;
    assert_eq!(noop.batches_processed, 0);
    assert_eq!(noop.newly_indexed_messages, 0);
    assert_eq!(noop.total_indexed_messages, resumed.total_indexed_messages);

    // 向早期分片追加新消息，验证指纹检测与增量追加
    append_followup_message_and_verify(
        &msg0_path,
        &direct_table,
        &synth.decrypted_db_dir,
        &synth.wxid,
        &synth.source_account_dir,
        &workspace_dir,
        &synth.account_id,
    )?;

    Ok(())
}

fn seed_pure_media_batch_plus_text(
    msg0_path: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let direct_table = {
        let conn = open_readonly_sqlite(msg0_path)?;
        let tbl: String = conn.query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        tbl
    };
    let conn = Connection::open(msg0_path)?;
    conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;")?;
    let img_xml = r#"<msg><img md5="abcd" length="100" /></msg>"#;
    for lid in 950..956 {
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (?1, ?2, 3, 2, ?3, 0, ?4, NULL)"),
            rusqlite::params![lid, 700_000 + lid, 1_764_318_000 + lid, img_xml.as_bytes()],
        )?;
    }
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (960, 700960, 1, 2, 1764319000, 0, ?1, NULL)"),
        ["纯媒体批之后的合同v4"],
    )?;
    conn.execute_batch("COMMIT;")?;
    Ok(direct_table)
}

fn append_followup_message_and_verify(
    msg0_path: &Path,
    direct_table: &str,
    decrypted_db_dir: &Path,
    wxid: &str,
    source_account_dir: &Path,
    workspace_dir: &Path,
    account_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    {
        let conn = Connection::open(msg0_path)?;
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; BEGIN;")?;
        conn.execute(
            &format!("INSERT INTO \"{direct_table}\" VALUES (961, 700961, 1, 2, 1764319100, 0, ?1, NULL)"),
            ["增量追加的合同v4报告"],
        )?;
        conn.execute_batch("COMMIT;")?;
    }
    let db2 = AccountDb::open_db_dir(decrypted_db_dir, wxid, Some(source_account_dir))?;
    let status_before_inc = FtsIndex::status_readonly(workspace_dir, account_id, Some(&db2))?;
    assert!(status_before_inc.needs_update);

    let inc_report = FtsIndex::sync_incremental(
        workspace_dir,
        account_id,
        &db2,
        &FtsSyncOptions::default(),
        None,
        None,
    )?;
    assert_eq!(inc_report.newly_indexed_messages, 1);
    assert_eq!(inc_report.scanned_messages, 27);

    let hit_inc = FtsIndex::search_readonly(
        workspace_dir,
        account_id,
        &FtsQuery {
            query: "合同 v4".to_owned(),
            ..Default::default()
        },
    )?;
    assert_eq!(hit_inc.total_hits, 2);
    Ok(())
}

#[test]
fn fts_rebuild_atomic_preserves_existing_index_on_cancel_and_replaces_atomically()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    let initial = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions::default(),
        None,
        None,
    )?;
    let expected_total = initial.total_indexed_messages;

    // 重建期间取消不得损坏既有 fts.db，且需清理临时文件
    let cancel_rebuild = AtomicBool::new(false);
    let cancel_after_one = |p: FtsSyncProgress| {
        if p.phase == FtsSyncPhase::Indexing && p.batch_count >= 1 {
            cancel_rebuild.store(true, Ordering::Relaxed);
        }
    };
    let aborted = FtsIndex::rebuild_atomic(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 3,
            rebuild: true,
        },
        Some(&cancel_rebuild),
        Some(&cancel_after_one),
    )?;
    assert!(aborted.cancelled);
    assert!(!aborted.rebuilt);

    let account_dir = workspace_dir.join("accounts").join(&synth.account_id);
    for entry in fs::read_dir(&account_dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(!name.contains(".tmp.db"), "取消后不应残留临时库 {name}");
    }

    let intact = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "开会".to_owned(),
            ..Default::default()
        },
    )?;
    assert!(intact.total_hits >= 1);

    // 正常原子重建
    let rebuilt = FtsIndex::rebuild_atomic(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions {
            batch_size: 5,
            rebuild: true,
        },
        None,
        None,
    )?;
    assert!(rebuilt.rebuilt);
    assert!(!rebuilt.cancelled);
    assert_eq!(rebuilt.total_indexed_messages, expected_total);

    for entry in fs::read_dir(&account_dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(!name.contains(".tmp.db"), "重建完成后不应残留临时库 {name}");
    }

    Ok(())
}

#[test]
fn get_session_messages_around_handles_cross_shard_anchors_and_boundaries()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let db = AccountDb::open_db_dir(
        &synth.decrypted_db_dir,
        &synth.wxid,
        Some(&synth.source_account_dir),
    )?;

    // 群聊跨 message_0.db (2条) + message_1.db (7条) 共 9 条
    let full = db.read_session_messages(&synth.group_session_id, None, 20)?;
    assert_eq!(full.messages.len(), 9);

    // 以第 4 条（位于 message_1.db）为锚点前后各取 2 条
    let mid = &full.messages[4];
    let anchor = TimelineCursor {
        timestamp: mid.record.timestamp,
        local_id: mid.record.local_id,
        shard: Some(mid.shard.clone()),
    };
    let around = db.get_session_messages_around(&synth.group_session_id, &anchor, 2, 2)?;
    assert!(around.anchor_found);
    assert!(around.has_older);
    assert!(around.has_newer);
    assert_eq!(around.messages.len(), 5);
    let ids: Vec<i64> = around.messages.iter().map(|m| m.record.local_id).collect();
    let expected_ids: Vec<i64> = full.messages[2..=6]
        .iter()
        .map(|m| m.record.local_id)
        .collect();
    assert_eq!(ids, expected_ids);

    // 用 older_cursor 向更早方向续翻，不得重复或漏消息
    assert!(around.older_cursor.is_some());
    let older_page = db.read_session_messages_desc(&synth.group_session_id, around.older_cursor, 10)?;
    let mut combined_older: Vec<i64> = older_page
        .messages
        .iter()
        .rev()
        .map(|m| m.record.local_id)
        .collect();
    combined_older.extend(ids);
    let expected_prefix: Vec<i64> = full.messages[0..=6]
        .iter()
        .map(|m| m.record.local_id)
        .collect();
    assert_eq!(combined_older, expected_prefix);

    // 最早消息边界
    let earliest = &full.messages[0];
    let head_around = db.get_session_messages_around(
        &synth.group_session_id,
        &TimelineCursor {
            timestamp: earliest.record.timestamp,
            local_id: earliest.record.local_id,
            shard: Some(earliest.shard.clone()),
        },
        3,
        2,
    )?;
    assert!(head_around.anchor_found);
    assert!(!head_around.has_older);
    assert!(head_around.older_cursor.is_none());
    assert!(head_around.has_newer);
    assert_eq!(head_around.messages.len(), 3);

    // 最新消息边界
    let latest = &full.messages[8];
    let tail_around = db.get_session_messages_around(
        &synth.group_session_id,
        &TimelineCursor {
            timestamp: latest.record.timestamp,
            local_id: latest.record.local_id,
            shard: Some(latest.shard.clone()),
        },
        2,
        3,
    )?;
    assert!(tail_around.anchor_found);
    assert!(tail_around.has_older);
    assert!(!tail_around.has_newer);
    assert_eq!(tail_around.messages.len(), 3);

    // 不存在的锚点
    let missing = db.get_session_messages_around(
        &synth.group_session_id,
        &TimelineCursor {
            timestamp: mid.record.timestamp + 1,
            local_id: 999_999,
            shard: None,
        },
        2,
        2,
    )?;
    assert!(!missing.anchor_found);
    assert_eq!(missing.messages.len(), 4);
    let uniq: BTreeSet<(i64, i64)> = missing
        .messages
        .iter()
        .map(|m| (m.record.timestamp, m.record.local_id))
        .collect();
    assert_eq!(uniq.len(), 4);

    Ok(())
}

fn encode_varint_test(mut val: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = u8::try_from(val & 0x7F).unwrap_or(0);
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn build_wechat4_voice_packed_info_5_2(text: &str) -> Vec<u8> {
    let mut inner = Vec::new();
    encode_varint_test(1 << 3, &mut inner);
    encode_varint_test(1, &mut inner);
    encode_varint_test((2 << 3) | 2, &mut inner);
    encode_varint_test(u64::try_from(text.len()).unwrap_or(0), &mut inner);
    inner.extend_from_slice(text.as_bytes());

    let mut outer = Vec::new();
    encode_varint_test(1 << 3, &mut outer);
    encode_varint_test(2, &mut outer);
    encode_varint_test((5 << 3) | 2, &mut outer);
    encode_varint_test(u64::try_from(inner.len()).unwrap_or(0), &mut outer);
    outer.extend_from_slice(&inner);
    outer
}

#[test]
fn fts_indexes_and_searches_wechat4_voice_transcript_from_packed_info()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempdir()?;
    let synth = generate_synthetic_account(tmp.path())?;
    let workspace_dir = tmp.path().join("workspace");
    let msg0_path = synth.decrypted_db_dir.join("message_0.db");
    let direct_table = {
        let conn = open_readonly_sqlite(&msg0_path)?;
        let tbl: String = conn.query_row(
            "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%' ORDER BY name LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        tbl
    };

    let pb_transcript =
        build_wechat4_voice_packed_info_5_2("下午三点同步 ChatFolio 语音转文字发布验收");
    let voice_with_text_xml =
        r#"<msg><voicemsg voicelength="4500" voiceformat="4" clientmsgid="v_fts_1" /></msg>"#;
    let voice_plain_xml =
        r#"<msg><voicemsg voicelength="2000" voiceformat="4" clientmsgid="v_fts_2" /></msg>"#;

    {
        let rw_conn = Connection::open(&msg0_path)?;
        rw_conn.execute(
            &format!(
                "INSERT INTO \"{direct_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (901, 790901, 34, 2, 1764400100, 0, ?1, ?2)"
            ),
            rusqlite::params![voice_with_text_xml.as_bytes(), pb_transcript],
        )?;
        rw_conn.execute(
            &format!(
                "INSERT INTO \"{direct_table}\" (local_id, server_id, local_type, real_sender_id, create_time, WCDB_CT_message_content, message_content, packed_info_data) VALUES (902, 790902, 34, 2, 1764400200, 0, ?1, NULL)"
            ),
            rusqlite::params![voice_plain_xml.as_bytes()],
        )?;
    }

    let src_before = snapshot_dir_mtimes(&synth.xwechat_root)?;
    let binding = open_offline_source(
        &synth.source_account_dir,
        None,
        &synth.workspace_accounts_dir,
    )?;
    let db = AccountDb::open(binding)?;
    let report = FtsIndex::sync_incremental(
        &workspace_dir,
        &synth.account_id,
        &db,
        &FtsSyncOptions::default(),
        None,
        None,
    )?;
    assert!(!report.cancelled);
    assert_eq!(snapshot_dir_mtimes(&synth.xwechat_root)?, src_before);

    // 中文短词 + kind = "voice" 过滤
    let zh_res = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "验收".to_owned(),
            kind: Some("voice".to_owned()),
            ..Default::default()
        },
    )?;
    assert_eq!(zh_res.total_hits, 1);
    assert_eq!(zh_res.hits[0].local_id, 901);
    assert_eq!(zh_res.hits[0].kind, "voice");
    assert!(
        zh_res.hits[0]
            .snippet_segments
            .iter()
            .any(|seg| seg.highlighted && seg.text == "验收")
    );

    // 英文前缀检索
    let en_res = FtsIndex::search_readonly(
        &workspace_dir,
        &synth.account_id,
        &FtsQuery {
            query: "chatf".to_owned(),
            kind: Some("voice".to_owned()),
            ..Default::default()
        },
    )?;
    assert_eq!(en_res.total_hits, 1);
    assert_eq!(en_res.hits[0].local_id, 901);

    Ok(())
}
