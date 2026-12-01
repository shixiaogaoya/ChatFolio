//! `chatfolio-cli` 端到端合成测试（零真实隐私数据、零 `.unwrap()` / `.expect()`）。

use std::fmt::Display;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use aes::Aes128;
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockEncryptMut as _, KeyInit};
use ecb::Encryptor;
use chatfolio_core_crypto::test_support::{
    SyntheticWalFrame, build_encrypted_wal, build_plaintext_sqlite_with_reserve,
    write_synthetic_encrypted_db,
};
use chatfolio_core_crypto::{KeyHex, SQLCIPHER4_PAGE_SIZE, wal_path_for};
use chatfolio_core_media::{V2_HEADER_PREFIX, WXAM_HEADER_PREFIX};
use rusqlite::{Connection, OpenFlags};
use tempfile::TempDir;

const SYNTH_MASTER_HEX: &str = "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
const SYNTH_PER_DB_HEX: &str = "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";
const SYNTH_WRONG_HEX: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SYNTH_V2_AES_HEX: &str = "10223446586a7c8e91a3b5c7d9eb0d1f";
const SYNTH_V2_AES_RAW: [u8; 16] = [
    0x10, 0x22, 0x34, 0x46, 0x58, 0x6A, 0x7C, 0x8E, 0x91, 0xA3, 0xB5, 0xC7, 0xD9, 0xEB, 0x0D,
    0x1F,
];
const SYNTH_V2_XOR: u8 = 0x6D;

fn must_ok<T, E: Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(err) => panic!("{ctx}: {err}"),
    }
}

fn run_cli(args: &[&str]) -> Output {
    let bin = env!("CARGO_BIN_EXE_chatfolio-cli");
    must_ok(Command::new(bin).args(args).output(), "执行 chatfolio-cli")
}

fn run_cli_with_stdin(args: &[&str], stdin_data: &str) -> Output {
    let bin = env!("CARGO_BIN_EXE_chatfolio-cli");
    let mut child = must_ok(
        Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn(),
        "启动 chatfolio-cli",
    );
    if let Some(mut stdin) = child.stdin.take() {
        must_ok(stdin.write_all(stdin_data.as_bytes()), "写入 stdin");
    }
    must_ok(child.wait_with_output(), "等待 chatfolio-cli 输出")
}

fn combined_output(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    format!("{stdout}\n{stderr}")
}

fn assert_no_plaintext_secret_leak(output_text: &str, secrets: &[&str]) {
    let lower = output_text.to_ascii_lowercase();
    for secret in secrets {
        let s_lower = secret.to_ascii_lowercase();
        assert!(
            !lower.contains(&s_lower),
            "CLI 输出意外包含完整明文密钥片段: {secret}"
        );
        if s_lower.len() >= 16 {
            let prefix = &s_lower[..16];
            let suffix = &s_lower[s_lower.len() - 16..];
            assert!(
                !lower.contains(prefix) && !lower.contains(suffix),
                "CLI 输出意外包含密钥前后缀片段"
            );
        }
    }
}

fn synthetic_jpeg_bytes(payload_len: usize) -> Vec<u8> {
    let mut img = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00];
    for idx in img.len()..payload_len {
        let b = u8::try_from((idx * 37 + 13) % 251).unwrap_or(0);
        img.push(b);
    }
    img.extend_from_slice(&[0xFF, 0xD9]);
    img
}

fn build_synthetic_v2_container(
    plaintext: &[u8],
    aes_plain_len: usize,
    xor_len: usize,
    aes_key: &[u8; 16],
    xor_key: u8,
) -> Vec<u8> {
    let aes_end = aes_plain_len.min(plaintext.len());
    let xor_start = plaintext.len().saturating_sub(xor_len).max(aes_end);
    let aes_part = &plaintext[..aes_end];
    let mid_part = &plaintext[aes_end..xor_start];
    let xor_part = &plaintext[xor_start..];

    let encryptor = must_ok(
        Encryptor::<Aes128>::new_from_slice(aes_key),
        "构造 AES-128-ECB 加密器",
    );
    let mut aes_buf = vec![0_u8; aes_part.len() + 16];
    aes_buf[..aes_part.len()].copy_from_slice(aes_part);
    let aes_cipher_len = must_ok(
        encryptor.encrypt_padded_mut::<Pkcs7>(&mut aes_buf, aes_part.len()),
        "加密合成 V2 头",
    )
    .len();
    let aes_cipher = &aes_buf[..aes_cipher_len];
    let aes_size = u32::try_from(aes_cipher.len()).unwrap_or(u32::MAX);
    let xor_size = u32::try_from(xor_part.len()).unwrap_or(u32::MAX);

    let mut out = Vec::with_capacity(15 + aes_cipher.len() + mid_part.len() + xor_part.len());
    out.extend_from_slice(V2_HEADER_PREFIX);
    out.extend_from_slice(&aes_size.to_le_bytes());
    out.extend_from_slice(&xor_size.to_le_bytes());
    out.push(0x01);
    out.extend_from_slice(aes_cipher);
    out.extend_from_slice(mid_part);
    out.extend(xor_part.iter().map(|&b| b ^ xor_key));
    out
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
    // 0x02 + #!SILK_V3 + 2 个 PLC 空包 (0x0000 -> 每帧 20ms 24kHz = 480 samples) + -1 结束标记
    let mut silk = Vec::new();
    silk.push(0x02);
    silk.extend_from_slice(b"#!SILK_V3");
    silk.extend_from_slice(&0_i16.to_le_bytes());
    silk.extend_from_slice(&0_i16.to_le_bytes());
    silk.extend_from_slice(&(-1_i16).to_le_bytes());
    silk
}

#[test]
fn cli_doctor_and_help_report_all_crates_and_redlines() {
    let out = run_cli(&["doctor"]);
    assert!(out.status.success());
    let text = combined_output(&out);
    assert!(text.contains("core-crypto"));
    assert!(text.contains("core-key"));
    assert!(text.contains("core-db"));
    assert!(text.contains("core-media"));
    assert!(text.contains("core-export"));
    assert!(text.contains("0x0410"));
    assert!(text.contains("add-db-decrypt=READY"));
    assert!(text.contains("add-key-provider=READY"));
    assert!(text.contains("add-message-db=READY"));
    assert!(text.contains("add-media-decode=READY"));

    let help = run_cli(&["--help"]);
    assert!(help.status.success());
    let help_text = combined_output(&help);
    for sub in ["doctor", "decrypt", "scan-key", "inspect-db", "decode-media", "export"] {
        assert!(help_text.contains(sub), "help 缺少子命令 {sub}");
    }
}

fn setup_synthetic_encrypted_db_storage(
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, String, KeyHex, KeyHex) {
    let scratch = root.join("scratch");
    must_ok(fs::create_dir_all(&scratch), "创建 scratch 目录");

    let db_storage = root.join("xwechat_files").join("wxid_cli_01").join("db_storage");
    let workspace = root.join("workspace");
    let master_key = must_ok(KeyHex::from_hex(SYNTH_MASTER_HEX), "解析 SYNTH_MASTER_HEX");
    let per_db_key = must_ok(KeyHex::from_hex(SYNTH_PER_DB_HEX), "解析 SYNTH_PER_DB_HEX");

    let salt = [0x31_u8; 16];
    let contact_db = db_storage.join("contact").join("contact.db");
    must_ok(
        write_synthetic_encrypted_db(
            &scratch,
            &contact_db,
            &master_key,
            salt,
            &[
                "CREATE TABLE chat (id INTEGER PRIMARY KEY, msg TEXT);",
                "INSERT INTO chat VALUES (1, 'baseline-row');",
            ],
        ),
        "写入加密 contact.db",
    );

    let updated_plain = must_ok(
        build_plaintext_sqlite_with_reserve(
            &scratch,
            "contact_updated.sqlite",
            &[
                "CREATE TABLE chat (id INTEGER PRIMARY KEY, msg TEXT);",
                "INSERT INTO chat VALUES (1, 'baseline-row');",
                "INSERT INTO chat VALUES (2, 'wal-merged-row');",
            ],
        ),
        "构建更新后明文库",
    );
    let total_pages = u32::try_from(updated_plain.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1);
    let mut frames = Vec::new();
    for p in 1..=total_pages {
        let start = usize::try_from(p - 1).unwrap_or(0) * SQLCIPHER4_PAGE_SIZE;
        let end = start + SQLCIPHER4_PAGE_SIZE;
        let db_size = if p == total_pages { total_pages } else { 0 };
        frames.push(SyntheticWalFrame {
            pgno: p,
            db_size,
            plain_page: updated_plain[start..end].to_vec(),
        });
    }
    let wal_bytes = must_ok(
        build_encrypted_wal(&master_key, &salt, (7, 9), 1, false, &frames),
        "构造加密 WAL",
    );
    must_ok(fs::write(wal_path_for(&contact_db), &wal_bytes), "写入加密 WAL");

    let msg_db = db_storage.join("message").join("message_0.db");
    must_ok(
        write_synthetic_encrypted_db(
            &scratch,
            &msg_db,
            &per_db_key,
            [0x42_u8; 16],
            &["CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (99);"],
        ),
        "写入加密 message_0.db",
    );

    let keyset_json = format!(
        r#"{{
            "master_key": "{SYNTH_MASTER_HEX}",
            "db_keys": {{
                "message/message_0.db": "{SYNTH_PER_DB_HEX}"
            }}
        }}"#
    );

    (db_storage, workspace, keyset_json, master_key, per_db_key)
}

#[test]
fn cli_scan_key_vault_diagnostics_and_provider_gate() {
    let tmp = must_ok(TempDir::new(), "创建 scan-key 临时目录");
    let (db_storage, workspace, keyset_json, master_key, per_db_key) =
        setup_synthetic_encrypted_db_storage(tmp.path());

    let db_storage_s = db_storage.to_string_lossy().into_owned();
    let workspace_s = workspace.to_string_lossy().into_owned();

    let scan_ok = run_cli_with_stdin(
        &[
            "scan-key",
            "--db-storage",
            &db_storage_s,
            "--keyset-stdin",
            "--workspace",
            &workspace_s,
            "--account",
            "wxid_cli_01",
            "--save-vault",
        ],
        &keyset_json,
    );
    assert!(scan_ok.status.success(), "{}", combined_output(&scan_ok));
    let scan_text = combined_output(&scan_ok);
    assert!(scan_text.contains(&master_key.redacted_tag()));
    assert!(scan_text.contains(&per_db_key.redacted_tag()));
    assert!(scan_text.contains("contact/contact.db"));
    assert!(scan_text.contains("message/message_0.db"));
    assert_no_plaintext_secret_leak(&scan_text, &[SYNTH_MASTER_HEX, SYNTH_PER_DB_HEX]);
    assert!(workspace.join("accounts").join("wxid_cli_01").join("vault.dpapi").is_file());

    let load_vault = run_cli(&[
        "scan-key",
        "--workspace",
        &workspace_s,
        "--account",
        "wxid_cli_01",
        "--load-vault",
    ]);
    assert!(load_vault.status.success(), "{}", combined_output(&load_vault));
    let load_text = combined_output(&load_vault);
    assert!(load_text.contains("dpapi-vault"));
    assert_no_plaintext_secret_leak(&load_text, &[SYNTH_MASTER_HEX, SYNTH_PER_DB_HEX]);

    let wrong_scan = run_cli_with_stdin(
        &[
            "scan-key",
            "--db-storage",
            &db_storage_s,
            "--manual-key-stdin",
        ],
        SYNTH_WRONG_HEX,
    );
    assert!(!wrong_scan.status.success());
    let wrong_text = combined_output(&wrong_scan);
    assert!(wrong_text.contains("HMAC_VERIFY_FAILED"));
    assert_no_plaintext_secret_leak(&wrong_text, &[SYNTH_WRONG_HEX]);

    let prov_dir = workspace.join("providers").join("demo_ext");
    must_ok(fs::create_dir_all(&prov_dir), "创建 providers 目录");
    must_ok(fs::write(prov_dir.join("ext.exe"), b"MZ"), "写入占位 exe");
    must_ok(
        fs::write(
            prov_dir.join("provider.json"),
            r#"{"schema_version":1,"id":"demo_ext","name":"Demo","executable":"ext.exe","requires_admin":false,"timeout_sec":5}"#,
        ),
        "写入 provider.json",
    );
    let prov_blocked = run_cli(&[
        "scan-key",
        "--db-storage",
        &db_storage_s,
        "--workspace",
        &workspace_s,
        "--provider",
        "demo_ext",
    ]);
    assert!(!prov_blocked.status.success());
    assert!(combined_output(&prov_blocked).contains("CONFIRMATION_REQUIRED"));
}

#[test]
fn cli_decrypt_synthetic_sqlcipher4_with_wal_and_incremental_skip() {
    let tmp = must_ok(TempDir::new(), "创建 decrypt 临时目录");
    let (db_storage, workspace, keyset_json, master_key, _) =
        setup_synthetic_encrypted_db_storage(tmp.path());

    let db_storage_s = db_storage.to_string_lossy().into_owned();
    let workspace_s = workspace.to_string_lossy().into_owned();

    let dec1 = run_cli_with_stdin(
        &[
            "decrypt",
            "--source",
            &db_storage_s,
            "--workspace",
            &workspace_s,
            "--account",
            "wxid_cli_01",
            "--keyset-stdin",
        ],
        &keyset_json,
    );
    assert!(dec1.status.success(), "{}", combined_output(&dec1));
    let dec1_text = combined_output(&dec1);
    assert!(dec1_text.contains("total=2, decrypted=2, skipped=0, failed=0"));
    assert!(dec1_text.contains("wal_dbs_merged=1"));
    assert!(dec1_text.contains(&master_key.redacted_tag()));
    assert_no_plaintext_secret_leak(&dec1_text, &[SYNTH_MASTER_HEX, SYNTH_PER_DB_HEX]);

    let out_contact = workspace
        .join("accounts")
        .join("wxid_cli_01")
        .join("db")
        .join("contact")
        .join("contact.db");
    let conn = must_ok(
        Connection::open_with_flags(&out_contact, OpenFlags::SQLITE_OPEN_READ_ONLY),
        "只读打开解密后的 contact.db",
    );
    let wal_msg: String = must_ok(
        conn.query_row("SELECT msg FROM chat WHERE id = 2;", [], |r| r.get(0)),
        "查询 WAL 合并记录",
    );
    assert_eq!(wal_msg, "wal-merged-row");

    let dec2 = run_cli_with_stdin(
        &[
            "decrypt",
            "--source",
            &db_storage_s,
            "--workspace",
            &workspace_s,
            "--account",
            "wxid_cli_01",
            "--keyset-stdin",
        ],
        &keyset_json,
    );
    assert!(dec2.status.success(), "{}", combined_output(&dec2));
    assert!(combined_output(&dec2).contains("total=2, decrypted=0, skipped=2, failed=0"));

    // 再测试 scan-key --save-vault -> decrypt --use-vault 无明文衔接闭环
    let save_res = run_cli_with_stdin(
        &[
            "scan-key",
            "--db-storage",
            &db_storage_s,
            "--keyset-stdin",
            "--workspace",
            &workspace_s,
            "--account",
            "wxid_cli_vault",
            "--save-vault",
        ],
        &keyset_json,
    );
    assert!(save_res.status.success(), "{}", combined_output(&save_res));

    let vault_dec = run_cli(&[
        "decrypt",
        "--source",
        &db_storage_s,
        "--workspace",
        &workspace_s,
        "--account",
        "wxid_cli_vault",
        "--use-vault",
    ]);
    assert!(vault_dec.status.success(), "{}", combined_output(&vault_dec));
    let vault_text = combined_output(&vault_dec);
    assert!(vault_text.contains("total=2, decrypted=2, skipped=0, failed=0"));
    assert_no_plaintext_secret_leak(&vault_text, &[SYNTH_MASTER_HEX, SYNTH_PER_DB_HEX]);
}

#[test]
fn cli_inspect_db_synthesize_demo_and_account_mode() {
    let tmp = must_ok(TempDir::new(), "创建 inspect-db 临时目录");
    let demo_s = tmp.path().to_string_lossy().into_owned();

    let out = run_cli(&["inspect-db", "--synthesize-demo", &demo_s, "--limit", "30"]);
    assert!(out.status.success(), "{}", combined_output(&out));
    let text = combined_output(&out);

    assert!(text.contains("wxid_synthetic_self_0001"));
    assert!(text.contains("contact.db=present"));
    assert!(text.contains("session.db=present"));
    assert!(text.contains("head_image.db=present"));
    assert!(text.contains("hardlink.db=present"));
    assert!(text.contains("message_0.db"));
    assert!(text.contains("message_1.db"));
    assert!(text.contains("media_0.db"));
    assert!(text.contains("MergedForward"));
    assert!(text.contains("RedPacket"));
    assert!(text.contains("Transfer"));
    assert!(text.contains("Call"));
    assert!(text.contains("Location"));
    assert!(text.contains("MiniProgram"));

    // 账号目录模式复查群聊分片聚合
    let ws_s = tmp.path().join("workspace").to_string_lossy().into_owned();
    let src_s = tmp
        .path()
        .join("xwechat_files")
        .join("wxid_synthetic_self_0001")
        .to_string_lossy()
        .into_owned();
    let acct_out = run_cli(&[
        "inspect-db",
        "--workspace",
        &ws_s,
        "--account",
        "wxid_synthetic_self_0001",
        "--source",
        &src_s,
        "--session",
        "synthetic_group_01@chatroom",
        "--limit",
        "20",
    ]);
    assert!(acct_out.status.success(), "{}", combined_output(&acct_out));
    let acct_text = combined_output(&acct_out);
    assert!(acct_text.contains("synthetic_group_01@chatroom"));
    assert!(acct_text.contains("Zstd压缩群消息"));

    // --discover 模式对合成 xwechat_files 根目录探测
    let xw_root = tmp.path().join("xwechat_files").to_string_lossy().into_owned();
    let disc_out = run_cli(&["inspect-db", "--discover", "--source", &xw_root, "--workspace", &ws_s]);
    assert!(disc_out.status.success(), "{}", combined_output(&disc_out));
    assert!(combined_output(&disc_out).contains("wxid_synthetic_self_0001"));
}

#[test]
fn cli_decode_media_v1_v2_and_wxam_fallback() {
    let tmp = must_ok(TempDir::new(), "创建图片解码临时目录");
    let ws = tmp.path().join("workspace");
    let ws_s = ws.to_string_lossy().into_owned();
    let account_id = "wxid_media_test_01";

    let jpeg = synthetic_jpeg_bytes(720);
    let v1_bytes: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x5A).collect();
    let v1_path = tmp.path().join("v1.dat");
    must_ok(fs::write(&v1_path, &v1_bytes), "写入合成 V1 图片");

    let v1_out = run_cli(&[
        "decode-media",
        "--image",
        v1_path.to_string_lossy().as_ref(),
        "--workspace",
        &ws_s,
        "--account",
        account_id,
    ]);
    assert!(v1_out.status.success(), "{}", combined_output(&v1_out));
    assert!(combined_output(&v1_out).contains("Decoded kind=LegacyXorImage"));

    let cache_dir = ws.join("accounts").join(account_id).join("media-cache");
    let cached_jpgs: Vec<_> = must_ok(fs::read_dir(&cache_dir), "列举 media-cache")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jpg"))
        .collect();
    assert_eq!(cached_jpgs.len(), 1);
    assert_eq!(must_ok(fs::read(&cached_jpgs[0]), "读取解码 V1 JPEG"), jpeg);

    let v2_bytes = build_synthetic_v2_container(&jpeg, 256, 64, &SYNTH_V2_AES_RAW, SYNTH_V2_XOR);
    let v2_path = tmp.path().join("v2.dat");
    let v2_out_file = tmp.path().join("v2_decoded.jpg");
    must_ok(fs::write(&v2_path, &v2_bytes), "写入合成 V2 图片");

    let ks_json = format!(
        r#"{{
            "v2_media_key": {{
                "aes_key_hex": "{SYNTH_V2_AES_HEX}",
                "xor_key": {SYNTH_V2_XOR}
            }}
        }}"#
    );

    let v2_res = run_cli_with_stdin(
        &[
            "decode-media",
            "--image",
            v2_path.to_string_lossy().as_ref(),
            "--keyset-stdin",
            "--out",
            v2_out_file.to_string_lossy().as_ref(),
        ],
        &ks_json,
    );
    assert!(v2_res.status.success(), "{}", combined_output(&v2_res));
    let v2_text = combined_output(&v2_res);
    assert!(v2_text.contains("Decoded kind=V2AesImage"));
    assert!(v2_text.contains("fp:"));
    assert_no_plaintext_secret_leak(&v2_text, &[SYNTH_V2_AES_HEX]);
    assert_eq!(must_ok(fs::read(&v2_out_file), "读取解码 V2 JPEG"), jpeg);

    let wxam_path = tmp.path().join("sample.wxam");
    let thumb_path = tmp.path().join("thumb.jpg");
    let wxam_out = tmp.path().join("wxam_never.jpg");
    must_ok(fs::write(&wxam_path, synthetic_wxam_bytes()), "写入合成 WxAM");
    must_ok(fs::write(&thumb_path, &jpeg), "写入缩略图");

    let wxam_res = run_cli(&[
        "decode-media",
        "--image",
        wxam_path.to_string_lossy().as_ref(),
        "--thumb",
        thumb_path.to_string_lossy().as_ref(),
        "--out",
        wxam_out.to_string_lossy().as_ref(),
    ]);
    assert!(wxam_res.status.success(), "{}", combined_output(&wxam_res));
    let wxam_text = combined_output(&wxam_res);
    assert!(wxam_text.contains("FallbackThumbnail"));
    assert!(wxam_text.contains("ffmpeg"));
    assert!(!wxam_out.exists());
}

#[test]
fn cli_decode_media_silk_file_and_voice_db_blobs() {
    let tmp = must_ok(TempDir::new(), "创建语音转码临时目录");
    let ws = tmp.path().join("workspace");
    let ws_s = ws.to_string_lossy().into_owned();
    let account_id = "wxid_voice_test_01";

    let valid_silk = synthetic_valid_tencent_silk();
    let silk_file = tmp.path().join("voice_clip.silk");
    let wav_file = tmp.path().join("voice_clip.wav");
    must_ok(fs::write(&silk_file, &valid_silk), "写入合成 SILK 文件");
    let silk_res = run_cli(&[
        "decode-media",
        "--silk-file",
        silk_file.to_string_lossy().as_ref(),
        "--out",
        wav_file.to_string_lossy().as_ref(),
    ]);
    assert!(silk_res.status.success(), "{}", combined_output(&silk_res));
    let wav_bytes = must_ok(fs::read(&wav_file), "读取输出 WAV");
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    assert!(wav_bytes.len() > 44);

    let acct_db_dir = ws.join("accounts").join(account_id).join("db");
    must_ok(fs::create_dir_all(&acct_db_dir), "创建账号 db 目录");
    let media_db = acct_db_dir.join("media_0.db");
    create_synthetic_voice_media_db(&media_db, &valid_silk);

    let blobs_res = run_cli(&[
        "decode-media",
        "--workspace",
        &ws_s,
        "--account",
        account_id,
        "--voice-blobs",
    ]);
    assert!(blobs_res.status.success(), "{}", combined_output(&blobs_res));
    let blobs_text = combined_output(&blobs_res);
    assert!(blobs_text.contains("Decoded kind=SilkVoice"));
    assert!(blobs_text.contains("decoded=1, failed=0"));

    let wav_out_dir = tmp.path().join("voice_wavs");
    let db_res = run_cli(&[
        "decode-media",
        "--voice-db",
        media_db.to_string_lossy().as_ref(),
        "--out",
        wav_out_dir.to_string_lossy().as_ref(),
    ]);
    assert!(db_res.status.success(), "{}", combined_output(&db_res));
    let wavs: Vec<_> = must_ok(fs::read_dir(&wav_out_dir), "列举 WAV 输出目录")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wav"))
        .collect();
    assert_eq!(wavs.len(), 1);
    let exported_wav = must_ok(fs::read(&wavs[0]), "读取导出的 WAV");
    assert_eq!(&exported_wav[0..4], b"RIFF");
    assert!(exported_wav.len() > 44);
}

fn create_synthetic_voice_media_db(path: &Path, silk_blob: &[u8]) {
    let conn = must_ok(Connection::open(path), "创建合成 media_0.db");
    must_ok(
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
        ),
        "初始化 media_0.db 表结构",
    );
    must_ok(
        conn.execute("INSERT INTO Name2Id (id, user_name) VALUES (1, 'wxid_alice')", []),
        "插入 Name2Id",
    );
    must_ok(
        conn.execute(
            "INSERT INTO VoiceInfo VALUES (1, 10, 900010, 1764316900, ?1)",
            [silk_blob],
        ),
        "插入 VoiceInfo SILK BLOB",
    );
}

#[test]
fn cli_rejects_output_overwrite_wechat_source_and_cli_plaintext_keys() {
    let tmp = must_ok(TempDir::new(), "创建安全回归临时目录");
    let jpeg = synthetic_jpeg_bytes(400);
    let v1_bytes: Vec<u8> = jpeg.iter().map(|&b| b ^ 0x33).collect();
    let img_path = tmp.path().join("orig.dat");
    must_ok(fs::write(&img_path, &v1_bytes), "写入原图");

    let same_img = run_cli(&[
        "decode-media",
        "--image",
        img_path.to_string_lossy().as_ref(),
        "--out",
        img_path.to_string_lossy().as_ref(),
    ]);
    assert!(!same_img.status.success());
    assert_eq!(must_ok(fs::read(&img_path), "原图不得被覆盖"), v1_bytes);

    let silk_bytes = synthetic_valid_tencent_silk();
    let silk_path = tmp.path().join("orig.silk");
    must_ok(fs::write(&silk_path, &silk_bytes), "写入 SILK");
    let same_silk = run_cli(&[
        "decode-media",
        "--silk-file",
        silk_path.to_string_lossy().as_ref(),
        "--out",
        silk_path.to_string_lossy().as_ref(),
    ]);
    assert!(!same_silk.status.success());
    assert_eq!(must_ok(fs::read(&silk_path), "SILK 不得被覆盖"), silk_bytes);

    let xw_out = tmp.path().join("xwechat_files").join("wxid_a").join("out.jpg");
    let xw_res = run_cli(&[
        "decode-media",
        "--image",
        img_path.to_string_lossy().as_ref(),
        "--out",
        xw_out.to_string_lossy().as_ref(),
    ]);
    assert!(!xw_res.status.success());
    assert!(!xw_out.exists());

    // 禁用命令行明文密钥与明文磁盘 keyset 参数
    for bad_args in [
        vec!["scan-key", "--manual-key-hex", SYNTH_MASTER_HEX],
        vec!["scan-key", "--keyset", "secret.json"],
        vec!["decrypt", "--source", "a", "--workspace", "b", "--account", "c", "--key-hex", SYNTH_MASTER_HEX],
        vec!["decrypt", "--source", "a", "--workspace", "b", "--account", "c", "--keyset", "secret.json"],
        vec!["decode-media", "--image", "a.dat", "--keyset", "secret.json", "--out", "b.jpg"],
    ] {
        let out = run_cli(&bad_args);
        assert!(!out.status.success(), "明文参数必须被拒绝: {bad_args:?}");
        assert_no_plaintext_secret_leak(&combined_output(&out), &[SYNTH_MASTER_HEX]);
    }
}

#[test]
fn cli_decrypt_dry_run_sync_diff_preview() {
    let tmp = must_ok(TempDir::new(), "创建 decrypt dry-run 测试目录");
    let (db_storage, workspace, keyset_json, _, _) =
        setup_synthetic_encrypted_db_storage(tmp.path());

    let db_storage_s = db_storage.to_string_lossy().into_owned();
    let workspace_s = workspace.to_string_lossy().into_owned();
    let account_id = "wxid_synthetic_cli_sync";

    let dry_before = run_cli(&[
        "decrypt",
        "--source",
        &db_storage_s,
        "--workspace",
        &workspace_s,
        "--account",
        account_id,
        "--dry-run",
    ]);
    assert!(dry_before.status.success(), "{}", combined_output(&dry_before));
    let dry_before_text = combined_output(&dry_before);
    assert!(dry_before_text.contains("manifest_exists=false, last_synced_unix=none"));
    assert!(dry_before_text.contains("total_source_dbs=2, unchanged_dbs=0, changed_dbs=2, pending_wal_dbs=1"));
    assert!(dry_before_text.contains("contact/contact.db -> reason=new_db"));
    assert!(dry_before_text.contains("message/message_0.db -> reason=new_db"));
    assert!(!workspace.join("accounts").join(account_id).exists());

    let dec = run_cli_with_stdin(
        &[
            "decrypt",
            "--source",
            &db_storage_s,
            "--workspace",
            &workspace_s,
            "--account",
            account_id,
            "--keyset-stdin",
        ],
        &keyset_json,
    );
    assert!(dec.status.success(), "{}", combined_output(&dec));

    let dry_after = run_cli(&[
        "decrypt",
        "--source",
        &db_storage_s,
        "--workspace",
        &workspace_s,
        "--account",
        account_id,
        "--dry-run",
    ]);
    assert!(dry_after.status.success(), "{}", combined_output(&dry_after));
    let dry_after_text = combined_output(&dry_after);
    assert!(dry_after_text.contains("manifest_exists=true"));
    assert!(!dry_after_text.contains("last_synced_unix=none"));
    assert!(dry_after_text.contains("total_source_dbs=2, unchanged_dbs=2, changed_dbs=0, pending_wal_dbs=0"));
}

#[test]
fn cli_decode_media_cache_stats_and_clean() {
    use std::time::{Duration, SystemTime};

    let tmp = must_ok(TempDir::new(), "创建媒体缓存 CLI 测试目录");
    let workspace = tmp.path().join("workspace");
    let workspace_s = workspace.to_string_lossy().into_owned();
    let account_id = "wxid_synthetic_cli_cache";

    let stats_empty = run_cli(&[
        "decode-media",
        "--cache-stats",
        "--workspace",
        &workspace_s,
        "--account",
        account_id,
    ]);
    assert!(stats_empty.status.success(), "{}", combined_output(&stats_empty));
    assert!(combined_output(&stats_empty).contains("total_files=0, total_bytes=0"));
    assert!(!workspace.join("accounts").join(account_id).join("media-cache").exists());

    let cache_dir = workspace.join("accounts").join(account_id).join("media-cache");
    must_ok(fs::create_dir_all(cache_dir.join("keep_subdir")), "创建子目录");
    must_ok(
        fs::write(cache_dir.join("keep_subdir").join("nested.jpg"), b"nested"),
        "写入子目录文件",
    );
    let old_jpg = cache_dir.join("old.jpg");
    let fresh_png = cache_dir.join("fresh.png");
    let wav = cache_dir.join("voice.wav");
    let tmp_file = cache_dir.join("orphan.tmp");
    must_ok(fs::write(&old_jpg, vec![1_u8; 40]), "写入 old.jpg");
    must_ok(fs::write(&fresh_png, vec![2_u8; 60]), "写入 fresh.png");
    must_ok(fs::write(&wav, vec![3_u8; 80]), "写入 voice.wav");
    must_ok(fs::write(&tmp_file, vec![4_u8; 20]), "写入 orphan.tmp");

    let old_mtime = SystemTime::now()
        .checked_sub(Duration::from_secs(10 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let old_handle = must_ok(fs::OpenOptions::new().write(true).open(&old_jpg), "打开 old.jpg");
    must_ok(old_handle.set_modified(old_mtime), "设置 old.jpg mtime");
    drop(old_handle);

    let stats_full = run_cli(&[
        "decode-media",
        "--cache-stats",
        "--workspace",
        &workspace_s,
        "--account",
        account_id,
    ]);
    assert!(stats_full.status.success(), "{}", combined_output(&stats_full));
    assert!(combined_output(&stats_full).contains(
        "total_files=4, total_bytes=200, image_files=2, image_bytes=100, audio_files=1, audio_bytes=80, other_files=1, other_bytes=20"
    ));

    let dry_clean = run_cli(&[
        "decode-media", "--cache-clean", "temp", "--workspace", &workspace_s, "--account", account_id, "--dry-run",
    ]);
    assert!(dry_clean.status.success(), "{}", combined_output(&dry_clean));
    assert!(combined_output(&dry_clean).contains("dry_run=true, deleted_files=1, freed_bytes=20, skipped_files=1, remaining_files=3, remaining_bytes=180"));
    assert!(tmp_file.exists());

    let clean_temp = run_cli(&[
        "decode-media", "--cache-clean", "temp", "--workspace", &workspace_s, "--account", account_id,
    ]);
    assert!(clean_temp.status.success(), "{}", combined_output(&clean_temp));
    assert!(!tmp_file.exists());

    let clean_old_imgs = run_cli(&[
        "decode-media", "--cache-clean", "images", "--workspace", &workspace_s, "--account", account_id, "--older-than-days", "7",
    ]);
    assert!(clean_old_imgs.status.success(), "{}", combined_output(&clean_old_imgs));
    assert!(combined_output(&clean_old_imgs).contains("deleted_files=1, freed_bytes=40, skipped_files=1, remaining_files=2, remaining_bytes=140"));
    assert!(!old_jpg.exists());
    assert!(fresh_png.exists());
    assert!(wav.exists());
    assert!(cache_dir.join("keep_subdir").join("nested.jpg").exists());
}

#[test]
fn cli_export_demo_html_ephemeral_and_persisted() {
    let demo_ephemeral = run_cli(&["export", "demo-html"]);
    assert!(
        demo_ephemeral.status.success(),
        "{}",
        combined_output(&demo_ephemeral)
    );
    let demo_eph_text = combined_output(&demo_ephemeral);
    assert!(demo_eph_text.contains("[export demo-html] 完成:"));
    assert!(demo_eph_text.contains("assets_written=1"));
    assert!(demo_eph_text.contains("临时目录已清理完成"));

    let tmp = must_ok(TempDir::new(), "创建 CLI export demo 测试目录");
    let demo_out = tmp.path().join("demo_out");
    let demo_out_s = demo_out.to_string_lossy().into_owned();
    let demo_persisted = run_cli(&["export", "demo-html", "--out", &demo_out_s, "--theme", "dark"]);
    assert!(
        demo_persisted.status.success(),
        "{}",
        combined_output(&demo_persisted)
    );
    assert!(demo_out.join("index.html").is_file());
    assert!(demo_out.join("data").join("manifest.js").is_file());
    assert!(demo_out.join("assets").is_dir());
}

#[test]
fn cli_export_html_workspace_filters_and_overlap_guard() {
    use chatfolio_core_db::synthetic::generate_synthetic_account;

    let tmp = must_ok(TempDir::new(), "创建 CLI export 工作区测试目录");
    let synth_root = tmp.path().join("synth_root");
    let synth = must_ok(generate_synthetic_account(&synth_root), "生成工作区合成账号");
    let ws_dir = synth_root.join("workspace");
    let ws_s = ws_dir.to_string_lossy().into_owned();
    let ws_out = tmp.path().join("ws_html_out");
    let ws_out_s = ws_out.to_string_lossy().into_owned();

    let export_all = run_cli(&[
        "export",
        "html",
        "--workspace",
        &ws_s,
        "--account",
        "all",
        "--out",
        &ws_out_s,
        "--no-media",
    ]);
    assert!(
        export_all.status.success(),
        "{}",
        combined_output(&export_all)
    );
    let export_all_text = combined_output(&export_all);
    assert!(export_all_text.contains("accounts=1, sessions=2"));
    assert!(export_all_text.contains("assets_written=0"));
    assert!(!ws_out.join("assets").exists());
    assert!(
        !ws_dir
            .join("accounts")
            .join(&synth.account_id)
            .join("media-cache")
            .exists(),
        "严格只读导出不应在工作区创建 media-cache 目录"
    );

    let filtered_out = tmp.path().join("filtered_out");
    let filtered_out_s = filtered_out.to_string_lossy().into_owned();
    let export_filtered = run_cli(&[
        "export",
        "html",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        &filtered_out_s,
        "--session",
        &synth.direct_session_id,
        "--since",
        "1764316800",
        "--until",
        "1764316900",
        "--no-media",
    ]);
    assert!(
        export_filtered.status.success(),
        "{}",
        combined_output(&export_filtered)
    );
    assert!(combined_output(&export_filtered).contains("sessions=1, chunks=1, messages=3"));

    let db_overlap_s = synth.decrypted_db_dir.to_string_lossy().into_owned();
    let bad_db_out = run_cli(&[
        "export",
        "html",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        &db_overlap_s,
        "--no-media",
    ]);
    assert!(!bad_db_out.status.success());
    assert!(combined_output(&bad_db_out).contains("冲突"));

    let src_overlap_s = synth.source_account_dir.to_string_lossy().into_owned();
    let bad_src_out = run_cli(&[
        "export",
        "html",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--source-dir",
        &src_overlap_s,
        "--out",
        &src_overlap_s,
        "--no-media",
    ]);
    assert!(!bad_src_out.status.success());
    assert!(combined_output(&bad_src_out).contains("冲突"));
}

#[test]
fn cli_export_demo_full_pipeline() {
    let demo_eph = run_cli(&["export", "demo"]);
    assert!(demo_eph.status.success(), "{}", combined_output(&demo_eph));
    let demo_eph_text = combined_output(&demo_eph);
    assert!(demo_eph_text.contains("[export demo:html] 完成:"));
    assert!(demo_eph_text.contains("[export demo:markdown] 完成:"));
    assert!(demo_eph_text.contains("[export demo:json-round1] 完成:"));
    assert!(demo_eph_text.contains("[export demo:json-round2] 完成:"));
    assert!(demo_eph_text.contains("[export demo:json-round3] 完成:"));
    assert!(demo_eph_text.contains("临时目录已清理完成"));
}

#[test]
fn cli_export_markdown_and_incremental_json_cursor() {
    use chatfolio_core_db::synthetic::generate_synthetic_account;

    let tmp = must_ok(TempDir::new(), "创建 CLI Markdown/JSON 测试目录");
    let synth_root = tmp.path().join("synth_root");
    let synth = must_ok(generate_synthetic_account(&synth_root), "生成工作区合成账号");
    let ws_dir = synth_root.join("workspace");
    let ws_s = ws_dir.to_string_lossy().into_owned();

    let md_out = tmp.path().join("md_out");
    let md_out_s = md_out.to_string_lossy().into_owned();
    let md_res = run_cli(&[
        "export",
        "markdown",
        "--workspace",
        &ws_s,
        "--account",
        "all",
        "--out",
        &md_out_s,
        "--no-media",
    ]);
    assert!(md_res.status.success(), "{}", combined_output(&md_res));
    assert!(combined_output(&md_res).contains("accounts=1, sessions=2"));
    assert!(md_out.join("README.md").is_file());
    assert!(!md_out.join("assets").exists());

    let json_r1 = tmp.path().join("json_r1");
    let r1_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        json_r1.to_string_lossy().as_ref(),
        "--until",
        "1764317200",
        "--no-media",
    ]);
    assert!(r1_res.status.success(), "{}", combined_output(&r1_res));
    let r1_text = combined_output(&r1_res);
    assert!(r1_text.contains("messages=10"));
    assert!(r1_text.contains("next_since=1764317200"));
    let cursor_r1 = json_r1.join("cursor.json");
    assert!(cursor_r1.is_file());

    let json_r2 = tmp.path().join("json_r2");
    let cursor_r2 = tmp.path().join("custom_r2_cursor.json");
    let r2_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        json_r2.to_string_lossy().as_ref(),
        "--cursor",
        cursor_r1.to_string_lossy().as_ref(),
        "--cursor-out",
        cursor_r2.to_string_lossy().as_ref(),
        "--no-media",
    ]);
    assert!(r2_res.status.success(), "{}", combined_output(&r2_res));
    assert!(combined_output(&r2_res).contains("messages=9, skipped_by_cursor=10, next_since=1764317500"));
    assert!(cursor_r2.is_file());

    let missing_cursor = tmp.path().join("missing.json");
    let bad_cursor_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        tmp.path().join("json_bad").to_string_lossy().as_ref(),
        "--cursor",
        missing_cursor.to_string_lossy().as_ref(),
        "--no-media",
    ]);
    assert!(!bad_cursor_res.status.success());

    let overlap_cursor = synth.decrypted_db_dir.join("cursor.json");
    let bad_overlap_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        tmp.path().join("json_safe").to_string_lossy().as_ref(),
        "--cursor-out",
        overlap_cursor.to_string_lossy().as_ref(),
        "--no-media",
    ]);
    assert!(!bad_overlap_res.status.success());
    assert!(combined_output(&bad_overlap_res).contains("冲突"));
    assert!(!overlap_cursor.exists());
}

#[test]
fn cli_export_rejects_blank_session_and_inspect_db_restores_wxid() {
    let tmp = must_ok(TempDir::new(), "创建回归测试临时目录");
    let synth = must_ok(
        chatfolio_core_db::synthetic::generate_synthetic_account(tmp.path()),
        "生成合成账号",
    );
    let ws_s = tmp.path().join("workspace").to_string_lossy().into_owned();

    let empty_sess_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        tmp.path().join("json_empty_sess").to_string_lossy().as_ref(),
        "--session",
        "   ",
        "--no-media",
    ]);
    assert!(!empty_sess_res.status.success());

    let inspect_ws_only = run_cli(&[
        "inspect-db",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--limit",
        "5",
    ]);
    assert!(
        inspect_ws_only.status.success(),
        "{}",
        combined_output(&inspect_ws_only)
    );
    let inspect_text = combined_output(&inspect_ws_only);
    assert!(
        inspect_text.contains("wxid=wxid_synthetic_self,"),
        "workspace-only inspect-db must resolve real wxid: {inspect_text}"
    );
    assert!(
        inspect_text.contains("self=true"),
        "workspace-only inspect-db must preserve self=true: {inspect_text}"
    );
}

fn build_synthetic_pe64_with_version(rdata_payload: &[u8], major: u16, minor: u16, build: u16, rev: u16) -> Vec<u8> {
    const PE_OFFSET: u32 = 0x80;
    const FILE_HDR_OFFSET: usize = PE_OFFSET as usize + 4;
    const OPT_HDR_OFFSET: usize = FILE_HDR_OFFSET + 20;
    const OPT_HDR_SIZE: u16 = 0xf0;
    const SEC0_OFFSET: usize = OPT_HDR_OFFSET + OPT_HDR_SIZE as usize;
    const SEC1_OFFSET: usize = SEC0_OFFSET + 40;
    const RAW0_OFFSET: u32 = 0x400;

    let mut rsrc_payload = Vec::with_capacity(80);
    rsrc_payload.extend_from_slice(b"\x00\x00VS_VERSION_INFO\x00\x00");
    rsrc_payload.extend_from_slice(&[0xBD, 0x04, 0xEF, 0xFE]);
    rsrc_payload.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
    let ver_high = (u32::from(major) << 16) | u32::from(minor);
    let ver_low = (u32::from(build) << 16) | u32::from(rev);
    rsrc_payload.extend_from_slice(&ver_high.to_le_bytes());
    rsrc_payload.extend_from_slice(&ver_low.to_le_bytes());
    rsrc_payload.extend_from_slice(&ver_high.to_le_bytes());
    rsrc_payload.extend_from_slice(&ver_low.to_le_bytes());
    rsrc_payload.resize(rsrc_payload.len() + 36, 0);

    let rdata_size = rdata_payload.len().max(0x40);
    let raw1_offset_usize = RAW0_OFFSET as usize + ((rdata_size + 0x1ff) & !0x1ff);
    let rsrc_size = rsrc_payload.len().max(0x40);
    let mut img = vec![0_u8; raw1_offset_usize + rsrc_size];

    img[0..2].copy_from_slice(b"MZ");
    img[0x3c..0x40].copy_from_slice(&PE_OFFSET.to_le_bytes());
    img[PE_OFFSET as usize..PE_OFFSET as usize + 4].copy_from_slice(b"PE\0\0");
    img[FILE_HDR_OFFSET..FILE_HDR_OFFSET + 2].copy_from_slice(&0x8664_u16.to_le_bytes());
    img[FILE_HDR_OFFSET + 2..FILE_HDR_OFFSET + 4].copy_from_slice(&2_u16.to_le_bytes());
    img[FILE_HDR_OFFSET + 16..FILE_HDR_OFFSET + 18].copy_from_slice(&OPT_HDR_SIZE.to_le_bytes());
    img[FILE_HDR_OFFSET + 18..FILE_HDR_OFFSET + 20].copy_from_slice(&0x2022_u16.to_le_bytes());
    img[OPT_HDR_OFFSET..OPT_HDR_OFFSET + 2].copy_from_slice(&0x020b_u16.to_le_bytes());
    img[OPT_HDR_OFFSET + 32..OPT_HDR_OFFSET + 36].copy_from_slice(&0x1000_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 36..OPT_HDR_OFFSET + 40].copy_from_slice(&0x200_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 56..OPT_HDR_OFFSET + 60].copy_from_slice(&0x4000_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 60..OPT_HDR_OFFSET + 64].copy_from_slice(&RAW0_OFFSET.to_le_bytes());
    img[OPT_HDR_OFFSET + 92..OPT_HDR_OFFSET + 96].copy_from_slice(&16_u32.to_le_bytes());

    let rdata_len_u32 = u32::try_from(rdata_size).unwrap_or(0x40);
    img[SEC0_OFFSET..SEC0_OFFSET + 6].copy_from_slice(b".rdata");
    img[SEC0_OFFSET + 8..SEC0_OFFSET + 12].copy_from_slice(&rdata_len_u32.to_le_bytes());
    img[SEC0_OFFSET + 12..SEC0_OFFSET + 16].copy_from_slice(&0x1000_u32.to_le_bytes());
    img[SEC0_OFFSET + 16..SEC0_OFFSET + 20].copy_from_slice(&rdata_len_u32.to_le_bytes());
    img[SEC0_OFFSET + 20..SEC0_OFFSET + 24].copy_from_slice(&RAW0_OFFSET.to_le_bytes());
    img[SEC0_OFFSET + 36..SEC0_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

    let raw1_u32 = u32::try_from(raw1_offset_usize).unwrap_or(0x600);
    let rsrc_len_u32 = u32::try_from(rsrc_size).unwrap_or(0x40);
    img[SEC1_OFFSET..SEC1_OFFSET + 5].copy_from_slice(b".rsrc");
    img[SEC1_OFFSET + 8..SEC1_OFFSET + 12].copy_from_slice(&rsrc_len_u32.to_le_bytes());
    img[SEC1_OFFSET + 12..SEC1_OFFSET + 16].copy_from_slice(&0x2000_u32.to_le_bytes());
    img[SEC1_OFFSET + 16..SEC1_OFFSET + 20].copy_from_slice(&rsrc_len_u32.to_le_bytes());
    img[SEC1_OFFSET + 20..SEC1_OFFSET + 24].copy_from_slice(&raw1_u32.to_le_bytes());
    img[SEC1_OFFSET + 36..SEC1_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

    img[RAW0_OFFSET as usize..RAW0_OFFSET as usize + rdata_payload.len()]
        .copy_from_slice(rdata_payload);
    img[raw1_offset_usize..raw1_offset_usize + rsrc_payload.len()].copy_from_slice(&rsrc_payload);
    img
}

#[test]
fn cli_doctor_json_and_rules_probe_redact_paths() {
    let tmp = must_ok(TempDir::new(), "创建 doctor 规则测试目录");
    let ws_dir = tmp.path().join("ws_secret_owner");
    must_ok(fs::create_dir_all(ws_dir.join("key-rules")), "创建 key-rules 目录");
    must_ok(
        fs::write(
            ws_dir.join("key-rules/01-custom.json"),
            r#"{
                "schema_version": 1,
                "pack_id": "cli-test-pack",
                "pe_rules": [{
                    "name": "cli_test_anchor",
                    "section_name": ".rdata",
                    "pattern_ascii": "com.Tencent.WCDB.Config.Cipher"
                }]
            }"#,
        ),
        "写入合法规则包",
    );
    must_ok(
        fs::write(ws_dir.join("key-rules/99-broken.json"), "{ not-json"),
        "写入损坏规则包",
    );

    let pe_dir = tmp.path().join("secret_pe_holder");
    must_ok(fs::create_dir_all(&pe_dir), "创建 PE 测试目录");
    let pe_path = pe_dir.join("Weixin.dll");
    let pe_bytes = build_synthetic_pe64_with_version(
        b"com.Tencent.WCDB.Config.Cipher\0PRAGMA cipher_page_size = 4096;\0",
        4,
        2,
        1,
        18,
    );
    must_ok(fs::write(&pe_path, pe_bytes), "写入合成 PE");

    let doc_out = run_cli(&[
        "doctor",
        "--workspace",
        ws_dir.to_string_lossy().as_ref(),
        "--weixin-dll",
        pe_path.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert!(doc_out.status.success(), "{}", combined_output(&doc_out));
    let json_text = combined_output(&doc_out);
    assert!(json_text.contains("\"4.2.1.18\""), "{json_text}");
    assert!(json_text.contains("\"cli-test-pack\""), "{json_text}");
    assert!(json_text.contains("99-broken.json"), "{json_text}");
    assert!(
        !json_text.contains("secret_pe_holder") && !json_text.contains("ws_secret_owner"),
        "doctor --json 绝不能回显本地目录路径: {json_text}"
    );

    let bad_rules = tmp.path().join("explicit_bad.json");
    must_ok(
        fs::write(&bad_rules, r#"{"schema_version":9,"pack_id":"bad"}"#),
        "写入非法规则文件",
    );
    let bad_doc = run_cli(&[
        "doctor",
        "--rules",
        bad_rules.to_string_lossy().as_ref(),
        "--json",
    ]);
    assert!(!bad_doc.status.success());
    assert!(combined_output(&bad_doc).contains("INVALID_RULE_PACK"));

    let bad_scan = run_cli(&[
        "scan-key",
        "--db-storage",
        tmp.path().to_string_lossy().as_ref(),
        "--rules",
        bad_rules.to_string_lossy().as_ref(),
    ]);
    assert!(!bad_scan.status.success());
    assert!(combined_output(&bad_scan).contains("INVALID_RULE_PACK"));
}

#[test]
fn cli_import_plaintext_roundtrips_inspect_db_and_rejects_encrypted_or_overlap() {
    let tmp = must_ok(TempDir::new(), "创建 CLI 明文直导测试目录");
    let synth_root = tmp.path().join("synth_seed");
    let synth = must_ok(
        chatfolio_core_db::synthetic::generate_synthetic_account(&synth_root),
        "生成合成明文数据库目录",
    );

    let target_ws = tmp.path().join("target_ws");
    let target_ws_s = target_ws.to_string_lossy().into_owned();
    let import_res = run_cli(&[
        "import-plaintext",
        "--source",
        synth.decrypted_db_dir.to_string_lossy().as_ref(),
        "--workspace",
        &target_ws_s,
        "--account",
        "plain_e2e_01",
        "--wxid",
        "wxid_synthetic_self",
    ]);
    assert!(
        import_res.status.success(),
        "{}",
        combined_output(&import_res)
    );
    assert!(target_ws.join("accounts/plain_e2e_01/plaintext_import.json").is_file());
    assert!(!target_ws.join("accounts/plain_e2e_01/vault.dpapi").exists());

    let inspect_res = run_cli(&[
        "inspect-db",
        "--workspace",
        &target_ws_s,
        "--account",
        "plain_e2e_01",
        "--limit",
        "5",
    ]);
    assert!(
        inspect_res.status.success(),
        "{}",
        combined_output(&inspect_res)
    );

    let export_out = tmp.path().join("plain_export_json");
    let export_res = run_cli(&[
        "export",
        "json",
        "--workspace",
        &target_ws_s,
        "--account",
        "plain_e2e_01",
        "--out",
        export_out.to_string_lossy().as_ref(),
        "--no-media",
    ]);
    assert!(
        export_res.status.success(),
        "{}",
        combined_output(&export_res)
    );
    assert!(export_out.join("manifest.json").is_file());

    let (enc_db_storage, _, _, _, _) = setup_synthetic_encrypted_db_storage(&tmp.path().join("enc"));
    let enc_import = run_cli(&[
        "import-plaintext",
        "--source",
        enc_db_storage.to_string_lossy().as_ref(),
        "--workspace",
        &target_ws_s,
        "--account",
        "plain_enc_reject",
    ]);
    assert!(!enc_import.status.success());
    assert!(combined_output(&enc_import).contains("ENCRYPTED_DB_NOT_PLAINTEXT"));

    let overlap_import = run_cli(&[
        "import-plaintext",
        "--source",
        target_ws.join("accounts/plain_e2e_01/db").to_string_lossy().as_ref(),
        "--workspace",
        &target_ws_s,
        "--account",
        "plain_overlap_reject",
    ]);
    assert!(!overlap_import.status.success());
    assert!(combined_output(&overlap_import).contains("WORKSPACE_OVERLAP"));
}

#[test]
fn cli_export_office_formats_csv_xlsx_docx_txt_and_contacts() {
    let tmp = must_ok(TempDir::new(), "创建 CLI 办公导出测试目录");
    let synth_root = tmp.path().join("synth_seed");
    let synth = must_ok(
        chatfolio_core_db::synthetic::generate_synthetic_account(&synth_root),
        "生成合成账号",
    );
    let ws_s = synth_root.join("workspace").to_string_lossy().into_owned();

    for (sub, index_name, check_zip) in [
        ("csv", "index.csv", false),
        ("xlsx", "index.xlsx", true),
        ("docx", "README.txt", false),
        ("txt", "README.txt", false),
        ("contacts", "contacts.xlsx", true),
    ] {
        let out_dir = tmp.path().join(format!("out_{sub}"));
        let res = run_cli(&[
            "export",
            sub,
            "--workspace",
            &ws_s,
            "--account",
            &synth.account_id,
            "--out",
            out_dir.to_string_lossy().as_ref(),
        ]);
        assert!(res.status.success(), "{sub}: {}", combined_output(&res));
        let index_bytes = must_ok(fs::read(out_dir.join(index_name)), "读取主索引文件");
        if sub == "csv" {
            assert!(index_bytes.starts_with(b"\xEF\xBB\xBF"), "CSV 需包含 UTF-8 BOM");
        }
        if check_zip {
            assert!(index_bytes.starts_with(b"PK\x03\x04"), "{sub} 需为 ZIP/OOXML 文件");
        }
    }
    assert!(tmp.path().join("out_contacts/contacts.csv").is_file());

    let overlap_res = run_cli(&[
        "export",
        "csv",
        "--workspace",
        &ws_s,
        "--account",
        &synth.account_id,
        "--out",
        synth.decrypted_db_dir.to_string_lossy().as_ref(),
    ]);
    assert!(!overlap_res.status.success());
}

#[test]
fn cli_stats_demo_and_workspace_modes_output_valid_json_and_summary() {
    let demo_json = run_cli(&["stats", "--demo", "--json"]);
    assert!(demo_json.status.success(), "{}", combined_output(&demo_json));
    let json_text = String::from_utf8_lossy(&demo_json.stdout);
    assert!(json_text.contains("\"account_id\": \"wxid_synthetic_self_0001\""));
    assert!(json_text.contains("\"heatmap_24x7\""));
    assert!(json_text.contains("\"word_cloud\""));
    assert!(json_text.contains("\"media_distribution\""));

    let tmp = must_ok(TempDir::new(), "创建 stats 工作区测试目录");
    let seed = must_ok(
        chatfolio_core_db::synthetic::generate_synthetic_account(tmp.path()),
        "生成合成账号",
    );
    let ws_s = tmp.path().join("workspace").to_string_lossy().into_owned();
    let ws_res = run_cli(&[
        "stats",
        "--workspace",
        &ws_s,
        "--account",
        &seed.account_id,
        "--top",
        "5",
        "--words",
        "12",
    ]);
    assert!(ws_res.status.success(), "{}", combined_output(&ws_res));
    let summary = combined_output(&ws_res);
    assert!(summary.contains("[stats] 账号: wxid_synthetic_self_0001"));
    assert!(summary.contains("总览   : 消息="));
    assert!(summary.contains("连续性 :"));
}

#[test]
fn cli_annual_report_demo_json_and_html_export() {
    let tmp = must_ok(TempDir::new(), "创建 CLI 年度报告输出目录");
    let out_s = tmp.path().join("annual_out").to_string_lossy().into_owned();
    let res = run_cli(&["annual-report", "--demo", "--year", "2025", "--out", &out_s, "--json"]);
    assert!(res.status.success(), "{}", combined_output(&res));
    let stdout = String::from_utf8_lossy(&res.stdout);
    assert!(stdout.contains("\"mode\": \"personal\""));
    assert!(stdout.contains("\"year\": 2025"));
    assert!(stdout.contains("\"schedule\""));
    assert!(stdout.contains("\"persona\""));
    assert!(
        tmp.path()
            .join("annual_out")
            .join("annual-report-2025-personal.html")
            .is_file()
    );
}

#[test]
fn cli_ai_corpus_demo_exports_chatml_sharegpt_and_prompt_bundle() {
    let tmp = must_ok(TempDir::new(), "创建 CLI AI 语料测试目录");

    let preview_res = run_cli(&["ai-corpus", "--demo", "--preview", "--json"]);
    assert!(preview_res.status.success(), "{}", combined_output(&preview_res));
    let preview_stdout = String::from_utf8_lossy(&preview_res.stdout);
    assert!(preview_stdout.contains("\"total_windows\""));
    assert!(preview_stdout.contains("\"redaction_stats\""));

    for (fmt, expected_file) in [
        ("chatml", "chatml.jsonl"),
        ("sharegpt", "sharegpt.jsonl"),
        ("prompt", "README.md"),
    ] {
        let out_dir = tmp.path().join(format!("corpus_{fmt}"));
        let res = run_cli(&[
            "ai-corpus",
            "--demo",
            "--format",
            fmt,
            "--out",
            out_dir.to_string_lossy().as_ref(),
            "--json",
        ]);
        assert!(res.status.success(), "{fmt}: {}", combined_output(&res));
        assert!(out_dir.join(expected_file).is_file(), "缺少 {expected_file}");
        assert!(out_dir.join("manifest.json").is_file());
    }
}
