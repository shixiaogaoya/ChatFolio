//! 纯代码合成的微信 4.x 明文测试账号库生成器（零真实隐私数据）。

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::DbError;
use crate::md5::msg_table_name_for_session;

/// 合成测试账号工作区描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntheticWorkspace {
    pub root_dir: PathBuf,
    pub xwechat_root: PathBuf,
    pub source_account_dir: PathBuf,
    pub workspace_accounts_dir: PathBuf,
    pub account_id: String,
    pub wxid: String,
    pub decrypted_db_dir: PathBuf,
    pub group_session_id: String,
    pub direct_session_id: String,
    pub existing_image_md5: String,
    pub missing_video_md5: String,
    pub existing_file_md5: String,
    pub voice_server_id: i64,
    pub voice_local_id: i64,
}

/// 在 `base_dir` 下现场生成完整的多分片及附属库测试账号（覆盖 `contact`、`session`、`message_0/1`、`media_0`、`head_image`、`hardlink`）。
pub fn generate_synthetic_account(base_dir: &Path) -> Result<SyntheticWorkspace, DbError> {
    let account_id = "wxid_synthetic_self_0001".to_owned();
    let wxid = "wxid_synthetic_self".to_owned();
    let group_session_id = "synthetic_group_01@chatroom".to_owned();
    let direct_session_id = "wxid_synthetic_alice".to_owned();

    let xwechat_root = base_dir.join("xwechat_files");
    let source_account_dir = xwechat_root.join(&account_id);
    let workspace_accounts_dir = base_dir.join("workspace").join("accounts");
    let decrypted_db_dir = workspace_accounts_dir.join(&account_id).join("db");

    fs::create_dir_all(source_account_dir.join("db_storage"))?;
    fs::create_dir_all(source_account_dir.join("msg").join("attach").join("2026-11"))?;
    fs::create_dir_all(source_account_dir.join("msg").join("file").join("2026-11"))?;
    fs::create_dir_all(&decrypted_db_dir)?;

    let existing_image_md5 = "11111111111111111111111111111111".to_owned();
    let missing_video_md5 = "22222222222222222222222222222222".to_owned();
    let existing_file_md5 = "33333333333333333333333333333333".to_owned();
    let voice_server_id = 700_003_i64;
    let voice_local_id = 3_i64;

    fs::write(
        source_account_dir
            .join("msg")
            .join("attach")
            .join("2026-11")
            .join("synthetic_img.dat"),
        b"\x07\x08V2\x08\x07SYNTHETIC_IMG",
    )?;
    fs::write(
        source_account_dir
            .join("msg")
            .join("file")
            .join("2026-11")
            .join("report.pdf"),
        b"%PDF-1.4\n%Synthetic\n",
    )?;

    create_contact_db(&decrypted_db_dir.join("contact.db"), &wxid, &group_session_id)?;
    create_session_db(
        &decrypted_db_dir.join("session.db"),
        &direct_session_id,
        &group_session_id,
    )?;
    create_message_shard_0(
        &decrypted_db_dir.join("message_0.db"),
        &wxid,
        &direct_session_id,
        &group_session_id,
        &existing_image_md5,
        &existing_file_md5,
        voice_server_id,
        voice_local_id,
    )?;
    create_message_shard_1(
        &decrypted_db_dir.join("message_1.db"),
        &wxid,
        &group_session_id,
        &missing_video_md5,
    )?;
    create_media_db(
        &decrypted_db_dir.join("media_0.db"),
        &direct_session_id,
        voice_local_id,
        voice_server_id,
    )?;
    create_head_image_db(&decrypted_db_dir.join("head_image.db"), &wxid)?;
    create_hardlink_db(
        &decrypted_db_dir.join("hardlink.db"),
        &existing_image_md5,
        &missing_video_md5,
        &existing_file_md5,
    )?;

    Ok(SyntheticWorkspace {
        root_dir: base_dir.to_path_buf(),
        xwechat_root,
        source_account_dir,
        workspace_accounts_dir,
        account_id,
        wxid,
        decrypted_db_dir,
        group_session_id,
        direct_session_id,
        existing_image_md5,
        missing_video_md5,
        existing_file_md5,
        voice_server_id,
        voice_local_id,
    })
}

fn open_synthetic_db(path: &Path) -> Result<Connection, DbError> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA synchronous = OFF;
         PRAGMA journal_mode = MEMORY;
         BEGIN;",
    )?;
    Ok(conn)
}

fn create_contact_db(path: &Path, self_wxid: &str, group_id: &str) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE contact (
            username TEXT PRIMARY KEY,
            alias TEXT,
            nick_name TEXT,
            remark TEXT,
            head_img_md5 TEXT
        );
        CREATE TABLE stranger (
            username TEXT PRIMARY KEY,
            alias TEXT,
            nick_name TEXT,
            remark TEXT,
            head_img_md5 TEXT
        );",
    )?;
    conn.execute(
        "INSERT INTO contact VALUES (?1, 'me_alias', '我(合成账号)', '', 'aaaa1111aaaa1111aaaa1111aaaa1111')",
        [self_wxid],
    )?;
    conn.execute(
        "INSERT INTO contact VALUES ('wxid_synthetic_alice', 'alice_wx', 'Alice', '阿丽丝(备注)', 'bbbb2222bbbb2222bbbb2222bbbb2222')",
        [],
    )?;
    conn.execute(
        "INSERT INTO contact VALUES ('wxid_synthetic_bob', '', 'Bob', '', '')",
        [],
    )?;
    conn.execute(
        "INSERT INTO contact VALUES (?1, '', '研发合成测试群', '', '')",
        [group_id],
    )?;
    conn.execute(
        "INSERT INTO stranger VALUES ('wxid_synthetic_charlie', 'charlie_id', 'Charlie', '', '')",
        [],
    )?;
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn create_session_db(path: &Path, direct_id: &str, group_id: &str) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE SessionTable (
            username TEXT PRIMARY KEY,
            type INTEGER,
            unread_count INTEGER,
            summary TEXT,
            last_timestamp INTEGER,
            last_sender_display_name TEXT
        );",
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, 1, 0, '单聊最新消息', 1764317200, 'Alice')",
        [direct_id],
    )?;
    conn.execute(
        "INSERT INTO SessionTable VALUES (?1, 2, 3, '群聊最新消息', 1764317500, 'Bob')",
        [group_id],
    )?;
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn create_message_shard_0(
    path: &Path,
    self_wxid: &str,
    direct_id: &str,
    group_id: &str,
    image_md5: &str,
    file_md5: &str,
    voice_server_id: i64,
    voice_local_id: i64,
) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE Name2Id (
            id INTEGER PRIMARY KEY,
            user_name TEXT NOT NULL
        );",
    )?;
    conn.execute("INSERT INTO Name2Id (id, user_name) VALUES (1, ?1)", [self_wxid])?;
    conn.execute(
        "INSERT INTO Name2Id (id, user_name) VALUES (2, 'wxid_synthetic_alice')",
        [],
    )?;
    conn.execute(
        "INSERT INTO Name2Id (id, user_name) VALUES (3, 'wxid_synthetic_bob')",
        [],
    )?;

    let direct_table = msg_table_name_for_session(direct_id);
    let group_table = msg_table_name_for_session(group_id);
    for tbl in [&direct_table, &group_table] {
        conn.execute_batch(&format!(
            "CREATE TABLE \"{tbl}\" (
                local_id INTEGER PRIMARY KEY,
                server_id INTEGER,
                local_type INTEGER,
                real_sender_id INTEGER,
                create_time INTEGER,
                WCDB_CT_message_content INTEGER DEFAULT 0,
                message_content BLOB,
                packed_info_data BLOB
            );"
        ))?;
    }

    // 单聊消息（message_0.db）
    let img_xml = format!(r#"<msg><img md5="{image_md5}" length="4096" hdlength="512" /></msg>"#);
    let voice_xml = r#"<msg><voicemsg voicelength="3200" voiceformat="4" clientmsgid="cmsg_003" /></msg>"#;
    let file_xml = format!(
        r"<msg><appmsg><type>6</type><title>report.pdf</title><md5>{file_md5}</md5><appattach><totallen>20480</totallen><fileext>pdf</fileext></appattach></appmsg></msg>"
    );
    let quote_xml = r"<msg><appmsg><type>57</type><title>收到，明天评审</title><refermsg><type>1</type><svrid>700001</svrid><displayname>Alice</displayname><content>明早十点开会</content></refermsg></appmsg></msg>";
    let link_xml = r"<msg><appmsg><type>5</type><title>ChatFolio 架构文档</title><des>本地离线备份工具设计说明</des><url>https://example.invalid/doc</url></appmsg><appinfo><appname>技术周刊</appname></appinfo></msg>";
    let emoji_xml = r#"<msg><emoji md5="eeee4444eeee4444eeee4444eeee4444" productid="com.synthetic.pack" cdnurl="https://example.invalid/never-fetch" width="240" height="240" /></msg>"#;

    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (1, 700001, 1, 2, 1764316800, 0, ?1, NULL)"),
        ["明早十点开会"],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (2, 700002, 3, 1, 1764316850, 0, ?1, NULL)"),
        [img_xml.as_bytes()],
    )?;
    conn.execute(
        &format!(
            "INSERT INTO \"{direct_table}\" VALUES (?1, ?2, 34, 2, 1764316900, 0, ?3, NULL)"
        ),
        rusqlite::params![voice_local_id, voice_server_id, voice_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (4, 700004, 49, 1, 1764316950, 0, ?1, NULL)"),
        [file_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (5, 700005, 49, 1, 1764317000, 0, ?1, NULL)"),
        [quote_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (6, 700006, 49, 2, 1764317050, 0, ?1, NULL)"),
        [link_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (7, 700007, 47, 2, 1764317100, 0, ?1, NULL)"),
        [emoji_xml.as_bytes()],
    )?;

    // Zstd 压缩 + 多层嵌套 MergedForward
    let merged_xml = r#"<msg><appmsg><type>19</type><title>项目周会记录</title><recorditem><recordinfo><datalist><dataitem datatype="1"><sourcename>Alice</sourcename><sourcetime>10:00</sourcetime><datadesc>先同步一下解密进度</datadesc></dataitem><dataitem datatype="17"><sourcename>Bob</sourcename><sourcetime>10:02</sourcetime><datatitle>内部子转发</datatitle><recordinfo><datalist><dataitem datatype="1"><sourcename>Charlie</sourcename><sourcetime>09:50</sourcetime><datadesc>SQLCipher 4 单页校验通过</datadesc></dataitem></datalist></recordinfo></dataitem></datalist></recordinfo></recorditem></appmsg></msg>"#;
    let compressed_merged = zstd::bulk::compress(merged_xml.as_bytes(), 3)
        .map_err(|err| DbError::Zstd(err.to_string()))?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (8, 700008, 49, 2, 1764317150, 4, ?1, NULL)"),
        [compressed_merged],
    )?;

    let red_packet_xml = r"<msg><appmsg><type>2001</type><title>微信红包</title><wcpayinfo><sendertitle>恭喜发财，大吉大利</sendertitle><receivertitle>已领取</receivertitle><sceneid>1002</sceneid></wcpayinfo></appmsg></msg>";
    let transfer_xml = r"<msg><appmsg><type>2000</type><title>微信转账</title><wcpayinfo><feedesc>￥88.00</feedesc><pay_memo>午饭AA</pay_memo><paysubtype>1</paysubtype></wcpayinfo></appmsg></msg>";
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (9, 700009, 49, 2, 1764317180, 0, ?1, NULL)"),
        [red_packet_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{direct_table}\" VALUES (10, 700010, 49, 1, 1764317200, 0, ?1, NULL)"),
        [transfer_xml.as_bytes()],
    )?;

    // 群聊前半段消息（位于 message_0.db）
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (1, 800001, 1, 2, 1764317300, 0, ?1, NULL)"),
        ["wxid_synthetic_alice:\n群聊第1条消息（分片0）"],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (2, 800002, 1, 1, 1764317350, 0, ?1, NULL)"),
        ["群聊第2条自己发送的消息（分片0）"],
    )?;

    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn create_message_shard_1(
    path: &Path,
    self_wxid: &str,
    group_id: &str,
    missing_video_md5: &str,
) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE Name2Id (
            id INTEGER PRIMARY KEY,
            user_name TEXT NOT NULL
        );",
    )?;
    conn.execute("INSERT INTO Name2Id (id, user_name) VALUES (1, ?1)", [self_wxid])?;
    conn.execute(
        "INSERT INTO Name2Id (id, user_name) VALUES (2, 'wxid_synthetic_bob')",
        [],
    )?;
    conn.execute(
        "INSERT INTO Name2Id (id, user_name) VALUES (3, 'wxid_synthetic_charlie')",
        [],
    )?;

    let group_table = msg_table_name_for_session(group_id);
    conn.execute_batch(&format!(
        "CREATE TABLE \"{group_table}\" (
            local_id INTEGER PRIMARY KEY,
            server_id INTEGER,
            local_type INTEGER,
            real_sender_id INTEGER,
            create_time INTEGER,
            WCDB_CT_message_content INTEGER DEFAULT 0,
            message_content BLOB,
            packed_info_data BLOB
        );"
    ))?;

    let video_xml = format!(
        r#"<msg><videomsg md5="{missing_video_md5}" length="102400" playlength="12" cdnthumblength="2048" /></msg>"#
    );
    let call_xml = r"<VoIPBubbleMsg><msg>通话时长 01:25</msg><room_type>1</room_type></VoIPBubbleMsg>";
    let loc_xml = r#"<msg><location x="31.2304" y="121.4737" scale="15" label="上海市黄浦区" poiname="人民广场" /></msg>"#;
    let mini_xml = r"<msg><appmsg><type>33</type><title>文档协作助手</title><sourcedisplayname>协作小程序</sourcedisplayname><weappinfo><appid>wx_synthetic_app</appid><pagepath>pages/index</pagepath></weappinfo></appmsg></msg>";

    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (101, 800101, 43, 2, 1764317400, 0, ?1, NULL)"),
        [video_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (102, 800102, 50, 3, 1764317420, 0, ?1, NULL)"),
        [call_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (103, 800103, 48, 2, 1764317440, 0, ?1, NULL)"),
        [loc_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (104, 800104, 49, 3, 1764317460, 0, ?1, NULL)"),
        [mini_xml.as_bytes()],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (105, 800105, 10000, 1, 1764317480, 0, ?1, NULL)"),
        ["Charlie 加入了群聊"],
    )?;
    // 未知扩展类型 + 残缺 XML 降级验证
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (106, 800106, 9999, 2, 1764317490, 0, ?1, NULL)"),
        ["<msg><broken_xml_without_close"],
    )?;
    let zstd_group_text = zstd::bulk::compress("wxid_synthetic_bob:\nZstd压缩群消息".as_bytes(), 3)
        .map_err(|err| DbError::Zstd(err.to_string()))?;
    conn.execute(
        &format!("INSERT INTO \"{group_table}\" VALUES (107, 800107, 1, 2, 1764317500, 4, ?1, NULL)"),
        [zstd_group_text],
    )?;

    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn create_media_db(
    path: &Path,
    direct_id: &str,
    voice_local_id: i64,
    voice_server_id: i64,
) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE Name2Id (
            id INTEGER PRIMARY KEY,
            user_name TEXT NOT NULL
        );
        CREATE TABLE VoiceInfo (
            chat_name_id INTEGER,
            local_id INTEGER,
            server_id INTEGER,
            create_time INTEGER,
            voice_data BLOB
        );",
    )?;
    conn.execute("INSERT INTO Name2Id (id, user_name) VALUES (1, ?1)", [direct_id])?;
    let mut silk_bytes = b"#!SILK_V3".to_vec();
    silk_bytes.extend_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
    conn.execute(
        "INSERT INTO VoiceInfo VALUES (1, ?1, ?2, 1764316900, ?3)",
        rusqlite::params![voice_local_id, voice_server_id, silk_bytes],
    )?;
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn create_head_image_db(path: &Path, self_wxid: &str) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE head_image (
            username TEXT PRIMARY KEY,
            md5 TEXT,
            image_buffer BLOB,
            update_time INTEGER
        );",
    )?;
    let synthetic_png = b"\x89PNG\r\n\x1a\nSYNTHETIC_AVATAR";
    conn.execute(
        "INSERT INTO head_image VALUES ('wxid_synthetic_alice', 'bbbb2222bbbb2222bbbb2222bbbb2222', ?1, 1764316800)",
        [synthetic_png.as_slice()],
    )?;
    conn.execute(
        "INSERT INTO head_image VALUES (?1, 'aaaa1111aaaa1111aaaa1111aaaa1111', ?2, 1764316800)",
        rusqlite::params![self_wxid, synthetic_png.as_slice()],
    )?;
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

fn create_hardlink_db(
    path: &Path,
    existing_image_md5: &str,
    missing_video_md5: &str,
    existing_file_md5: &str,
) -> Result<(), DbError> {
    let conn = open_synthetic_db(path)?;
    conn.execute_batch(
        "CREATE TABLE dir2id (
            id INTEGER PRIMARY KEY,
            username TEXT NOT NULL
        );
        CREATE TABLE image_hardlink_info_v4 (
            md5 TEXT,
            file_name TEXT,
            file_size INTEGER,
            dir1 INTEGER,
            dir2 INTEGER
        );
        CREATE TABLE video_hardlink_info_v4 (
            md5 TEXT,
            file_name TEXT,
            file_size INTEGER,
            dir1 INTEGER,
            dir2 INTEGER
        );
        CREATE TABLE file_hardlink_info_v4 (
            md5 TEXT,
            file_name TEXT,
            file_size INTEGER,
            dir1 INTEGER,
            dir2 INTEGER
        );",
    )?;

    conn.execute(
        "INSERT INTO dir2id VALUES (1, 'msg\\attach\\2026-11')",
        [],
    )?;
    conn.execute(
        "INSERT INTO dir2id VALUES (2, 'msg\\video\\2026-11')",
        [],
    )?;
    conn.execute(
        "INSERT INTO dir2id VALUES (3, 'msg\\file\\2026-11')",
        [],
    )?;

    conn.execute(
        "INSERT INTO image_hardlink_info_v4 VALUES (?1, 'synthetic_img.dat', 20, NULL, 1)",
        [existing_image_md5],
    )?;
    conn.execute(
        "INSERT INTO video_hardlink_info_v4 VALUES (?1, 'missing_clip.mp4', 102400, NULL, 2)",
        [missing_video_md5],
    )?;
    conn.execute(
        "INSERT INTO file_hardlink_info_v4 VALUES (?1, 'report.pdf', 20480, NULL, 3)",
        [existing_file_md5],
    )?;

    conn.execute_batch("COMMIT;")?;
    Ok(())
}
