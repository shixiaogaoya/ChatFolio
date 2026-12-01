//! `chatfolio-core-db` 纯离线聊天统计引擎集成测试（零真实隐私、零 `.unwrap()` / `.expect()`）。

use std::fmt::Display;
use std::sync::atomic::AtomicBool;

use chatfolio_core_db::synthetic::generate_synthetic_account;
use chatfolio_core_db::{
    AccountDb, AnnualReportMode, AnnualReportQuery, ChatStatsQuery, DbError, compute_annual_report,
    compute_chat_stats, extract_wechat_emoticon_tokens, tokenize_for_wordcloud,
};
use rusqlite::Connection;
use tempfile::TempDir;

fn must_ok<T, E: Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(err) => panic!("{ctx}: {err}"),
    }
}

fn setup_analytics_db(dir: &TempDir) -> (AccountDb, String, String) {
    let synth = must_ok(generate_synthetic_account(dir.path()), "生成合成账号");
    let conn = must_ok(
        Connection::open(synth.decrypted_db_dir.join("message_0.db")),
        "打开 message_0.db",
    );

    // 清空原消息，插入严格可控的测试记录以便精确断言统计指标
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'"),
        "查询消息表",
    );
    let tables: Vec<String> = must_ok(
        stmt.query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()),
        "收集消息表名",
    );
    for t in &tables {
        must_ok(conn.execute(&format!("DELETE FROM \"{t}\""), []), "清空合成表");
    }

    // 在 message_1.db 也清空，避免合成基础记录干扰精确数字校验
    let conn1 = must_ok(
        Connection::open(synth.decrypted_db_dir.join("message_1.db")),
        "打开 message_1.db",
    );
    let mut stmt1 = must_ok(
        conn1.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'"),
        "查询 shard1 表",
    );
    let tables1: Vec<String> = must_ok(
        stmt1
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()),
        "收集 shard1 表名",
    );
    for t in &tables1 {
        must_ok(conn1.execute(&format!("DELETE FROM \"{t}\""), []), "清空 shard1 表");
    }

    // 精确东八区基准：2025-11-10 00:00:00 +08:00（周一）
    let base_mon = 1_762_704_000_i64;
    let day = 86_400_i64;
    let t_day1_09 = base_mon + 9 * 3600; // 2025-11-10 周一 09:00
    let t_day2_21 = base_mon + day + 21 * 3600; // 2025-11-11 周二 21:00
    let t_day3_22 = base_mon + 2 * day + 22 * 3600; // 2025-11-12 周三 22:00
    let t_dec1_10 = base_mon + 21 * day + 10 * 3600; // 2025-12-01 10:00
    let t_dec2_10 = base_mon + 22 * day + 10 * 3600; // 2025-12-02 10:00

    let db = must_ok(
        AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        ),
        "只读打开 AccountDb",
    );
    let (direct_tbl, group_tbl) =
        find_table_for_session(&conn, &synth.direct_session_id, &synth.group_session_id);

    // 插入单聊 5 条 + 群聊 4 条（含 1 条系统通知，3 天连续 + 中断 + 2 天连续，峰值日为 2025-11-11 共 3 条）
    let direct_rows: Vec<(i64, i64, i64, i64, &str)> = vec![
        (1, 9001, 1, t_day1_09, "早安 [微笑] 今天聊一下聊天记录与数据备份"),
        (2, 9002, 2, t_day2_21, "晚安 [捂脸] 项目进度与前端开发同步完成"),
        (3, 9003, 1, t_day2_21 + 60, "太棒了 [微笑] 周末愉快，注意安全"),
        (4, 9004, 1, t_day3_22, "这是加密测试 aeskey=\"SHOULD_NOT_APPEAR\" 跳过"),
        (5, 9005, 2, t_dec1_10, "十二月重新开始同步数据备份"),
    ];
    for (idx, (lid, sid, sender, ts, txt)) in direct_rows.into_iter().enumerate() {
        let svrid = 910_000_i64 + lid;
        let _ = sid;
        let sql = format!("INSERT INTO \"{direct_tbl}\" VALUES (?1, ?2, 1, ?3, ?4, 0, ?5, NULL)");
        must_ok(
            conn.execute(&sql, rusqlite::params![lid, svrid, sender, ts, txt]),
            &format!("插入单聊 {idx}"),
        );
    }

    // 2025-11-11 再插一条图片 + 1 条系统；2025-12-02 群聊多成员
    must_ok(
        conn.execute(
            &format!("INSERT INTO \"{group_tbl}\" VALUES (1, 920001, 3, 2, ?1, 0, ?2, NULL)"),
            rusqlite::params![
                t_day2_21 + 120,
                r#"<msg><img md5="11111111111111111111111111111111" aeskey="SECRET_GROUP_IMG" /></msg>"#.as_bytes()
            ],
        ),
        "插入群聊图片",
    );
    must_ok(
        conn.execute(
            &format!("INSERT INTO \"{group_tbl}\" VALUES (2, 920002, 1, 2, ?1, 0, ?2, NULL)"),
            rusqlite::params![t_dec2_10, "wxid_synthetic_alice:\n群里讨论架构方案与前端开发 [微笑]"],
        ),
        "插入群聊 Alice 文本",
    );
    must_ok(
        conn.execute(
            &format!("INSERT INTO \"{group_tbl}\" VALUES (3, 920003, 1, 3, ?1, 0, ?2, NULL)"),
            rusqlite::params![t_dec2_10 + 30, "wxid_synthetic_bob:\n后端开发测试通过，数据备份完成"],
        ),
        "插入群聊 Bob 文本",
    );
    must_ok(
        conn.execute(
            &format!("INSERT INTO \"{group_tbl}\" VALUES (4, 920004, 10000, 1, ?1, 0, ?2, NULL)"),
            rusqlite::params![t_dec2_10 + 60, "你邀请好友加入了群聊"],
        ),
        "插入群聊系统通知",
    );

    (db, synth.direct_session_id, synth.group_session_id)
}

fn find_table_for_session(conn: &Connection, direct_id: &str, group_id: &str) -> (String, String) {
    let mut stmt = must_ok(
        conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'Msg_%'"),
        "查找 Msg 表",
    );
    let tables: Vec<String> = must_ok(
        stmt.query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>()),
        "读取表名",
    );
    let direct_hash = md5_hex_lower(direct_id);
    let group_hash = md5_hex_lower(group_id);
    let mut direct_tbl = String::new();
    let mut group_tbl = String::new();
    for t in tables {
        if t.ends_with(&direct_hash) {
            direct_tbl = t;
        } else if t.ends_with(&group_hash) {
            group_tbl = t;
        }
    }
    assert!(!direct_tbl.is_empty(), "应找到单聊表");
    assert!(!group_tbl.is_empty(), "应找到群聊表");
    (direct_tbl, group_tbl)
}

fn md5_hex_lower(input: &str) -> String {
    // 复用标准 Msg_<md5> 约定：查 Name2Id 不可行时使用 simple md5，但在 synthetic 中也可先不重算直接借用小函数；
    // 这里直接引用内置简化或从已有 crate? core-db md5 为私有，改从 Message table 找也行，或者直接计算 RFC1321 MD5（35行）
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613,
        0xfd46_9501, 0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193,
        0xa679_438e, 0x49b4_0821, 0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d,
        0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8, 0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed,
        0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a, 0xfffa_3942, 0x8771_f681, 0x6d9d_6122,
        0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70, 0x289b_7ec6, 0xeaa1_27fa,
        0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665, 0xf429_2244,
        0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
        0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb,
        0xeb86_d391,
    ];
    let mut msg = input.as_bytes().to_vec();
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x6745_2301_u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476);
    for chunk in msg.as_chunks::<64>().0 {
        let mut words = [0_u32; 16];
        for (idx, slot) in words.iter_mut().enumerate() {
            let off = idx * 4;
            *slot = u32::from_le_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        let (mut reg_a, mut reg_b, mut reg_c, mut reg_d) = (a0, b0, c0, d0);
        for round in 0..64 {
            let (mixed, word_idx) = match round {
                0..=15 => ((reg_b & reg_c) | ((!reg_b) & reg_d), round),
                16..=31 => ((reg_d & reg_b) | ((!reg_d) & reg_c), (5 * round + 1) % 16),
                32..=47 => (reg_b ^ reg_c ^ reg_d, (3 * round + 5) % 16),
                _ => (reg_c ^ (reg_b | (!reg_d)), (7 * round) % 16),
            };
            let prev_d = reg_d;
            reg_d = reg_c;
            reg_c = reg_b;
            let sum = reg_a
                .wrapping_add(mixed)
                .wrapping_add(K[round])
                .wrapping_add(words[word_idx]);
            reg_b = reg_b.wrapping_add(sum.rotate_left(S[round]));
            reg_a = prev_d;
        }
        a0 = a0.wrapping_add(reg_a);
        b0 = b0.wrapping_add(reg_b);
        c0 = c0.wrapping_add(reg_c);
        d0 = d0.wrapping_add(reg_d);
    }
    [a0, b0, c0, d0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .fold(String::with_capacity(32), |mut acc, byte| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{byte:02x}");
            acc
        })
}

#[test]
fn compute_chat_stats_covers_overview_streaks_heatmap_ranks_and_wordcloud() {
    let tmp = must_ok(TempDir::new(), "创建统计测试目录");
    let (db, direct_id, group_id) = setup_analytics_db(&tmp);

    let report = must_ok(
        compute_chat_stats(&db, &ChatStatsQuery::default(), None),
        "执行全量离线统计",
    );
    assert!(!report.cancelled);
    assert_eq!(report.overview.total_messages, 9);
    assert_eq!(report.overview.sent_messages, 3);
    assert_eq!(report.overview.received_messages, 5);
    assert_eq!(report.overview.system_messages, 1);
    assert_eq!(report.overview.sent_ratio_x10, 375); // 3 / (3+5) = 37.5%
    assert_eq!(report.overview.active_sessions, 2);
    assert_eq!(report.overview.active_days, 5);
    assert_eq!(report.overview.first_date.as_deref(), Some("2025-11-10"));
    assert_eq!(report.overview.last_date.as_deref(), Some("2025-12-02"));
    assert_eq!(report.overview.peak_weekday, Some(1)); // 周二: 2025-11-11 + 2025-12-02 共 6 条
    assert_eq!(report.overview.peak_hour, Some(10)); // 10点共4条 (2025-12-01 + 2025-12-02)

    // 连续天数：2025-11-10..12 (3天) 与 2025-12-01..02 (2天)
    assert_eq!(report.streaks.longest_streak_days, 3);
    assert_eq!(report.streaks.longest_streak_start.as_deref(), Some("2025-11-10"));
    assert_eq!(report.streaks.longest_streak_end.as_deref(), Some("2025-11-12"));
    assert_eq!(report.streaks.current_streak_days, 2);
    assert_eq!(report.streaks.current_streak_start.as_deref(), Some("2025-12-01"));
    assert_eq!(report.streaks.current_streak_end.as_deref(), Some("2025-12-02"));
    let busiest = report.streaks.busiest_day.as_ref().map(|d| (d.date.as_str(), d.count));
    // 2025-11-11 与 2025-12-02 均为 3 条，同条数取最近一天
    assert_eq!(busiest, Some(("2025-12-02", 3)));

    // 24x7 热力图精确验证
    assert_eq!(report.heatmap_24x7.len(), 7);
    assert!(report.heatmap_24x7.iter().all(|row| row.len() == 24));
    assert_eq!(report.heatmap_24x7[0][9], 1); // 周一 09:00
    assert_eq!(report.heatmap_24x7[1][21], 3); // 周二 21:00
    assert_eq!(report.heatmap_24x7[2][22], 1); // 周三 22:00

    // 联系人/群聊排行与群成员排行
    assert_eq!(report.top_contacts[0].session_id, direct_id);
    assert_eq!(report.top_contacts[0].total_messages, 5);
    assert_eq!(report.top_contacts[1].session_id, group_id);
    assert_eq!(report.top_contacts[1].total_messages, 4);
    assert_eq!(report.top_group_members.len(), 2);
    assert_eq!(report.top_group_members[0].message_count, 2);

    // 月度趋势与媒体类型分布合计
    assert_eq!(report.monthly_trend.len(), 2);
    assert_eq!(report.monthly_trend[0].month, "2025-11");
    assert_eq!(report.monthly_trend[0].total, 5);
    assert_eq!(report.monthly_trend[1].month, "2025-12");
    assert_eq!(report.monthly_trend[1].total, 4);
    let media_sum: u64 = report.media_distribution.iter().map(|m| m.count).sum();
    assert_eq!(media_sum, 9);

    // 词云与微信表情排行（严禁泄漏 aeskey）
    assert!(
        report.word_cloud.iter().any(|w| w.word == "数据备份" && w.count == 3),
        "词云应准确统计高频中文词 `数据备份`: {:?}",
        report.word_cloud
    );
    assert!(
        !report
            .word_cloud
            .iter()
            .any(|w| w.word.contains("aeskey") || w.word.contains("should_not_appear")),
        "词云不得包含敏感 XML/aeskey 字段"
    );
    assert_eq!(report.top_emoticons[0].word, "[微笑]");
    assert_eq!(report.top_emoticons[0].count, 3);
}

#[test]
fn compute_chat_stats_supports_filters_cancel_and_tokenization() {
    let tmp = must_ok(TempDir::new(), "创建筛选与取消测试目录");
    let (db, direct_id, _) = setup_analytics_db(&tmp);

    // 非法时间区间拦截
    let invalid = compute_chat_stats(
        &db,
        &ChatStatsQuery {
            start_timestamp: Some(2_000_000_000),
            end_timestamp: Some(1_000_000_000),
            ..ChatStatsQuery::default()
        },
        None,
    );
    assert!(matches!(invalid, Err(DbError::InvalidArgument(_))));

    // 单会话筛选
    let single = must_ok(
        compute_chat_stats(
            &db,
            &ChatStatsQuery {
                session_ids: Some(vec![direct_id]),
                ..ChatStatsQuery::default()
            },
            None,
        ),
        "执行单会话统计",
    );
    assert_eq!(single.overview.total_messages, 5);
    assert_eq!(single.overview.active_sessions, 1);

    // 协作式取消
    let cancel = AtomicBool::new(true);
    let cancelled_report = must_ok(
        compute_chat_stats(&db, &ChatStatsQuery::default(), Some(&cancel)),
        "测试取消信号",
    );
    assert!(cancelled_report.cancelled);

    let tokens = tokenize_for_wordcloud("项目进度与 Rust 开发完成 https://example.com/a [微笑]");
    assert!(tokens.contains(&"项目进度".to_owned()));
    assert!(tokens.contains(&"rust".to_owned()));
    assert!(!tokens.contains(&"https".to_owned()));
    assert_eq!(
        extract_wechat_emoticon_tokens("你好 [微笑] [捂脸] [图片]"),
        vec!["[微笑]".to_owned(), "[捂脸]".to_owned()]
    );
}

#[test]
fn compute_annual_report_personal_duo_chronotype_and_initiation_metrics() {
    let tmp = must_ok(TempDir::new(), "创建年度报告测试目录");
    let (db, direct_id, group_id) = setup_analytics_db(&tmp);

    // 追加一条 2024 年历史记录 + 2025 年清晨/凌晨消息以检验跨年探测与作息序
    let conn = must_ok(
        Connection::open(db.binding().decrypted_db_dir.join("message_0.db")),
        "打开 message_0.db",
    );
    let (direct_tbl, _) =
        find_table_for_session(&conn, &direct_id, &group_id);
    let t_2024 = 1_717_214_400_i64; // 2024-06
    let t_early_0615 = 1_762_704_000_i64 + 6 * 3600 + 15 * 60; // 2025-11-10 06:15:00 +08:00
    let t_late_2350 = 1_762_704_000_i64 + 23 * 3600 + 50 * 60; // 2025-11-10 23:50:00 +08:00
    let t_late_0230 = 1_762_704_000_i64 + 86_400 + 2 * 3600 + 30 * 60; // 2025-11-11 02:30:00 +08:00

    for (lid, sender, ts, text) in [
        (50_i64, 1_i64, t_2024, "2024年的年度回忆 [微笑]"),
        (51, 1, t_early_0615, "清晨六点一刻问候早安"),
        (52, 2, t_late_2350, "快零点了还没睡"),
        (53, 2, t_late_0230, "凌晨两点半深夜还在聊项目进度"),
    ] {
        must_ok(
            conn.execute(
                &format!("INSERT INTO \"{direct_tbl}\" VALUES (?1, ?2, 1, ?3, ?4, 0, ?5, NULL)"),
                rusqlite::params![lid, 950_000 + lid, sender, ts, text],
            ),
            "插入年度作息样本",
        );
    }

    // 非法年份被拒绝
    let bad_year = compute_annual_report(
        &db,
        &AnnualReportQuery {
            year: Some(1969),
            ..AnnualReportQuery::default()
        },
        None,
    );
    assert!(matches!(bad_year, Err(DbError::InvalidArgument(_))));

    // 默认自动选取最新可用年份 2025，并探测出 [2025, 2024]
    let personal = must_ok(
        compute_annual_report(&db, &AnnualReportQuery::default(), None),
        "计算个人 2025 年度报告",
    );
    assert_eq!(personal.mode, AnnualReportMode::Personal);
    assert_eq!(personal.year, 2025);
    assert_eq!(personal.available_years, vec![2025, 2024]);
    assert_eq!(personal.monthly_trend.len(), 12);
    assert_eq!(personal.monthly_trend[10].month, "2025-11");
    assert_eq!(personal.monthly_trend[11].month, "2025-12");

    // 切换到 2024 年仅统计 2024 年数据
    let personal_2024 = must_ok(
        compute_annual_report(
            &db,
            &AnnualReportQuery {
                year: Some(2024),
                ..AnnualReportQuery::default()
            },
            None,
        ),
        "计算 2024 年度报告",
    );
    assert_eq!(personal_2024.total_messages, 1);
    assert!(
        personal_2024
            .annual_keywords
            .iter()
            .any(|w| w.word == "回忆" || w.word == "年度"),
        "应包含 2024 年文本关键词：{:?}",
        personal_2024.annual_keywords
    );

    // 双人年度报告验证作息极值（06:15 最早，02:30 晚于 23:50）与主动发起天数
    let duo = must_ok(
        compute_annual_report(
            &db,
            &AnnualReportQuery {
                year: Some(2025),
                peer_session_id: Some(direct_id),
                include_folded_groups: false,
            },
            None,
        ),
        "计算双人年度报告",
    );
    assert_eq!(duo.mode, AnnualReportMode::Duo);
    assert_eq!(duo.total_messages, 8); // 原 5 条 + 2025 年新增 3 条
    assert_eq!(
        duo.schedule.earliest_message.as_ref().map(|m| m.time_hms.as_str()),
        Some("06:15:00")
    );
    assert_eq!(
        duo.schedule.latest_night_message.as_ref().map(|m| m.time_hms.as_str()),
        Some("02:30:00")
    );
    assert!(
        duo.first_message_of_year
            .as_ref()
            .is_some_and(|m| !m.snippet.contains("aeskey"))
    );
    let metrics = duo.duo_metrics.as_ref();
    assert!(metrics.is_some());
    if let Some(dm) = metrics {
        // 11-10 由自己发起(06:15)、11-11 由对方发起(02:30)、11-12 自己、12-01 对方 -> 各 2 天；11-10/11 双方共聊 2 天
        assert_eq!(dm.self_initiated_days, 2);
        assert_eq!(dm.peer_initiated_days, 2);
        assert_eq!(dm.mutual_active_days, 2);
        assert!(dm.self_avg_chars > 0 && dm.peer_avg_chars > 0);
    }
}
