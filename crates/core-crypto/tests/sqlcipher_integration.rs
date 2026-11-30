//! `SQLCipher` 4 加密库解密、`-wal` 帧合并、`KeySet` 解析与 `rayon` 增量并行管线集成测试。

use std::fs;
use std::path::Path;

use chatfolio_core_crypto::test_support::{
    SyntheticWalFrame, build_encrypted_wal, build_encrypted_wal_with_raw_enc_key,
    build_plaintext_sqlite_with_reserve, encrypt_sqlite_bytes,
    encrypt_sqlite_bytes_with_raw_enc_key, write_synthetic_encrypted_db,
    write_synthetic_raw_key_encrypted_db,
};
use chatfolio_core_crypto::{
    CryptoError, DecryptAccountOptions, DecryptManifest, KeyHex, KeyMode, KeySet, KeyVerifyStatus,
    OfflineV2MediaKey, ResolvedKeyMode, SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC,
    SyncDbChangeReason, decrypt_account, decrypt_database, inspect_account_sync_diff,
    verify_decrypted_sqlite_smoke, verify_first_page, verify_first_page_file,
    verify_first_page_file_with_mode, verify_first_page_with_mode, wal_path_for,
};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MASTER_HEX: &str = "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
const ALT_HEX: &str = "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";
const WRONG_HEX: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const V2_AES_HEX: &str = "0102030405060708090a0b0c0d0e0f10";

#[test]
fn key_hex_sha256_fingerprint_and_redaction() -> TestResult {
    let key = KeyHex::from_hex(&format!("  {}  ", MASTER_HEX.to_ascii_uppercase()))?;
    let expected_digest = Sha256::digest(key.as_bytes());
    let expected_tag = format!(
        "fp:{:02x}{:02x}{:02x}{:02x}",
        expected_digest[0], expected_digest[1], expected_digest[2], expected_digest[3]
    );
    assert_eq!(key.redacted_tag(), expected_tag);
    assert_eq!(&*key.to_hex_zeroizing(), MASTER_HEX);

    let dbg = format!("{key:?}");
    let disp = format!("{key}");
    assert!(!dbg.contains("001122334455"));
    assert!(!disp.contains("89abcdef"));
    assert!(dbg.contains(&expected_tag));
    assert!(disp.contains(&expected_tag));

    assert!(matches!(
        KeyHex::from_hex("abcd"),
        Err(CryptoError::InvalidKeyLength {
            expected: 32,
            actual: 2
        })
    ));
    assert!(matches!(
        KeyHex::from_hex("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        Err(CryptoError::HexError(_))
    ));
    Ok(())
}

#[test]
fn offline_v2_media_key_sha256_and_redaction() -> TestResult {
    let v2 = OfflineV2MediaKey::from_aes_hex_and_xor(V2_AES_HEX, 0x37)?;
    assert_eq!(v2.xor_key(), 0x37);

    let mut hasher = Sha256::new();
    hasher.update(v2.aes_key());
    hasher.update([0x37_u8]);
    let digest = hasher.finalize();
    let expected_tag = format!(
        "fp:{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    assert_eq!(v2.redacted_tag(), expected_tag);

    let dbg = format!("{v2:?}");
    let disp = format!("{v2}");
    assert!(!dbg.contains("01020304"));
    assert!(!disp.contains("0d0e0f10"));
    assert!(!dbg.contains("55"));
    assert!(dbg.contains(&expected_tag));
    Ok(())
}

#[test]
fn key_set_json_roundtrip_normalization_and_resolution_order() -> TestResult {
    let json_with_alias = format!(
        r#"{{
            "key_hex": "{MASTER_HEX}",
            "db_keys": {{
                ".\\Message\\Message_0.db": "{ALT_HEX}",
                "hardlink.db": "{WRONG_HEX}"
            }},
            "v2_media_key": {{
                "aes_key_hex": "{V2_AES_HEX}",
                "xor_key": 55
            }}
        }}"#
    );

    let parsed = KeySet::from_json_str(&json_with_alias)?;
    let master = KeyHex::from_hex(MASTER_HEX)?;
    let alt = KeyHex::from_hex(ALT_HEX)?;
    let wrong = KeyHex::from_hex(WRONG_HEX)?;

    // 1. 归一化精确相对路径匹配
    assert_eq!(
        parsed.resolve_for_db("/message\\message_0.db"),
        Some(&alt)
    );
    // 2. 仅文件名匹配
    assert_eq!(
        parsed.resolve_for_db("hardlink/hardlink.db"),
        Some(&wrong)
    );
    // 3. 未命中回退 master_key
    assert_eq!(
        parsed.resolve_for_db("contact/contact.db"),
        Some(&master)
    );

    let dbg = format!("{parsed:?}");
    assert!(!dbg.contains("00112233"));
    assert!(!dbg.contains("ffeeddcc"));
    assert!(!dbg.contains("01020304"));
    assert!(dbg.contains("message/message_0.db"));

    let exported = parsed.to_json_zeroizing()?;
    let reparsed = KeySet::from_json_str(&exported)?;
    assert_eq!(parsed, reparsed);
    Ok(())
}

#[test]
fn first_page_verification_and_multipage_roundtrip() -> TestResult {
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let wrong_key = KeyHex::from_hex(WRONG_HEX)?;
    let salt = [0x12_u8; 16];

    let mut stmts = vec!["CREATE TABLE messages (id INTEGER PRIMARY KEY, body TEXT NOT NULL);"];
    let mut inserts = Vec::new();
    for i in 0..120 {
        inserts.push(format!(
            "INSERT INTO messages (id, body) VALUES ({i}, 'hello chatfolio message payload #{i:04} padding_0123456789abcdef');"
        ));
    }
    for sql in &inserts {
        stmts.push(sql.as_str());
    }

    let src_db = tmp.path().join("src").join("message_0.db");
    let plain_bytes = write_synthetic_encrypted_db(tmp.path(), &src_db, &key, salt, &stmts)?;
    assert!(
        plain_bytes.len() >= SQLCIPHER4_PAGE_SIZE * 3,
        "预期多页测试样本至少包含 3 页，实际 {} 字节",
        plain_bytes.len()
    );

    // 首页内存与文件校验
    let enc_bytes = fs::read(&src_db)?;
    assert_eq!(verify_first_page(&key, &enc_bytes)?, KeyVerifyStatus::Verified);
    assert_eq!(
        verify_first_page(&wrong_key, &enc_bytes)?,
        KeyVerifyStatus::Rejected
    );
    assert_eq!(
        verify_first_page_file(&key, &src_db)?,
        KeyVerifyStatus::Verified
    );
    assert_eq!(
        verify_first_page_file(&wrong_key, &src_db)?,
        KeyVerifyStatus::Rejected
    );
    assert_eq!(
        verify_first_page(&key, &enc_bytes[..100]),
        Err(CryptoError::InvalidPageLayout { actual_bytes: 100 })
    );

    // 解密并校验明文库
    let dst_db = tmp.path().join("out").join("message_0.db");
    let decrypt_stats = decrypt_database(&src_db, &dst_db, &key)?;
    assert!(decrypt_stats.page_count >= 3);
    assert_eq!(decrypt_stats.wal_frames_applied, 0);

    let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let count: i64 = conn.query_row("SELECT count(*) FROM messages;", [], |r| r.get(0))?;
    assert_eq!(count, 120);

    // 错误密钥不得产生残缺目标库
    let bad_dst = tmp.path().join("out").join("bad.db");
    let err = decrypt_database(&src_db, &bad_dst, &wrong_key);
    assert_eq!(err, Err(CryptoError::HmacMismatch));
    assert!(!bad_dst.exists());
    Ok(())
}

#[test]
fn wal_mode_header_bytes_18_19_with_readonly_smoke_check() -> TestResult {
    // 实测真实微信 SQLite 头 byte 18/19 = 2 (WAL 模式) 且 byte 20 = 80 时，
    // rusqlite SQLITE_OPEN_READ_ONLY 打开与 PRAGMA quick_check 是否通过。
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let salt = [0x44_u8; 16];

    let mut plain = build_plaintext_sqlite_with_reserve(
        tmp.path(),
        "wal_hdr.sqlite",
        &[
            "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);",
            "INSERT INTO t VALUES (1, 'wal-header-mode');",
        ],
    )?;
    plain[18] = 2;
    plain[19] = 2;

    let encrypted = encrypt_sqlite_bytes(&plain, &key, salt)?;
    let src_db = tmp.path().join("wal_hdr.db");
    fs::write(&src_db, encrypted)?;

    let dst_db = tmp.path().join("wal_hdr_dec.db");
    decrypt_database(&src_db, &dst_db, &key)?;
    verify_decrypted_sqlite_smoke(&dst_db, "wal_hdr.db")?;

    let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let val: String = conn.query_row("SELECT v FROM t WHERE id = 1;", [], |r| r.get(0))?;
    assert_eq!(val, "wal-header-mode");
    Ok(())
}

#[test]
fn wal_merge_committed_vs_uncommitted_half_frame_and_bad_hmac() -> TestResult {
    for big_endian in [false, true] {
        let tmp = TempDir::new()?;
        let key = KeyHex::from_hex(MASTER_HEX)?;
        let salt = [0x7a_u8; 16];

        // 基线库：仅含 1 条记录
        let base_plain = build_plaintext_sqlite_with_reserve(
            tmp.path(),
            "base.sqlite",
            &[
                "CREATE TABLE chat (id INTEGER PRIMARY KEY, msg TEXT);",
                "INSERT INTO chat VALUES (1, 'old-msg');",
            ],
        )?;
        let base_enc = encrypt_sqlite_bytes(&base_plain, &key, salt)?;
        let src_db = tmp.path().join("chat.db");
        fs::write(&src_db, base_enc)?;

        // 更新后库：含第 2 条记录（用于生成合法 WAL 帧明文页）
        let updated_plain = build_plaintext_sqlite_with_reserve(
            tmp.path(),
            "updated.sqlite",
            &[
                "CREATE TABLE chat (id INTEGER PRIMARY KEY, msg TEXT);",
                "INSERT INTO chat VALUES (1, 'old-msg');",
                "INSERT INTO chat VALUES (2, 'new-wal-msg');",
            ],
        )?;
        let total_pages = u32::try_from(updated_plain.len() / SQLCIPHER4_PAGE_SIZE)?;
        let mut frames = Vec::new();
        for p in 1..=total_pages {
            let start = usize::try_from(p - 1)? * SQLCIPHER4_PAGE_SIZE;
            let end = start + SQLCIPHER4_PAGE_SIZE;
            let db_size = if p == total_pages { total_pages } else { 0 };
            frames.push(SyntheticWalFrame {
                pgno: p,
                db_size,
                plain_page: updated_plain[start..end].to_vec(),
            });
        }

        // 追加未提交帧（db_size = 0，哪怕修改页 1 也不应生效）+ 半帧尾巴
        let mut bogus_page = vec![0xaa_u8; SQLCIPHER4_PAGE_SIZE];
        bogus_page[..16].copy_from_slice(SQLITE_HEADER_MAGIC);
        frames.push(SyntheticWalFrame {
            pgno: 1,
            db_size: 0,
            plain_page: bogus_page,
        });

        let mut wal_bytes = build_encrypted_wal(&key, &salt, (11, 22), 1, big_endian, &frames)?;
        // 截断最后 100 字节制造半帧
        wal_bytes.truncate(wal_bytes.len() - 100);
        fs::write(wal_path_for(&src_db), &wal_bytes)?;

        let dst_db = tmp.path().join("out_chat.db");
        let stats = decrypt_database(&src_db, &dst_db, &key)?;
        assert_eq!(stats.wal_frames_applied, usize::try_from(total_pages)?);

        {
            let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let count: i64 = conn.query_row("SELECT count(*) FROM chat;", [], |r| r.get(0))?;
            assert_eq!(count, 2);
            let msg2: String =
                conn.query_row("SELECT msg FROM chat WHERE id = 2;", [], |r| r.get(0))?;
            assert_eq!(msg2, "new-wal-msg");
        }

        // 破坏尾部 WAL 校验和：该帧视作未提交/撕裂写截断（applied=0 -> 回退到基线 1 条）
        let valid_only_frames = &frames[..usize::try_from(total_pages)?];
        let mut corrupt_wal =
            build_encrypted_wal(&key, &salt, (11, 22), 2, big_endian, valid_only_frames)?;
        let last_idx = corrupt_wal.len() - 1;
        corrupt_wal[last_idx] ^= 0xff;
        fs::write(wal_path_for(&src_db), &corrupt_wal)?;
        let stats_torn = decrypt_database(&src_db, &dst_db, &key)?;
        assert_eq!(stats_torn.wal_frames_applied, 0);
    }
    Ok(())
}

#[test]
fn wal_db_size_shrink_truncates_and_invalid_wal_header_errors() -> TestResult {
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let salt = [0x55_u8; 16];

    // 构造至少 3 页的主库
    let mut stmts = vec!["CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);"];
    let mut rows = Vec::new();
    for i in 0..80 {
        rows.push(format!(
            "INSERT INTO items VALUES ({i}, 'payload_{i:04}_0123456789abcdef0123456789abcdef');"
        ));
    }
    for r in &rows {
        stmts.push(r.as_str());
    }
    let src_db = tmp.path().join("shrink.db");
    write_synthetic_encrypted_db(tmp.path(), &src_db, &key, salt, &stmts)?;
    assert!(fs::metadata(&src_db)?.len() >= u64::try_from(SQLCIPHER4_PAGE_SIZE * 3)?);

    // 构造 2 页的小库，并用 WAL 提交 db_size = 2，验证最终临时库被截断为 2 页
    let small_plain = build_plaintext_sqlite_with_reserve(
        tmp.path(),
        "small.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);",
            "INSERT INTO items VALUES (1, 'shrunk');",
        ],
    )?;
    assert_eq!(small_plain.len(), SQLCIPHER4_PAGE_SIZE * 2);
    let wal_frames = vec![
        SyntheticWalFrame {
            pgno: 1,
            db_size: 0,
            plain_page: small_plain[..SQLCIPHER4_PAGE_SIZE].to_vec(),
        },
        SyntheticWalFrame {
            pgno: 2,
            db_size: 2,
            plain_page: small_plain[SQLCIPHER4_PAGE_SIZE..SQLCIPHER4_PAGE_SIZE * 2].to_vec(),
        },
    ];
    let wal_bytes = build_encrypted_wal(&key, &salt, (1, 2), 1, false, &wal_frames)?;
    fs::write(wal_path_for(&src_db), wal_bytes)?;

    let dst_db = tmp.path().join("shrunk_out.db");
    let decrypt_stats = decrypt_database(&src_db, &dst_db, &key)?;
    assert_eq!(decrypt_stats.wal_frames_applied, 2);
    assert_eq!(
        fs::metadata(&dst_db)?.len(),
        u64::try_from(SQLCIPHER4_PAGE_SIZE * 2)?
    );
    let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let body: String = conn.query_row("SELECT body FROM items WHERE id = 1;", [], |r| r.get(0))?;
    assert_eq!(body, "shrunk");
    drop(conn);

    // 非法 WAL 魔数应显式返回 InvalidWal
    fs::write(wal_path_for(&src_db), vec![0x00_u8; 32])?;
    let err = decrypt_database(&src_db, &dst_db, &key);
    assert!(matches!(err, Err(CryptoError::InvalidWal(_))));
    Ok(())
}

#[test]
fn missing_key_in_keyset_returns_explicit_error() -> TestResult {
    let tmp = TempDir::new()?;
    let db_storage = tmp.path().join("db_storage");
    let workspace = tmp.path().join("ws");
    let key = KeyHex::from_hex(MASTER_HEX)?;
    write_synthetic_encrypted_db(
        tmp.path(),
        &db_storage.join("contact/contact.db"),
        &key,
        [1_u8; 16],
        &["CREATE TABLE c (id INTEGER PRIMARY KEY);"],
    )?;

    let empty_key_set = KeySet::new();
    let opts = DecryptAccountOptions::for_workspace(&db_storage, &workspace, "wxid_empty");
    let err = decrypt_account(&opts, &empty_key_set);
    assert_eq!(
        err,
        Err(CryptoError::MissingKey {
            rel_path: "contact/contact.db".to_owned()
        })
    );
    Ok(())
}

#[test]
fn wal_committed_frame_hmac_mismatch_preserves_previous_decrypted_db() -> TestResult {
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let wrong_key = KeyHex::from_hex(WRONG_HEX)?;
    let salt = [0x33_u8; 16];

    let src_db = tmp.path().join("msg.db");
    let plain = write_synthetic_encrypted_db(
        tmp.path(),
        &src_db,
        &key,
        salt,
        &[
            "CREATE TABLE t (id INTEGER PRIMARY KEY);",
            "INSERT INTO t VALUES (1);",
        ],
    )?;

    let dst_db = tmp.path().join("out_msg.db");
    decrypt_database(&src_db, &dst_db, &key)?;
    let original_good_bytes = fs::read(&dst_db)?;

    // 用错误密钥加密一个“WAL 校验和合法、已提交（db_size=2），但 SQLCipher HMAC 与主库密钥不匹配”的帧
    let bad_wal = build_encrypted_wal(
        &wrong_key,
        &salt,
        (9, 10),
        1,
        false,
        &[SyntheticWalFrame {
            pgno: 2,
            db_size: 2,
            plain_page: plain[SQLCIPHER4_PAGE_SIZE..SQLCIPHER4_PAGE_SIZE * 2].to_vec(),
        }],
    )?;
    fs::write(wal_path_for(&src_db), bad_wal)?;

    let err = decrypt_database(&src_db, &dst_db, &key);
    assert_eq!(
        err,
        Err(CryptoError::WalFrameHmacMismatch {
            frame_no: 1,
            page_no: 2
        })
    );
    // 原有可用明文库不得被覆盖破坏
    assert_eq!(fs::read(&dst_db)?, original_good_bytes);
    Ok(())
}

#[test]
fn parallel_account_decrypt_incremental_skip_and_per_db_keys() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;
    let db_storage = tmp.path().join("xwechat_files").join("wxid_test").join("db_storage");
    let workspace = tmp.path().join("workspace");

    let master_key = KeyHex::from_hex(MASTER_HEX)?;
    let msg_key = KeyHex::from_hex(ALT_HEX)?;

    let rel_dbs = [
        ("contact/contact.db", &master_key, 1_u8, "contact"),
        ("session/session.db", &master_key, 2_u8, "session"),
        ("message/message_0.db", &msg_key, 3_u8, "message"),
        ("media/media_0.db", &master_key, 4_u8, "media"),
        ("head_image/head_image.db", &master_key, 5_u8, "head_image"),
        ("hardlink/hardlink.db", &master_key, 6_u8, "hardlink"),
    ];

    for (rel, key, salt_byte, tag) in rel_dbs {
        let dest = db_storage.join(rel);
        let stmt1 = "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);";
        let stmt2 = format!("INSERT INTO items VALUES (1, '{tag}_v1');");
        write_synthetic_encrypted_db(&scratch, &dest, key, [salt_byte; 16], &[stmt1, &stmt2])?;
    }

    let mut key_set = KeySet::with_master_key(master_key.clone());
    key_set.insert_db_key("message/message_0.db", msg_key.clone());

    let opts = DecryptAccountOptions::for_workspace(&db_storage, &workspace, "wxid_test");

    // 首次全量并行解密
    let first = decrypt_account(&opts, &key_set)?;
    assert_eq!(first.total_found, 6);
    assert_eq!(first.decrypted, 6);
    assert_eq!(first.skipped, 0);
    assert!(opts.manifest_path().exists());

    // 校验所有目标明文库均可只读查询
    for (rel, _, _, tag) in rel_dbs {
        let out_path = opts.target_db_dir().join(rel);
        assert!(out_path.exists());
        let label = query_first_label(&out_path)?;
        assert_eq!(label, format!("{tag}_v1"));
    }

    // 二次运行：无变更全部增量跳过
    let second = decrypt_account(&opts, &key_set)?;
    assert_eq!(second.total_found, 6);
    assert_eq!(second.decrypted, 0);
    assert_eq!(second.skipped, 6);

    // 仅给 message/message_0.db 追加 -wal：应只重解 message/message_0.db
    let updated_msg = build_plaintext_sqlite_with_reserve(
        &scratch,
        "msg_wal.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'message_v2_wal');",
        ],
    )?;
    let total_pages = u32::try_from(updated_msg.len() / SQLCIPHER4_PAGE_SIZE)?;
    let wal_frames: Vec<SyntheticWalFrame> = (1..=total_pages)
        .map(|p| {
            let start = usize::try_from(p - 1).unwrap_or(0) * SQLCIPHER4_PAGE_SIZE;
            SyntheticWalFrame {
                pgno: p,
                db_size: if p == total_pages { total_pages } else { 0 },
                plain_page: updated_msg[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
            }
        })
        .collect();
    let wal_bytes = build_encrypted_wal(&msg_key, &[3_u8; 16], (77, 88), 1, false, &wal_frames)?;
    fs::write(wal_path_for(&db_storage.join("message/message_0.db")), wal_bytes)?;

    let third = decrypt_account(&opts, &key_set)?;
    assert_eq!(third.total_found, 6);
    assert_eq!(third.decrypted, 1);
    assert_eq!(third.skipped, 5);
    assert_eq!(
        query_first_label(&opts.target_db_dir().join("message/message_0.db"))?,
        "message_v2_wal"
    );

    // 删除一个已解密的目标库：应自动识别目标失效并仅重解缺失库
    fs::remove_file(opts.target_db_dir().join("contact/contact.db"))?;
    let fourth = decrypt_account(&opts, &key_set)?;
    assert_eq!(fourth.total_found, 6);
    assert_eq!(fourth.decrypted, 1);
    assert_eq!(fourth.skipped, 5);
    assert_eq!(
        query_first_label(&opts.target_db_dir().join("contact/contact.db"))?,
        "contact_v1"
    );

    Ok(())
}

#[test]
fn concurrent_decrypt_same_target_uses_exclusive_temp_files_without_corruption() -> TestResult {
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let salt = [0x61_u8; 16];

    let src_db = tmp.path().join("shared.db");
    write_synthetic_encrypted_db(
        tmp.path(),
        &src_db,
        &key,
        salt,
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'concurrent_ok');",
        ],
    )?;

    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir)?;
    let dst_db = out_dir.join("shared.db");

    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..6 {
            handles.push(scope.spawn(|| decrypt_database(&src_db, &dst_db, &key)));
        }
        for handle in handles {
            let Ok(res) = handle.join() else {
                panic!("concurrent decrypt worker panicked");
            };
            if let Err(err) = res {
                panic!("concurrent decrypt failed: {err}");
            }
        }
    });

    verify_decrypted_sqlite_smoke(&dst_db, "shared.db")?;
    assert_eq!(query_first_label(&dst_db)?, "concurrent_ok");

    let leftover_tmp: Vec<_> = fs::read_dir(&out_dir)?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        })
        .collect();
    assert!(leftover_tmp.is_empty(), "不应遗留临时文件: {leftover_tmp:?}");
    Ok(())
}

#[test]
fn wal_multi_commit_overwrite_same_page_uses_single_pass_validated_bytes() -> TestResult {
    let tmp = TempDir::new()?;
    let key = KeyHex::from_hex(MASTER_HEX)?;
    let salt = [0x68_u8; 16];

    let src_db = tmp.path().join("multi_tx.db");
    write_synthetic_encrypted_db(
        tmp.path(),
        &src_db,
        &key,
        salt,
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'tx0');",
        ],
    )?;

    let tx1_plain = build_plaintext_sqlite_with_reserve(
        tmp.path(),
        "tx1.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'tx1');",
        ],
    )?;
    let tx2_plain = build_plaintext_sqlite_with_reserve(
        tmp.path(),
        "tx2.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'tx2_final');",
        ],
    )?;

    let pages1 = u32::try_from(tx1_plain.len() / SQLCIPHER4_PAGE_SIZE)?;
    let pages2 = u32::try_from(tx2_plain.len() / SQLCIPHER4_PAGE_SIZE)?;
    let mut frames = Vec::new();
    for p in 1..=pages1 {
        let start = usize::try_from(p - 1)? * SQLCIPHER4_PAGE_SIZE;
        frames.push(SyntheticWalFrame {
            pgno: p,
            db_size: if p == pages1 { pages1 } else { 0 },
            plain_page: tx1_plain[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
        });
    }
    for p in 1..=pages2 {
        let start = usize::try_from(p - 1)? * SQLCIPHER4_PAGE_SIZE;
        frames.push(SyntheticWalFrame {
            pgno: p,
            db_size: if p == pages2 { pages2 } else { 0 },
            plain_page: tx2_plain[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
        });
    }
    // 尾部追加一条未提交帧，不应被应用
    frames.push(SyntheticWalFrame {
        pgno: 2,
        db_size: 0,
        plain_page: vec![0xCD_u8; SQLCIPHER4_PAGE_SIZE],
    });

    let wal_bytes = build_encrypted_wal(&key, &salt, (3, 4), 1, false, &frames)?;
    fs::write(wal_path_for(&src_db), wal_bytes)?;

    let dst_db = tmp.path().join("multi_tx_out.db");
    let stats = decrypt_database(&src_db, &dst_db, &key)?;
    assert_eq!(stats.wal_frames_applied, usize::try_from(pages1 + pages2)?);
    assert_eq!(query_first_label(&dst_db)?, "tx2_final");
    Ok(())
}

fn query_first_label(db_path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let label: String = conn.query_row("SELECT label FROM items WHERE id = 1;", [], |r| r.get(0))?;
    Ok(label)
}

#[test]
fn raw_enc_key_direct_decrypt_with_wal_and_strict_mode_isolation() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;

    let raw_key_auto = KeyHex::from_hex(MASTER_HEX)?;
    let raw_key_explicit = KeyHex::from_raw_enc_hex(MASTER_HEX)?;
    let pass_key_only = KeyHex::from_passphrase_hex(MASTER_HEX)?;
    let salt = [0x88_u8; 16];

    let src_raw_db = tmp.path().join("raw_v42.db");
    write_synthetic_raw_key_encrypted_db(
        &scratch,
        &src_raw_db,
        &raw_key_explicit,
        salt,
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'raw_base');",
        ],
    )?;

    // 验证首页双模式判定：RawEncKey 与 Auto 均命中 RawEncKey，Passphrase 严格拒绝
    assert_eq!(
        verify_first_page_file_with_mode(&raw_key_explicit, &src_raw_db)?,
        Some(ResolvedKeyMode::RawEncKey)
    );
    assert_eq!(
        verify_first_page_file_with_mode(&raw_key_auto, &src_raw_db)?,
        Some(ResolvedKeyMode::RawEncKey)
    );
    assert_eq!(
        verify_first_page_file(&pass_key_only, &src_raw_db)?,
        KeyVerifyStatus::Rejected
    );

    // 构造同样用 raw_enc_key 加密的 -wal 帧
    let updated_plain = build_plaintext_sqlite_with_reserve(
        &scratch,
        "raw_updated.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'raw_wal_merged');",
        ],
    )?;
    let total_pages = u32::try_from(updated_plain.len() / SQLCIPHER4_PAGE_SIZE)?;
    let frames: Vec<SyntheticWalFrame> = (1..=total_pages)
        .map(|p| {
            let start = usize::try_from(p - 1).unwrap_or(0) * SQLCIPHER4_PAGE_SIZE;
            SyntheticWalFrame {
                pgno: p,
                db_size: if p == total_pages { total_pages } else { 0 },
                plain_page: updated_plain[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
            }
        })
        .collect();
    let wal_bytes =
        build_encrypted_wal_with_raw_enc_key(&raw_key_explicit, &salt, (21, 22), 1, false, &frames)?;
    fs::write(wal_path_for(&src_raw_db), wal_bytes)?;

    // 显式 RawEncKey 与 Auto 模式均应完整解密主库并合并 WAL
    let dst_explicit = tmp.path().join("out_explicit.db");
    let stats = decrypt_database(&src_raw_db, &dst_explicit, &raw_key_explicit)?;
    assert_eq!(stats.wal_frames_applied, usize::try_from(total_pages)?);
    assert_eq!(query_first_label(&dst_explicit)?, "raw_wal_merged");

    let dst_auto = tmp.path().join("out_auto.db");
    let stats_auto = decrypt_database(&src_raw_db, &dst_auto, &raw_key_auto)?;
    assert_eq!(stats_auto.wal_frames_applied, usize::try_from(total_pages)?);
    assert_eq!(query_first_label(&dst_auto)?, "raw_wal_merged");

    // Passphrase 显式模式绝不可误解 raw_enc_key 库，也不得产出残缺文件
    let dst_bad = tmp.path().join("out_bad.db");
    assert_eq!(
        decrypt_database(&src_raw_db, &dst_bad, &pass_key_only),
        Err(CryptoError::HmacMismatch)
    );
    assert!(!dst_bad.exists());

    // 反向隔离：传统 Passphrase 加密库，RawEncKey 显式模式必须拒绝，Auto 模式应回退 Passphrase 成功
    let src_pass_db = tmp.path().join("pass_v40.db");
    let pass_plain = build_plaintext_sqlite_with_reserve(
        &scratch,
        "pass.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'passphrase_ok');",
        ],
    )?;
    let pass_enc = encrypt_sqlite_bytes(&pass_plain, &pass_key_only, [0x19_u8; 16])?;
    fs::write(&src_pass_db, pass_enc)?;
    let pass_p0 = fs::read(&src_pass_db)?;
    assert_eq!(
        verify_first_page_with_mode(&raw_key_explicit, &pass_p0)?,
        None
    );
    assert_eq!(
        verify_first_page_with_mode(&raw_key_auto, &pass_p0)?,
        Some(ResolvedKeyMode::Passphrase)
    );
    let dst_pass = tmp.path().join("out_pass.db");
    decrypt_database(&src_pass_db, &dst_pass, &raw_key_auto)?;
    assert_eq!(query_first_label(&dst_pass)?, "passphrase_ok");
    Ok(())
}

#[test]
fn key_set_mixed_modes_json_roundtrip_and_parallel_decrypt() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;
    let db_storage = tmp.path().join("db_storage");
    let workspace = tmp.path().join("workspace");

    let master_pass = KeyHex::from_passphrase_hex(MASTER_HEX)?;
    let per_db_raw = KeyHex::from_raw_enc_hex(ALT_HEX)?;

    write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("contact/contact.db"),
        &master_pass,
        [0x11_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'contact_pass');",
        ],
    )?;
    write_synthetic_raw_key_encrypted_db(
        &scratch,
        &db_storage.join("message/message_0.db"),
        &per_db_raw,
        [0x22_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'message_raw_v42');",
        ],
    )?;

    let mut key_set = KeySet::with_master_key(master_pass);
    key_set.insert_db_key("message/message_0.db", per_db_raw);

    let json = key_set.to_json_zeroizing()?;
    assert!(json.contains("\"master_key_mode\": \"passphrase\""));
    assert!(json.contains("\"raw_enc_key\""));

    let reparsed = KeySet::from_json_str(&json)?;
    assert!(!format!("{reparsed:?}").contains(&MASTER_HEX[..16]));
    assert_eq!(reparsed, key_set);
    assert_eq!(
        reparsed.master_key.as_ref().map(KeyHex::mode),
        Some(KeyMode::Passphrase)
    );
    assert_eq!(
        reparsed
            .resolve_for_db("message/message_0.db")
            .map(KeyHex::mode),
        Some(KeyMode::RawEncKey)
    );

    // 并行增量解密混合模式账号
    let opts = DecryptAccountOptions::for_workspace(&db_storage, &workspace, "mixed_acc");
    let summary = decrypt_account(&opts, &reparsed)?;
    assert_eq!(summary.total_found, 2);
    assert_eq!(summary.decrypted, 2);
    assert_eq!(
        query_first_label(&opts.target_db_dir().join("contact/contact.db"))?,
        "contact_pass"
    );
    assert_eq!(
        query_first_label(&opts.target_db_dir().join("message/message_0.db"))?,
        "message_raw_v42"
    );

    // 验证 encrypt_sqlite_bytes_with_raw_enc_key 对齐检查
    assert!(encrypt_sqlite_bytes_with_raw_enc_key(&[0_u8; 512], &KeyHex::from_raw_enc_hex(ALT_HEX)?, [0_u8; 16]).is_err());
    Ok(())
}

#[test]
fn smoke_check_handles_proprietary_fts5_tokenizer_while_checking_real_tables() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;

    let plain_path = scratch.join("fts_plain.sqlite");
    let _initial = build_plaintext_sqlite_with_reserve(
        &scratch,
        "fts_plain.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'fts_neighbor_ok');",
        ],
    )?;

    {
        let conn = Connection::open(&plain_path)?;
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('table', 'fts_v', 'fts_v', 0, 'CREATE VIRTUAL TABLE fts_v USING fts5(body, tokenize=MMFtsTokenizer)');
             PRAGMA writable_schema = OFF;",
        )?;
    }

    let updated_plain = fs::read(&plain_path)?;
    let raw_key = KeyHex::from_raw_enc_hex(MASTER_HEX)?;
    let enc_bytes = encrypt_sqlite_bytes_with_raw_enc_key(&updated_plain, &raw_key, [0x77_u8; 16])?;
    let src_db = tmp.path().join("contact_fts.db");
    fs::write(&src_db, enc_bytes)?;

    let dst_db = tmp.path().join("out_fts.db");
    let stats = decrypt_database(&src_db, &dst_db, &raw_key)?;
    assert!(stats.page_count >= 2);
    assert_eq!(query_first_label(&dst_db)?, "fts_neighbor_ok");
    Ok(())
}

#[test]
fn smoke_fallback_rejects_orphan_pages_in_proprietary_fts_db() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;

    let plain_path = scratch.join("fts_orphan.sqlite");
    let _initial = build_plaintext_sqlite_with_reserve(
        &scratch,
        "fts_orphan.sqlite",
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'fts_neighbor_ok');",
            "CREATE TABLE junk (payload BLOB);",
            "INSERT INTO junk VALUES (randomblob(3000)), (randomblob(3000)), (randomblob(3000)), (randomblob(3000));",
        ],
    )?;

    {
        let conn = Connection::open(&plain_path)?;
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             DELETE FROM sqlite_master WHERE name = 'junk';
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('table', 'fts_v', 'fts_v', 0, 'CREATE VIRTUAL TABLE fts_v USING fts5(body, tokenize=MMFtsTokenizer)');
             PRAGMA writable_schema = OFF;",
        )?;
    }

    let updated_plain = fs::read(&plain_path)?;
    let raw_key = KeyHex::from_raw_enc_hex(MASTER_HEX)?;
    let enc_bytes = encrypt_sqlite_bytes_with_raw_enc_key(&updated_plain, &raw_key, [0x78_u8; 16])?;
    let src_db = tmp.path().join("orphan_fts.db");
    fs::write(&src_db, enc_bytes)?;

    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir)?;
    let dst_db = out_dir.join("out_orphan_fts.db");
    let err = decrypt_database(&src_db, &dst_db, &raw_key)
        .err()
        .ok_or("orphan pages in FTS db must be rejected by quick_check fallback")?;
    assert!(
        matches!(err, CryptoError::QuickCheckFailed { .. }),
        "unexpected error variant: {err:?}"
    );
    assert!(!dst_db.exists());

    let leftover_smoke = fs::read_dir(&out_dir)?.any(|entry| {
        entry
            .ok()
            .and_then(|e| e.file_name().to_str().map(|s| s.contains(".smoke.")))
            .unwrap_or(false)
    });
    assert!(!leftover_smoke);
    Ok(())
}

#[test]
fn sync_diff_preview_covers_all_reasons_and_readonly_behavior() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;
    let db_storage = tmp
        .path()
        .join("xwechat_files")
        .join("wxid_synthetic_sync")
        .join("db_storage");
    let workspace = tmp.path().join("workspace");

    let master_key = KeyHex::from_hex(MASTER_HEX)?;
    let msg_key = KeyHex::from_hex(ALT_HEX)?;

    write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("contact/contact.db"),
        &master_key,
        [0x11_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'contact_v1');",
        ],
    )?;
    write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("message/message_0.db"),
        &msg_key,
        [0x22_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'message_v1');",
        ],
    )?;

    let mut key_set = KeySet::with_master_key(master_key.clone());
    key_set.insert_db_key("message/message_0.db", msg_key.clone());
    let opts = DecryptAccountOptions::for_workspace(&db_storage, &workspace, "wxid_synthetic_sync");

    // 1. 首次预检：纯只读，不创建账号目录或 manifest，全部识别为 NewDb
    let first_diff = inspect_account_sync_diff(&opts)?;
    assert!(!first_diff.manifest_exists);
    assert_eq!(first_diff.last_synced_unix, None);
    assert_eq!(first_diff.total_source_dbs, 2);
    assert_eq!(first_diff.unchanged_dbs, 0);
    assert_eq!(first_diff.pending_wal_dbs, 0);
    assert_eq!(first_diff.changed_dbs.len(), 2);
    assert_eq!(first_diff.changed_dbs[0].reason, SyncDbChangeReason::NewDb);
    assert_eq!(first_diff.changed_dbs[1].reason, SyncDbChangeReason::NewDb);
    assert!(!opts.account_dir.exists());
    assert!(!opts.target_db_dir().exists());
    assert!(!opts.manifest_path().exists());

    // 2. 首次解密后，manifest 记录 last_synced_unix，再次预检无变更
    let first_summary = decrypt_account(&opts, &key_set)?;
    assert_eq!(first_summary.decrypted, 2);
    let saved_manifest = DecryptManifest::load_or_default(&opts.manifest_path())?;
    assert!(saved_manifest.last_synced_unix.is_some());

    let clean_diff = inspect_account_sync_diff(&opts)?;
    assert!(clean_diff.manifest_exists);
    assert_eq!(clean_diff.last_synced_unix, saved_manifest.last_synced_unix);
    assert_eq!(clean_diff.unchanged_dbs, 2);
    assert_eq!(clean_diff.changed_dbs, []);

    // 3. 删除目标库 -> TargetMissing；恢复后再追加 -wal -> WalModified
    fs::remove_file(opts.target_db_dir().join("contact/contact.db"))?;
    let missing_diff = inspect_account_sync_diff(&opts)?;
    assert_eq!(missing_diff.unchanged_dbs, 1);
    assert_eq!(missing_diff.changed_dbs.len(), 1);
    assert_eq!(missing_diff.changed_dbs[0].reason, SyncDbChangeReason::TargetMissing);

    decrypt_account(&opts, &key_set)?;
    let wal_frames = build_msg_wal_frames(&scratch, "msg_wal_diff.sqlite", "message_v2_wal")?;
    let wal_bytes = build_encrypted_wal(&msg_key, &[0x22_u8; 16], (11, 22), 1, false, &wal_frames)?;
    fs::write(wal_path_for(&db_storage.join("message/message_0.db")), &wal_bytes)?;

    let wal_diff = inspect_account_sync_diff(&opts)?;
    assert_eq!(wal_diff.pending_wal_dbs, 1);
    assert_eq!(wal_diff.changed_dbs[0].reason, SyncDbChangeReason::WalModified);
    assert!(wal_diff.changed_dbs[0].source_wal_bytes > 0);
    Ok(())
}

#[test]
fn sync_diff_preview_detects_db_modified_db_and_wal_and_legacy_manifest() -> TestResult {
    let tmp = TempDir::new()?;
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch)?;
    let db_storage = tmp
        .path()
        .join("xwechat_files")
        .join("wxid_synthetic_sync2")
        .join("db_storage");
    let workspace = tmp.path().join("workspace");
    let master_key = KeyHex::from_hex(MASTER_HEX)?;
    let key_set = KeySet::with_master_key(master_key.clone());
    let opts = DecryptAccountOptions::for_workspace(&db_storage, &workspace, "wxid_synthetic_sync2");

    write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("contact/contact.db"),
        &master_key,
        [0x11_u8; 16],
        &["CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);"],
    )?;
    write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("session/session.db"),
        &master_key,
        [0x31_u8; 16],
        &["CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);"],
    )?;
    decrypt_account(&opts, &key_set)?;

    // contact 同时修改主库与 -wal -> DbAndWalModified；session 仅改主库 -> DbModified
    let scratch_v2 = scratch.join("v2");
    fs::create_dir_all(&scratch_v2)?;
    write_synthetic_encrypted_db(
        &scratch_v2,
        &db_storage.join("contact/contact.db"),
        &master_key,
        [0x19_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'contact_v2_main_db_updated');",
        ],
    )?;
    let wal_frames = build_msg_wal_frames(&scratch_v2, "contact_wal.sqlite", "contact_wal_row")?;
    let contact_wal = build_encrypted_wal(&master_key, &[0x19_u8; 16], (33, 44), 1, false, &wal_frames)?;
    fs::write(wal_path_for(&db_storage.join("contact/contact.db")), contact_wal)?;

    write_synthetic_encrypted_db(
        &scratch_v2,
        &db_storage.join("session/session.db"),
        &master_key,
        [0x32_u8; 16],
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            "INSERT INTO items VALUES (1, 'session_v2_only_db_changed_payload');",
        ],
    )?;

    let diff = inspect_account_sync_diff(&opts)?;
    assert_eq!(diff.total_source_dbs, 2);
    assert_eq!(diff.unchanged_dbs, 0);
    assert_eq!(diff.pending_wal_dbs, 1);
    assert_eq!(diff.changed_dbs[0].reason, SyncDbChangeReason::DbAndWalModified);
    assert_eq!(diff.changed_dbs[1].reason, SyncDbChangeReason::DbModified);

    // 旧版不含 last_synced_unix 的 manifest.json 必须兼容读取为 None
    let legacy_json = serde_json::json!({ "schema_version": 1, "entries": {} }).to_string();
    let legacy_manifest_path = tmp.path().join("legacy_manifest.json");
    fs::write(&legacy_manifest_path, legacy_json)?;
    let loaded_legacy = DecryptManifest::load_or_default(&legacy_manifest_path)?;
    assert_eq!(loaded_legacy.schema_version, 1);
    assert_eq!(loaded_legacy.last_synced_unix, None);
    assert_eq!(
        serde_json::to_string(&SyncDbChangeReason::DbAndWalModified)?,
        "\"db_and_wal_modified\""
    );
    Ok(())
}

fn build_msg_wal_frames(
    scratch: &Path,
    file_name: &str,
    row_label: &str,
) -> Result<Vec<SyntheticWalFrame>, CryptoError> {
    let insert_sql = format!("INSERT INTO items VALUES (1, '{row_label}');");
    let updated = build_plaintext_sqlite_with_reserve(
        scratch,
        file_name,
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);",
            &insert_sql,
        ],
    )?;
    let total_pages = u32::try_from(updated.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1);
    Ok((1..=total_pages)
        .map(|p| {
            let start = usize::try_from(p - 1).unwrap_or(0) * SQLCIPHER4_PAGE_SIZE;
            SyntheticWalFrame {
                pgno: p,
                db_size: if p == total_pages { total_pages } else { 0 },
                plain_page: updated[start..start + SQLCIPHER4_PAGE_SIZE].to_vec(),
            }
        })
        .collect())
}
