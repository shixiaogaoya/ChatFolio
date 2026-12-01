use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chatfolio_core_crypto::test_support::{
    write_synthetic_encrypted_db, write_synthetic_raw_key_encrypted_db,
};
use chatfolio_core_key::{
    AccountSourceKind, CandidateKeyEncoding, ConfigCipherRule, ExternalKeyProvider,
    InMemoryScanSource, KeyError, KeyHex, KeyMode, KeyProvider, KeyRequest, KeyResponse, KeySet,
    MIN_PROCESS_READ_ACCESS, ManualKeyProvider, MemoryMarkerRule, OfflineEmoticonKey,
    OfflineV2MediaKey, PeFeatureRule, ProviderSource, RulePackSource, ScanControl, ScanPhase,
    ScanProgress, ScanRuleSet, VaultMetadata, WechatProbeStatus, diagnose_pe_bytes,
    discover_providers, extract_pe_file_version, inspect_pe_bytes, list_vault_accounts,
    load_and_verify_vault, load_effective_scan_rules, load_rule_pack_from_file,
    probe_wechat_runtime_diagnostics, read_vault_metadata_and_media_keys,
    read_vault_metadata_and_v2_key, remove_vault, save_verified_vault, scan_with_source,
    scan_with_source_controlled, vault_file_path, version_matches_range,
};
use tempfile::tempdir;

const MASTER_HEX_A: &str = "101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f";
const PER_DB_HEX_B: &str = "a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbcbdbebf";
const PSEUDO_HEX_C: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";
const V2_AES_HEX: &str = "0102030405060708090a0b0c0d0e0f10";

fn parse_key(hex: &str) -> KeyHex {
    match KeyHex::from_hex(hex) {
        Ok(k) => k,
        Err(err) => panic!("synthetic key hex must parse: {err}"),
    }
}

fn parse_v2() -> OfflineV2MediaKey {
    match OfflineV2MediaKey::from_aes_hex_and_xor(V2_AES_HEX, 0x5a) {
        Ok(v2) => v2,
        Err(err) => panic!("synthetic v2 key must parse: {err}"),
    }
}

fn create_synthetic_db(scratch: &Path, dest: &Path, key: &KeyHex, salt_seed: u8) {
    let unique_scratch = scratch.join(format!("s_{salt_seed:02x}"));
    if let Err(err) = fs::create_dir_all(&unique_scratch) {
        panic!(
            "create_dir_all failed for {}: {err}",
            unique_scratch.display()
        );
    }
    let salt = [salt_seed; 16];
    let stmts = ["CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO t(name) VALUES ('ok');"];
    if let Err(err) = write_synthetic_encrypted_db(&unique_scratch, dest, key, salt, &stmts) {
        panic!("write_synthetic_encrypted_db failed for {}: {err}", dest.display());
    }
}

/// 构造最小合法 `PE32+`（64-bit）字节镜像，在 `.rdata` 节区中嵌入指定特征字节。
fn build_minimal_pe64_with_rdata(rdata_payload: &[u8]) -> Vec<u8> {
    const PE_OFFSET: u32 = 0x80;
    const FILE_HDR_OFFSET: usize = PE_OFFSET as usize + 4;
    const OPT_HDR_OFFSET: usize = FILE_HDR_OFFSET + 20;
    const OPT_HDR_SIZE: u16 = 0xf0;
    const SEC_HDR_OFFSET: usize = OPT_HDR_OFFSET + OPT_HDR_SIZE as usize;
    const RAW_DATA_OFFSET: u32 = 0x200;

    let total_len = RAW_DATA_OFFSET as usize + rdata_payload.len().max(0x40);
    let mut img = vec![0_u8; total_len];

    // DOS header: 'MZ' + e_lfanew
    img[0..2].copy_from_slice(b"MZ");
    img[0x3c..0x40].copy_from_slice(&PE_OFFSET.to_le_bytes());

    // PE signature
    img[PE_OFFSET as usize..PE_OFFSET as usize + 4].copy_from_slice(b"PE\0\0");

    // COFF FileHeader: Machine = AMD64 (0x8664), NumberOfSections = 1, SizeOfOptionalHeader = 0xf0
    img[FILE_HDR_OFFSET..FILE_HDR_OFFSET + 2].copy_from_slice(&0x8664_u16.to_le_bytes());
    img[FILE_HDR_OFFSET + 2..FILE_HDR_OFFSET + 4].copy_from_slice(&1_u16.to_le_bytes());
    img[FILE_HDR_OFFSET + 16..FILE_HDR_OFFSET + 18].copy_from_slice(&OPT_HDR_SIZE.to_le_bytes());
    img[FILE_HDR_OFFSET + 18..FILE_HDR_OFFSET + 20].copy_from_slice(&0x2022_u16.to_le_bytes());

    // OptionalHeader64: Magic = 0x020b (PE32+), SectionAlignment = 0x1000, FileAlignment = 0x200
    img[OPT_HDR_OFFSET..OPT_HDR_OFFSET + 2].copy_from_slice(&0x020b_u16.to_le_bytes());
    img[OPT_HDR_OFFSET + 32..OPT_HDR_OFFSET + 36].copy_from_slice(&0x1000_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 36..OPT_HDR_OFFSET + 40].copy_from_slice(&0x200_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 56..OPT_HDR_OFFSET + 60].copy_from_slice(&0x2000_u32.to_le_bytes());
    img[OPT_HDR_OFFSET + 60..OPT_HDR_OFFSET + 64].copy_from_slice(&RAW_DATA_OFFSET.to_le_bytes());
    img[OPT_HDR_OFFSET + 92..OPT_HDR_OFFSET + 96].copy_from_slice(&16_u32.to_le_bytes());

    // SectionHeader[0]: ".rdata"
    img[SEC_HDR_OFFSET..SEC_HDR_OFFSET + 6].copy_from_slice(b".rdata");
    let vsize = u32::try_from(rdata_payload.len().max(0x40)).unwrap_or(0x40);
    img[SEC_HDR_OFFSET + 8..SEC_HDR_OFFSET + 12].copy_from_slice(&vsize.to_le_bytes());
    img[SEC_HDR_OFFSET + 12..SEC_HDR_OFFSET + 16].copy_from_slice(&0x1000_u32.to_le_bytes());
    img[SEC_HDR_OFFSET + 16..SEC_HDR_OFFSET + 20].copy_from_slice(&vsize.to_le_bytes());
    img[SEC_HDR_OFFSET + 20..SEC_HDR_OFFSET + 24].copy_from_slice(&RAW_DATA_OFFSET.to_le_bytes());
    img[SEC_HDR_OFFSET + 36..SEC_HDR_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

    let raw_start = RAW_DATA_OFFSET as usize;
    img[raw_start..raw_start + rdata_payload.len()].copy_from_slice(rdata_payload);
    img
}

#[test]
fn redacted_outputs_never_leak_any_plaintext_key() {
    let key_a = parse_key(MASTER_HEX_A);
    let key_b = parse_key(PER_DB_HEX_B);
    let v2 = parse_v2();

    let mut set = KeySet::with_master_key(key_a.clone());
    set.insert_db_key("message/message_0.db", key_b.clone());
    set.v2_media_key = Some(v2.clone());

    let resp = KeyResponse {
        ok: true,
        key: Some(key_a.clone()),
        key_set: Some(set.clone()),
        error_code: None,
        message: "ok".to_owned(),
    };
    let err = KeyError::HmacVerifyFailed {
        rel_path: "contact/contact.db".to_owned(),
        key_tag: key_a.redacted_tag(),
    };

    for rendered in [
        format!("{key_a:?}"),
        format!("{key_a}"),
        format!("{v2:?}"),
        format!("{v2}"),
        format!("{set:?}"),
        format!("{set}"),
        format!("{resp:?}"),
        err.to_string(),
    ] {
        assert!(!rendered.contains("10111213"));
        assert!(!rendered.contains("28292a2b"));
        assert!(!rendered.contains("a0a1a2a3"));
        assert!(!rendered.contains("01020304"));
        assert!(rendered.contains("fp:"));
    }
    assert_eq!(MIN_PROCESS_READ_ACCESS, 0x0410);
}

#[test]
fn verification_gate_and_manual_provider_block_pseudo_and_bad_per_db_keys() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    let key_a = parse_key(MASTER_HEX_A);
    let key_b = parse_key(PER_DB_HEX_B);

    create_synthetic_db(&scratch, &db_storage.join("contact").join("contact.db"), &key_a, 0x11);
    create_synthetic_db(&scratch, &db_storage.join("message").join("message_0.db"), &key_b, 0x22);

    let req = KeyRequest::new("acc_manual", "wxid_test", db_storage.to_string_lossy().as_ref())
        .with_target_dbs(vec![
            "contact/contact.db".to_owned(),
            "message/message_0.db".to_owned(),
        ]);

    // 1. 伪主密钥被闸门拦截，且错误消息不含明文。
    let Ok(pseudo_manual) = ManualKeyProvider::from_master_hex(PSEUDO_HEX_C) else {
        panic!("valid hex length should construct ManualKeyProvider");
    };
    let err = pseudo_manual
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("pseudo key must fail verification"));
    assert_eq!(err.code(), "HMAC_VERIFY_FAILED");
    assert!(!err.to_string().contains("ffeeddcc"));

    // 2. 主密钥正确但 Per-DB 映射错误被闸门拦截。
    let mut bad_map = BTreeMap::new();
    bad_map.insert("message/message_0.db".to_owned(), MASTER_HEX_A.to_owned());
    let Ok(bad_per_db) = ManualKeyProvider::from_parts(Some(MASTER_HEX_A), &bad_map, None) else {
        panic!("from_parts must parse");
    };
    let err = bad_per_db
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("mismatched per-db key must fail"));
    assert_eq!(err.code(), "HMAC_VERIFY_FAILED");

    // 3. 映射到不存在的库名必须拦截，禁止未校验密钥放行。
    let mut missing_target_map = BTreeMap::new();
    missing_target_map.insert("message/not_exists.db".to_owned(), PER_DB_HEX_B.to_owned());
    let Ok(missing_target) =
        ManualKeyProvider::from_parts(Some(MASTER_HEX_A), &missing_target_map, None)
    else {
        panic!("from_parts must parse");
    };
    let err = missing_target
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("nonexistent target db must fail"));
    assert_eq!(err.code(), "TARGET_DB_NOT_FOUND");

    // 4. 正确主密钥 + 正确 Per-DB 映射 + 离线 V2 密钥全部通过。
    let mut good_map = BTreeMap::new();
    good_map.insert("message/message_0.db".to_owned(), PER_DB_HEX_B.to_owned());
    let Ok(good_provider) =
        ManualKeyProvider::from_parts(Some(MASTER_HEX_A), &good_map, Some((V2_AES_HEX, 0x5a)))
    else {
        panic!("from_parts must succeed");
    };
    let verified = good_provider
        .acquire_verified_keyset(&req)
        .unwrap_or_else(|e| panic!("verified manual keyset must pass: {e}"));
    assert_eq!(verified.master_key.as_ref(), Some(&key_a));
    assert_eq!(
        verified.resolve_for_db("message/message_0.db"),
        Some(&key_b)
    );
    assert!(verified.v2_media_key.is_some());

    // 5. 兼容 JSON 导入与 acquire_verified_key 入口。
    let json_payload = format!(
        r#"{{"master_key":"{MASTER_HEX_A}","db_keys":{{"message/message_0.db":"{PER_DB_HEX_B}"}},"v2_media_key":{{"aes_key_hex":"{V2_AES_HEX}","xor_key":90}}}}"#
    );
    let Ok(json_provider) = ManualKeyProvider::from_json_str(&json_payload) else {
        panic!("from_json_str must succeed");
    };
    let single = json_provider
        .acquire_verified_key(&req)
        .unwrap_or_else(|e| panic!("acquire_verified_key must succeed: {e}"));
    assert_eq!(single, key_a);
}

#[test]
fn dpapi_vault_roundtrip_multi_account_isolation_and_invalidation() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let db_alpha = dir.path().join("xwechat_local").join("db_storage");
    let offline_root = dir.path().join("offline_backup").join("xwechat_files");
    let db_offline = offline_root.join("wxid_offline").join("db_storage");

    let key_a = parse_key(MASTER_HEX_A);
    let key_b = parse_key(PER_DB_HEX_B);
    create_synthetic_db(&scratch, &db_alpha.join("contact").join("contact.db"), &key_a, 0x31);
    create_synthetic_db(
        &scratch,
        &db_offline.join("message").join("message_0.db"),
        &key_b,
        0x32,
    );

    // 未通过验真的密钥绝对不允许写入 vault.dpapi。
    let bad_meta = VaultMetadata::new(
        "wxid_alpha",
        "wxid_alpha",
        AccountSourceKind::LocalProcess,
        db_alpha.to_string_lossy().as_ref(),
    );
    let pseudo_set = KeySet::with_master_key(parse_key(PSEUDO_HEX_C));
    let err = save_verified_vault(&workspace, &bad_meta, &pseudo_set, &[])
        .err()
        .unwrap_or_else(|| panic!("pseudo key must not be saved to vault"));
    assert_eq!(err.code(), "HMAC_VERIFY_FAILED");
    let Ok(alpha_vault_path) = vault_file_path(&workspace, "wxid_alpha") else {
        panic!("vault_file_path must accept valid account_id");
    };
    assert!(!alpha_vault_path.exists());

    // 保存本机账号与离线导入账号，验证多账号隔离落盘与密文无明文残留。
    let alpha_set = KeySet::with_master_key(key_a.clone());
    save_verified_vault(&workspace, &bad_meta, &alpha_set, &[])
        .unwrap_or_else(|e| panic!("save alpha vault must pass: {e}"));

    let offline_meta = VaultMetadata::new(
        "offline_01",
        "wxid_offline",
        AccountSourceKind::OfflineDirectory,
        db_offline.to_string_lossy().as_ref(),
    )
    .with_xwechat_files_dir(offline_root.to_string_lossy().as_ref());
    let mut offline_set = KeySet::new();
    offline_set.insert_db_key("message/message_0.db", key_b.clone());
    offline_set.v2_media_key = Some(parse_v2());
    let offline_vault_path = save_verified_vault(&workspace, &offline_meta, &offline_set, &[])
        .unwrap_or_else(|e| panic!("save offline vault must pass: {e}"));

    let raw_cipher = fs::read(&offline_vault_path).unwrap_or_else(|e| panic!("read vault: {e}"));
    let cipher_lossy = String::from_utf8_lossy(&raw_cipher);
    assert!(!cipher_lossy.contains(PER_DB_HEX_B));
    assert!(!cipher_lossy.contains(V2_AES_HEX));

    let accounts = list_vault_accounts(&workspace).unwrap_or_else(|e| panic!("list accounts: {e}"));
    assert_eq!(accounts, vec!["offline_01".to_owned(), "wxid_alpha".to_owned()]);

    // 加载复用前重新过一遍首页校验，元数据完整还原。
    let loaded_offline = load_and_verify_vault(&workspace, "offline_01", None, &[])
        .unwrap_or_else(|e| panic!("load offline vault must succeed: {e}"));
    assert_eq!(
        loaded_offline.metadata.source_kind,
        AccountSourceKind::OfflineDirectory
    );
    assert_eq!(
        loaded_offline.metadata.xwechat_files_dir.as_deref(),
        Some(offline_root.to_string_lossy().as_ref())
    );
    assert_eq!(
        loaded_offline.key_set.resolve_for_db("message/message_0.db"),
        Some(&key_b)
    );
    assert!(loaded_offline.key_set.v2_media_key.is_some());

    // 若将账号 A 的 vault.dpapi 拷贝冒充账号 B，账号绑定熵会阻止解密。
    let spoofed_dir = workspace.join("accounts").join("spoofed_acc");
    fs::create_dir_all(&spoofed_dir).unwrap_or_else(|e| panic!("mkdir spoofed: {e}"));
    fs::copy(&alpha_vault_path, spoofed_dir.join("vault.dpapi"))
        .unwrap_or_else(|e| panic!("copy vault: {e}"));
    let cross_err = load_and_verify_vault(&workspace, "spoofed_acc", Some(&db_alpha), &[])
        .err()
        .unwrap_or_else(|| panic!("cross-account vault must fail"));
    assert_eq!(cross_err.code(), "DPAPI_FAILED");

    // 模拟数据库轮换/重装后缓存失效：load_and_verify_vault 自动淘汰删除 vault.dpapi。
    create_synthetic_db(&scratch, &db_alpha.join("contact").join("contact.db"), &key_b, 0x44);
    let invalid_err = load_and_verify_vault(&workspace, "wxid_alpha", None, &[])
        .err()
        .unwrap_or_else(|| panic!("rotated db must invalidate vault"));
    assert_eq!(invalid_err.code(), "VAULT_INVALIDATED");
    assert!(!alpha_vault_path.exists());

    assert!(remove_vault(&workspace, "offline_01").unwrap_or_else(|e| panic!("remove vault: {e}")));
}

#[test]
fn dpapi_vault_preserved_when_db_unavailable_or_target_missing() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let offline_root = dir.path().join("offline_backup").join("xwechat_files");
    let db_offline = offline_root.join("wxid_offline").join("db_storage");
    let db_detached = offline_root.join("wxid_offline").join("db_storage_detached");

    let key_b = parse_key(PER_DB_HEX_B);
    create_synthetic_db(
        &scratch,
        &db_offline.join("message").join("message_0.db"),
        &key_b,
        0x35,
    );

    let offline_meta = VaultMetadata::new(
        "offline_keep",
        "wxid_offline",
        AccountSourceKind::OfflineDirectory,
        db_offline.to_string_lossy().as_ref(),
    )
    .with_xwechat_files_dir(offline_root.to_string_lossy().as_ref());
    let mut offline_set = KeySet::new();
    offline_set.insert_db_key("message/message_0.db", key_b.clone());

    let vault_path = save_verified_vault(&workspace, &offline_meta, &offline_set, &[])
        .unwrap_or_else(|e| panic!("save offline vault must succeed: {e}"));
    assert!(vault_path.is_file());

    // 模拟离线盘断开或目录临时改名：应阻止返回密钥并返回 NO_DATABASE_FOUND，但保留 vault.dpapi。
    fs::rename(&db_offline, &db_detached).unwrap_or_else(|e| panic!("rename db_storage: {e}"));
    let unavailable_err = load_and_verify_vault(&workspace, "offline_keep", None, &[])
        .err()
        .unwrap_or_else(|| panic!("missing db_storage must fail verification"));
    assert_eq!(unavailable_err.code(), "NO_DATABASE_FOUND");
    assert!(vault_path.exists());

    // 恢复目录后，若指定未命中的 target_dbs，应返回 TARGET_DB_NOT_FOUND 且继续保留 vault.dpapi。
    fs::rename(&db_detached, &db_offline).unwrap_or_else(|e| panic!("restore db_storage: {e}"));
    let missing_target_err = load_and_verify_vault(
        &workspace,
        "offline_keep",
        None,
        &["message/missing_shard.db".to_owned()],
    )
    .err()
    .unwrap_or_else(|| panic!("missing target db must fail verification"));
    assert_eq!(missing_target_err.code(), "TARGET_DB_NOT_FOUND");
    assert!(vault_path.exists());

    // 目录与分片正常时，原有 vault.dpapi 可完整恢复加载并通过校验。
    let loaded = load_and_verify_vault(&workspace, "offline_keep", None, &[])
        .unwrap_or_else(|e| panic!("restored vault must load successfully: {e}"));
    assert_eq!(loaded.metadata.account_id, "offline_keep");
    assert_eq!(
        loaded.key_set.resolve_for_db("message/message_0.db"),
        Some(&key_b)
    );
}

#[test]
fn dpapi_read_vault_metadata_and_v2_key_works_without_db_storage() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let offline_root = dir.path().join("offline_backup").join("xwechat_files");
    let db_offline = offline_root.join("wxid_synthetic_offline").join("db_storage");

    let key_b = parse_key(PER_DB_HEX_B);
    create_synthetic_db(
        &scratch,
        &db_offline.join("message").join("message_0.db"),
        &key_b,
        0x36,
    );

    let meta = VaultMetadata::new(
        "offline_ro_01",
        "wxid_synthetic_offline",
        AccountSourceKind::OfflineDirectory,
        db_offline.to_string_lossy().as_ref(),
    )
    .with_xwechat_files_dir(offline_root.to_string_lossy().as_ref());
    let mut key_set = KeySet::new();
    key_set.insert_db_key("message/message_0.db", key_b);
    let expected_v2 = parse_v2();
    key_set.v2_media_key = Some(expected_v2.clone());

    let vault_path = save_verified_vault(&workspace, &meta, &key_set, &[])
        .unwrap_or_else(|e| panic!("save offline vault must succeed: {e}"));

    // 移除原始 db_storage 模拟纯离线浏览场景，read_vault_metadata_and_v2_key 仍可只读解封且不删除保险库。
    fs::remove_dir_all(&db_offline).unwrap_or_else(|e| panic!("remove db_storage failed: {e}"));
    let (loaded_meta, loaded_v2) = read_vault_metadata_and_v2_key(&workspace, "offline_ro_01")
        .unwrap_or_else(|e| panic!("read_vault_metadata_and_v2_key must succeed offline: {e}"));
    assert_eq!(loaded_meta.account_id, "offline_ro_01");
    assert_eq!(loaded_meta.wxid, "wxid_synthetic_offline");
    assert_eq!(
        loaded_meta.xwechat_files_dir.as_deref(),
        Some(offline_root.to_string_lossy().as_ref())
    );
    assert_eq!(loaded_v2.as_ref(), Some(&expected_v2));
    assert!(vault_path.is_file());
}

#[test]
fn pe_rule_scan_and_memory_injection_handle_decoy_and_real_keys() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    let key_a = parse_key(MASTER_HEX_A);
    let key_b = parse_key(PER_DB_HEX_B);

    create_synthetic_db(&scratch, &db_storage.join("contact").join("contact.db"), &key_a, 0x51);
    create_synthetic_db(&scratch, &db_storage.join("message").join("message_0.db"), &key_b, 0x52);

    let pe_bytes = build_minimal_pe64_with_rdata(b"\0\0PRAGMA key = \"x'...\";\0");
    let rules = ScanRuleSet {
        raw_window_step: 32,
        scan_aligned_raw_windows: true,
        ..ScanRuleSet::default_wechat4()
    };
    let pe_summary = inspect_pe_bytes(&pe_bytes, &rules)
        .unwrap_or_else(|e| panic!("inspect_pe_bytes must parse minimal PE64: {e}"));
    assert!(pe_summary.is_64bit);
    assert_eq!(pe_summary.hits.len(), 1);
    assert_eq!(pe_summary.hits[0].rule_name, "sqlcipher_pragma_key_literal");
    assert_eq!(pe_summary.hits[0].section_name, ".rdata");

    // 情况 A：仅含伪密钥与全零噪声，必须返回 SCAN_NOT_FOUND。
    let decoy_bytes = parse_key(PSEUDO_HEX_C);
    let mut decoy_buf = vec![0_u8; 64];
    decoy_buf[0..32].copy_from_slice(decoy_bytes.as_bytes());
    let decoy_source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes.clone())
        .with_region(0x1000_0000, decoy_buf);
    let err = scan_with_source(&decoy_source, &rules, &db_storage, None, &[])
        .err()
        .unwrap_or_else(|| panic!("decoy-only scan must return SCAN_NOT_FOUND"));
    assert_eq!(err.code(), "SCAN_NOT_FOUND");

    // 情况 B：混合伪密钥 + 真实 32B 原始密钥 + 标记前缀 64 位十六进制按库密钥。
    let mut mem_buf = Vec::new();
    mem_buf.extend_from_slice(decoy_bytes.as_bytes());
    mem_buf.extend_from_slice(key_a.as_bytes());
    mem_buf.extend_from_slice(b"  x'");
    mem_buf.extend_from_slice(PER_DB_HEX_B.as_bytes());
    mem_buf.extend_from_slice(b"'  ");

    let custom_rules = ScanRuleSet {
        pe_rules: vec![PeFeatureRule {
            name: "sqlcipher_pragma_key_literal".to_owned(),
            section_name: Some(".rdata".to_owned()),
            pattern: b"PRAGMA key".iter().copied().map(Some).collect(),
        }],
        memory_markers: vec![MemoryMarkerRule {
            name: "sqlite_hex_key_prefix".to_owned(),
            marker: b"x'".to_vec(),
            key_offset: 2,
            encoding: CandidateKeyEncoding::AsciiHex64,
        }],
        raw_window_step: 32,
        scan_aligned_raw_windows: true,
        ..ScanRuleSet::default_wechat4()
    };

    let live_like_source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_region(0x2000_0000, mem_buf);
    let outcome = scan_with_source(
        &live_like_source,
        &custom_rules,
        &db_storage,
        None,
        &["contact/contact.db".to_owned(), "message/message_0.db".to_owned()],
    )
    .unwrap_or_else(|e| panic!("scan with real synthetic keys must succeed: {e}"));

    let expected_a = key_a.with_mode(KeyMode::Passphrase);
    let expected_b = key_b.with_mode(KeyMode::Passphrase);
    assert_eq!(outcome.key_set.master_key.as_ref(), Some(&expected_a));
    assert_eq!(
        outcome.key_set.resolve_for_db("message/message_0.db"),
        Some(&expected_b)
    );
    assert!(outcome.candidates_tested >= 1);
}

fn write_mock_provider(
    base_providers_dir: &Path,
    id: &str,
    name: &str,
    exe_name: &str,
    timeout_sec: u64,
    script_body: &str,
) -> std::path::PathBuf {
    let dir = base_providers_dir.join(id);
    fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir {id}: {e}"));
    let manifest = format!(
        "{{\"schema_version\":1,\"id\":\"{id}\",\"name\":\"{name}\",\"executable\":\"{exe_name}\",\"requires_admin\":false,\"timeout_sec\":{timeout_sec}}}"
    );
    fs::write(dir.join("provider.json"), manifest)
        .unwrap_or_else(|e| panic!("write {id} manifest: {e}"));
    fs::write(dir.join(exe_name), script_body)
        .unwrap_or_else(|e| panic!("write {id} script: {e}"));
    dir
}

#[test]
fn external_provider_protocol_covers_discovery_confirmation_stdin_stdout_and_hmac_gate() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    let install_dir = dir.path().join("install");
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");

    let key_a = parse_key(MASTER_HEX_A);
    let key_b = parse_key(PER_DB_HEX_B);
    create_synthetic_db(&scratch, &db_storage.join("contact").join("contact.db"), &key_a, 0x61);
    create_synthetic_db(&scratch, &db_storage.join("message").join("message_0.db"), &key_b, 0x62);

    let ws_valid_dir = write_mock_provider(
        &workspace.join("providers"),
        "mock-valid",
        "Mock Valid Provider",
        "run.cmd",
        10,
        "@echo off\r\n<nul set /p =\"%*\" > \"%~dp0received_args.txt\"\r\npowershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0run.ps1\"\r\n",
    );
    let ps_valid = format!(
        "$in = [Console]::In.ReadToEnd()\r\n\
[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'received_stdin.json'), $in, [System.Text.UTF8Encoding]::new($false))\r\n\
Write-Output '{{\"ok\":true,\"key_hex\":\"{MASTER_HEX_A}\",\"db_keys\":{{\"message/message_0.db\":\"{PER_DB_HEX_B}\"}},\"v2_media_key\":{{\"aes_key_hex\":\"{V2_AES_HEX}\",\"xor_key\":90}}}}'\r\n"
    );
    fs::write(ws_valid_dir.join("run.ps1"), ps_valid)
        .unwrap_or_else(|e| panic!("write run.ps1: {e}"));

    write_mock_provider(
        &install_dir.join("providers"),
        "mock-valid",
        "Install Override Should Lose",
        "run.cmd",
        5,
        "@echo off\r\n",
    );
    write_mock_provider(
        &workspace.join("providers"),
        "mock-fake",
        "Mock Fake",
        "run.cmd",
        10,
        &format!("@echo off\r\necho {{\"ok\":true,\"key_hex\":\"{PSEUDO_HEX_C}\"}}\r\n"),
    );

    let discovered = discover_providers(Some(&workspace), Some(&install_dir))
        .unwrap_or_else(|e| panic!("discover_providers must succeed: {e}"));
    assert_eq!(discovered.len(), 2);

    let valid_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-valid")
        .cloned()
        .unwrap_or_else(|| panic!("mock-valid must exist"));
    assert_eq!(valid_disc.source, ProviderSource::Workspace);

    let req = KeyRequest::new("acc_ext", "wxid_ext", db_storage.to_string_lossy().as_ref())
        .with_target_dbs(vec![
            "contact/contact.db".to_owned(),
            "message/message_0.db".to_owned(),
        ]);

    // 未经用户确认时严禁拉起子进程。
    let unconfirmed = ExternalKeyProvider::new(valid_disc);
    let confirm_err = unconfirmed
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("unconfirmed external provider must fail"));
    assert_eq!(confirm_err.code(), "CONFIRMATION_REQUIRED");
    assert!(!ws_valid_dir.join("received_stdin.json").exists());

    let confirmed = unconfirmed.with_user_confirmation(true);
    let cmd = confirmed
        .build_command()
        .unwrap_or_else(|e| panic!("build_command must succeed: {e}"));
    assert_eq!(cmd.get_args().count(), 0);

    let ext_set = confirmed
        .acquire_verified_keyset(&req)
        .unwrap_or_else(|e| panic!("valid external provider must succeed: {e}"));
    assert_eq!(ext_set.master_key.as_ref(), Some(&key_a));
    assert_eq!(ext_set.resolve_for_db("message/message_0.db"), Some(&key_b));
    assert!(ext_set.v2_media_key.is_some());

    let received_args = fs::read_to_string(ws_valid_dir.join("received_args.txt"))
        .unwrap_or_else(|e| panic!("read received_args.txt: {e}"));
    assert_eq!(received_args.trim(), "");

    let received_stdin = fs::read_to_string(ws_valid_dir.join("received_stdin.json"))
        .unwrap_or_else(|e| panic!("read received_stdin.json: {e}"));
    let parsed_req: KeyRequest = serde_json::from_str(&received_stdin)
        .unwrap_or_else(|e| panic!("parse received_stdin.json: {e}"));
    assert_eq!(parsed_req.account_id, "acc_ext");
    assert_eq!(parsed_req.wxid, "wxid_ext");
    assert_eq!(parsed_req.target_dbs.len(), 2);

    let fake_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-fake")
        .cloned()
        .unwrap_or_else(|| panic!("mock-fake must exist"));
    let fake_err = ExternalKeyProvider::new(fake_disc)
        .with_user_confirmation(true)
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("fake external key must be rejected"));
    assert_eq!(fake_err.code(), "HMAC_VERIFY_FAILED");
}

#[test]
fn external_provider_enforces_timeout_exit_code_and_path_safety() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let install_dir = dir.path().join("install");
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    create_synthetic_db(
        &scratch,
        &db_storage.join("contact").join("contact.db"),
        &parse_key(MASTER_HEX_A),
        0x71,
    );

    write_mock_provider(
        &install_dir.join("providers"),
        "mock-timeout",
        "Mock Timeout",
        "sleep.cmd",
        1,
        "@echo off\r\nping -n 3 127.0.0.1 >nul\r\n",
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-nonzero",
        "Mock NonZero",
        "fail.cmd",
        5,
        &format!("@echo off\r\necho candidate_secret_{MASTER_HEX_A} 1>&2\r\nexit /b 7\r\n"),
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-rejected",
        "Mock Rejected",
        "reject.cmd",
        5,
        &format!(
            "@echo off\r\necho {{\"ok\":false,\"error_code\":\"LEAK_{MASTER_HEX_A}\",\"message\":\"secret={PER_DB_HEX_B}\"}}\r\n"
        ),
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-grandchild-pipe",
        "Mock Grandchild Pipe",
        "grandchild.cmd",
        1,
        "@echo off\r\nstart /b ping -n 6 127.0.0.1\r\nexit /b 0\r\n",
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-no-read-stdin",
        "Mock No Read Stdin",
        "noread.cmd",
        1,
        "@echo off\r\nping -n 6 127.0.0.1 >nul\r\n",
    );

    let discovered = discover_providers(None, Some(&install_dir))
        .unwrap_or_else(|e| panic!("discover_providers must succeed: {e}"));
    let req = KeyRequest::new("acc_ext", "wxid_ext", db_storage.to_string_lossy().as_ref());

    let timeout_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-timeout")
        .cloned()
        .unwrap_or_else(|| panic!("mock-timeout must exist"));
    let timeout_err = ExternalKeyProvider::new(timeout_disc)
        .with_user_confirmation(true)
        .with_timeout_override(Duration::from_millis(150))
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("slow external provider must timeout"));
    assert_eq!(timeout_err.code(), "PROVIDER_TIMEOUT");

    let nonzero_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-nonzero")
        .cloned()
        .unwrap_or_else(|| panic!("mock-nonzero must exist"));
    let exit_err = ExternalKeyProvider::new(nonzero_disc)
        .with_user_confirmation(true)
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("non-zero exit must fail"));
    assert_eq!(exit_err.code(), "PROVIDER_NON_ZERO_EXIT");
    let exit_rendered = exit_err.to_string();
    assert!(!exit_rendered.contains("candidate_secret"));
    assert!(!exit_rendered.contains(MASTER_HEX_A));

    // 校验越界路径拦截（'..'）。
    let bad_dir = dir.path().join("bad_ws").join("providers").join("bad-path");
    fs::create_dir_all(&bad_dir).unwrap_or_else(|e| panic!("mkdir bad_dir: {e}"));
    fs::write(
        bad_dir.join("provider.json"),
        r#"{"schema_version":1,"id":"bad-path","name":"Bad","executable":"../evil.cmd","requires_admin":false,"timeout_sec":5}"#,
    )
    .unwrap_or_else(|e| panic!("write bad manifest: {e}"));
    let proto_err = discover_providers(Some(&dir.path().join("bad_ws")), None)
        .err()
        .unwrap_or_else(|| panic!("parent traversal executable must be rejected"));
    assert_eq!(proto_err.code(), "PROVIDER_PROTOCOL_VIOLATION");
}

#[test]
fn external_provider_redacts_rejected_details_and_prevents_pipe_hangs() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let install_dir = dir.path().join("install");
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    create_synthetic_db(
        &scratch,
        &db_storage.join("contact").join("contact.db"),
        &parse_key(MASTER_HEX_A),
        0x72,
    );

    write_mock_provider(
        &install_dir.join("providers"),
        "mock-rejected",
        "Mock Rejected",
        "reject.cmd",
        5,
        &format!(
            "@echo off\r\necho {{\"ok\":false,\"error_code\":\"LEAK_{MASTER_HEX_A}\",\"message\":\"secret={PER_DB_HEX_B}\"}}\r\n"
        ),
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-grandchild-pipe",
        "Mock Grandchild Pipe",
        "grandchild.cmd",
        1,
        "@echo off\r\nstart /b ping -n 6 127.0.0.1\r\nexit /b 0\r\n",
    );
    write_mock_provider(
        &install_dir.join("providers"),
        "mock-no-read-stdin",
        "Mock No Read Stdin",
        "noread.cmd",
        1,
        "@echo off\r\nping -n 6 127.0.0.1 >nul\r\n",
    );

    let discovered = discover_providers(None, Some(&install_dir))
        .unwrap_or_else(|e| panic!("discover_providers must succeed: {e}"));
    let req = KeyRequest::new("acc_ext", "wxid_ext", db_storage.to_string_lossy().as_ref());

    let rejected_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-rejected")
        .cloned()
        .unwrap_or_else(|| panic!("mock-rejected must exist"));
    let rejected_err = ExternalKeyProvider::new(rejected_disc)
        .with_user_confirmation(true)
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("rejected external provider must fail"));
    assert_eq!(rejected_err.code(), "PROVIDER_REJECTED");
    let rejected_rendered = rejected_err.to_string();
    assert!(rejected_rendered.contains("PROVIDER_REPORTED_FAILURE"));
    assert!(!rejected_rendered.contains(MASTER_HEX_A));
    assert!(!rejected_rendered.contains(PER_DB_HEX_B));

    let grandchild_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-grandchild-pipe")
        .cloned()
        .unwrap_or_else(|| panic!("mock-grandchild-pipe must exist"));
    let gc_start = std::time::Instant::now();
    let gc_err = ExternalKeyProvider::new(grandchild_disc)
        .with_user_confirmation(true)
        .with_timeout_override(Duration::from_millis(200))
        .acquire_verified_keyset(&req)
        .err()
        .unwrap_or_else(|| panic!("grandchild holding stdout must timeout"));
    assert_eq!(gc_err.code(), "PROVIDER_TIMEOUT");
    assert!(gc_start.elapsed() < Duration::from_secs(3));

    let noread_disc = discovered
        .iter()
        .find(|p| p.manifest.id == "mock-no-read-stdin")
        .cloned()
        .unwrap_or_else(|| panic!("mock-no-read-stdin must exist"));
    let big_targets: Vec<String> = (0..3500)
        .map(|i| format!("message/shard_{i:04}_padding_path.db"))
        .collect();
    let big_req = KeyRequest::new("acc_ext", "wxid_ext", db_storage.to_string_lossy().as_ref())
        .with_target_dbs(big_targets);
    let stdin_start = std::time::Instant::now();
    let stdin_err = ExternalKeyProvider::new(noread_disc)
        .with_user_confirmation(true)
        .with_timeout_override(Duration::from_millis(200))
        .acquire_verified_keyset(&big_req)
        .err()
        .unwrap_or_else(|| panic!("blocked stdin write must timeout instead of hanging"));
    assert_eq!(stdin_err.code(), "PROVIDER_TIMEOUT");
    assert!(stdin_start.elapsed() < Duration::from_secs(3));
}

fn format_salt_hex(salt: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for b in salt {
        use core::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn build_synthetic_config_cipher_heap(
    mod_base: usize,
    heap_base: usize,
    salt_contact: [u8; 16],
    salt_msg: [u8; 16],
) -> Vec<u8> {
    let anchor_va = mod_base + 0x1000;
    let anchor_len: u64 = 30;
    let xor_mask = &ConfigCipherRule::default_wechat42().xor_masks[0];

    let lit_contact = format!("x'{MASTER_HEX_A}{}'", format_salt_hex(&salt_contact));
    let lit_msg = format!("x'{PER_DB_HEX_B}{}'", format_salt_hex(&salt_msg));
    let lit_decoy = format!("x'{PSEUDO_HEX_C}{}'", format_salt_hex(&[0x99_u8; 16]));

    let xor_encode = |raw: &[u8]| -> Vec<u8> {
        raw.iter()
            .enumerate()
            .map(|(i, &b)| b ^ xor_mask[i % xor_mask.len()])
            .collect()
    };

    let blob_contact_xor = xor_encode(lit_contact.as_bytes());
    let blob_msg_plain = lit_msg.as_bytes().to_vec();
    let blob_decoy_xor = xor_encode(lit_decoy.as_bytes());

    let mut heap = vec![0_u8; 0x2000];
    let entries: [(&[u8], usize, usize, usize); 3] = [
        (&blob_decoy_xor, 0x000, 0x100, 0x200),
        (&blob_contact_xor, 0x400, 0x500, 0x600),
        (&blob_msg_plain, 0x800, 0x900, 0xa00),
    ];

    for (blob, node_off, cfg_off, blob_off) in entries {
        let cfg_va = u64::try_from(heap_base + cfg_off).unwrap_or(0);
        let blob_va = u64::try_from(heap_base + blob_off).unwrap_or(0);
        let blob_len_u64 = u64::try_from(blob.len()).unwrap_or(0);
        let anchor_va_u64 = u64::try_from(anchor_va).unwrap_or(0);

        heap[node_off + 0x10..node_off + 0x18].copy_from_slice(&anchor_va_u64.to_le_bytes());
        heap[node_off + 0x18..node_off + 0x20].copy_from_slice(&anchor_len.to_le_bytes());
        heap[node_off + 0x28..node_off + 0x30].copy_from_slice(&cfg_va.to_le_bytes());
        heap[cfg_off + 0x88 + 0x08..cfg_off + 0x88 + 0x10].copy_from_slice(&blob_va.to_le_bytes());
        heap[cfg_off + 0x88 + 0x10..cfg_off + 0x88 + 0x18]
            .copy_from_slice(&blob_len_u64.to_le_bytes());
        heap[blob_off..blob_off + blob.len()].copy_from_slice(blob);
    }
    heap
}

#[test]
fn config_cipher_object_chain_scans_v42_raw_keys_and_preserves_mode_in_vault() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    let workspace = dir.path().join("workspace");

    let raw_key_contact = match KeyHex::from_raw_enc_hex(MASTER_HEX_A) {
        Ok(k) => k,
        Err(err) => panic!("raw key A parse failed: {err}"),
    };
    let raw_key_msg = match KeyHex::from_raw_enc_hex(PER_DB_HEX_B) {
        Ok(k) => k,
        Err(err) => panic!("raw key B parse failed: {err}"),
    };

    let salt_contact = [0x1a_u8; 16];
    let salt_msg = [0x2b_u8; 16];
    if let Err(err) = fs::create_dir_all(&scratch) {
        panic!("mkdir scratch failed: {err}");
    }
    if let Err(err) = write_synthetic_raw_key_encrypted_db(
        &scratch,
        &db_storage.join("contact").join("contact.db"),
        &raw_key_contact,
        salt_contact,
        &["CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO t(name) VALUES ('c');"],
    ) {
        panic!("write contact.db failed: {err}");
    }
    if let Err(err) = write_synthetic_raw_key_encrypted_db(
        &scratch,
        &db_storage.join("message").join("message_0.db"),
        &raw_key_msg,
        salt_msg,
        &["CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO t(name) VALUES ('m');"],
    ) {
        panic!("write message_0.db failed: {err}");
    }

    let anchor = b"com.Tencent.WCDB.Config.Cipher\0";
    let pe_bytes = build_minimal_pe64_with_rdata(anchor);
    let mod_base: usize = 0x1_8000_0000;
    let heap_base: usize = 0x2_0000_0000;
    let heap = build_synthetic_config_cipher_heap(mod_base, heap_base, salt_contact, salt_msg);

    let source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_module_base_addr(mod_base)
        .with_region(mod_base + 0x1000, anchor.to_vec())
        .with_region(heap_base, heap);

    let rules = ScanRuleSet::default_wechat4();
    let outcome = scan_with_source(&source, &rules, &db_storage, None, &[])
        .unwrap_or_else(|e| panic!("Config.Cipher scan must succeed: {e}"));

    assert_eq!(outcome.key_set.master_key, None);
    assert_eq!(outcome.key_set.db_keys.len(), 2);
    assert_eq!(
        outcome.key_set.resolve_for_db("contact/contact.db"),
        Some(&raw_key_contact)
    );
    assert_eq!(
        outcome.key_set.resolve_for_db("message/message_0.db"),
        Some(&raw_key_msg)
    );
    assert_eq!(
        outcome
            .key_set
            .resolve_for_db("contact/contact.db")
            .map(KeyHex::mode),
        Some(KeyMode::RawEncKey)
    );

    let meta = VaultMetadata::new(
        "v42_acc",
        "wxid_v42_test",
        AccountSourceKind::LocalProcess,
        db_storage.to_string_lossy().as_ref(),
    );
    save_verified_vault(&workspace, &meta, &outcome.key_set, &[])
        .unwrap_or_else(|e| panic!("save v42 vault must succeed: {e}"));
    let loaded = load_and_verify_vault(&workspace, "v42_acc", None, &[])
        .unwrap_or_else(|e| panic!("load v42 vault must succeed: {e}"));
    assert_eq!(loaded.key_set, outcome.key_set);
    assert_eq!(
        loaded
            .key_set
            .resolve_for_db("message/message_0.db")
            .map(KeyHex::mode),
        Some(KeyMode::RawEncKey)
    );
}

#[test]
fn incomplete_config_cipher_scan_is_rejected_while_explicit_target_succeeds() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage_raw = dir.path().join("db_storage_raw");

    let raw_key_contact =
        KeyHex::from_raw_enc_hex(MASTER_HEX_A).unwrap_or_else(|e| panic!("key A failed: {e}"));
    let raw_key_msg =
        KeyHex::from_raw_enc_hex(PER_DB_HEX_B).unwrap_or_else(|e| panic!("key B failed: {e}"));

    let salt_contact = [0x3c_u8; 16];
    let salt_msg = [0x4d_u8; 16];
    if let Err(err) = fs::create_dir_all(&scratch) {
        panic!("mkdir scratch failed: {err}");
    }
    for (rel, key, salt, sql) in [
        (
            "contact/contact.db",
            &raw_key_contact,
            salt_contact,
            "CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);",
        ),
        (
            "message/message_0.db",
            &raw_key_msg,
            salt_msg,
            "CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (2);",
        ),
    ] {
        if let Err(err) =
            write_synthetic_raw_key_encrypted_db(&scratch, &db_storage_raw.join(rel), key, salt, &[sql])
        {
            panic!("write synthetic raw db {rel} failed: {err}");
        }
    }

    // 构造仅含 contact/contact.db 的 Config.Cipher 节点（缺失 message/message_0.db）。
    let anchor = b"com.Tencent.WCDB.Config.Cipher\0";
    let pe_bytes = build_minimal_pe64_with_rdata(anchor);
    let mod_base: usize = 0x1_8000_0000;
    let heap_base: usize = 0x2_0000_0000;
    let xor_mask = &ConfigCipherRule::default_wechat42().xor_masks[0];
    let lit_contact = format!("x'{MASTER_HEX_A}{}'", format_salt_hex(&salt_contact));
    let blob_contact_xor: Vec<u8> = lit_contact
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ xor_mask[i % xor_mask.len()])
        .collect();

    let mut partial_heap = vec![0_u8; 0x1000];
    let cfg_va = u64::try_from(heap_base + 0x100).unwrap_or(0);
    let blob_va = u64::try_from(heap_base + 0x200).unwrap_or(0);
    let blob_len_u64 = u64::try_from(blob_contact_xor.len()).unwrap_or(0);
    let anchor_va_u64 = u64::try_from(mod_base + 0x1000).unwrap_or(0);
    partial_heap[0x10..0x18].copy_from_slice(&anchor_va_u64.to_le_bytes());
    partial_heap[0x18..0x20].copy_from_slice(&30_u64.to_le_bytes());
    partial_heap[0x28..0x30].copy_from_slice(&cfg_va.to_le_bytes());
    partial_heap[0x100 + 0x88 + 0x08..0x100 + 0x88 + 0x10].copy_from_slice(&blob_va.to_le_bytes());
    partial_heap[0x100 + 0x88 + 0x10..0x100 + 0x88 + 0x18]
        .copy_from_slice(&blob_len_u64.to_le_bytes());
    partial_heap[0x200..0x200 + blob_contact_xor.len()].copy_from_slice(&blob_contact_xor);

    let partial_source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_module_base_addr(mod_base)
        .with_region(mod_base + 0x1000, anchor.to_vec())
        .with_region(heap_base, partial_heap);
    let rules = ScanRuleSet::default_wechat4();

    // 1. target_dbs 为空时，部分命中必须被拒绝，且错误诊断不得包含明文密钥。
    let err = scan_with_source(&partial_source, &rules, &db_storage_raw, None, &[])
        .err()
        .unwrap_or_else(|| panic!("incomplete Config.Cipher scan must fail"));
    assert_eq!(err.code(), "SCAN_NOT_FOUND");
    let err_msg = err.to_string();
    assert!(err_msg.contains("message/message_0.db"));
    assert!(!err_msg.contains(MASTER_HEX_A));
    assert!(!err_msg.contains(PER_DB_HEX_B));

    // 2. 显式仅扫描已命中的 contact/contact.db 时允许成功，且只返回该库 RawEncKey。
    let explicit_ok = scan_with_source(
        &partial_source,
        &rules,
        &db_storage_raw,
        None,
        &["contact/contact.db".to_owned()],
    )
    .unwrap_or_else(|e| panic!("explicit matched target scan should succeed: {e}"));
    assert_eq!(explicit_ok.key_set.db_keys.len(), 1);
    assert_eq!(
        explicit_ok.key_set.resolve_for_db("contact/contact.db"),
        Some(&raw_key_contact)
    );

    // 3. 传统扫描仅命中 contact/contact.db、缺失 message/message_0.db 时同样必须拒绝。
    let db_storage_legacy = dir.path().join("db_storage_legacy");
    let pass_a = parse_key(MASTER_HEX_A);
    let pass_b = parse_key(PER_DB_HEX_B);
    create_synthetic_db(&scratch, &db_storage_legacy.join("contact/contact.db"), &pass_a, 0x55);
    create_synthetic_db(
        &scratch,
        &db_storage_legacy.join("message/message_0.db"),
        &pass_b,
        0x66,
    );

    let legacy_source = InMemoryScanSource::new()
        .with_region(0x3000_0000, format!("x'{MASTER_HEX_A}'").into_bytes());
    let legacy_err = scan_with_source(&legacy_source, &rules, &db_storage_legacy, None, &[])
        .err()
        .unwrap_or_else(|| panic!("incomplete legacy scan must also fail"));
    assert_eq!(legacy_err.code(), "SCAN_NOT_FOUND");
    assert!(legacy_err.to_string().contains("message/message_0.db"));
}

#[test]
fn legacy_fallback_keeps_independent_budget_after_noisy_config_cipher() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");

    let master_key = parse_key(MASTER_HEX_A);
    create_synthetic_db(
        &scratch,
        &db_storage.join("contact/contact.db"),
        &master_key,
        0x71,
    );
    create_synthetic_db(
        &scratch,
        &db_storage.join("message/message_0.db"),
        &master_key,
        0x72,
    );

    let anchor = b"com.Tencent.WCDB.Config.Cipher\0";
    let pe_bytes = build_minimal_pe64_with_rdata(anchor);
    let mod_base: usize = 0x1_8000_0000;
    let heap_base: usize = 0x2_0000_0000;
    let xor_mask = &ConfigCipherRule::default_wechat42().xor_masks[0];
    let lit_decoy = format!("x'{PSEUDO_HEX_C}{}'", format_salt_hex(&[0x99_u8; 16]));
    let blob_decoy_xor: Vec<u8> = lit_decoy
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ xor_mask[i % xor_mask.len()])
        .collect();

    let mut noisy_heap = vec![0_u8; 0x1000];
    let cfg_va = u64::try_from(heap_base + 0x100).unwrap_or(0);
    let blob_va = u64::try_from(heap_base + 0x200).unwrap_or(0);
    let blob_len_u64 = u64::try_from(blob_decoy_xor.len()).unwrap_or(0);
    let anchor_va_u64 = u64::try_from(mod_base + 0x1000).unwrap_or(0);
    noisy_heap[0x10..0x18].copy_from_slice(&anchor_va_u64.to_le_bytes());
    noisy_heap[0x18..0x20].copy_from_slice(&30_u64.to_le_bytes());
    noisy_heap[0x28..0x30].copy_from_slice(&cfg_va.to_le_bytes());
    noisy_heap[0x100 + 0x88 + 0x08..0x100 + 0x88 + 0x10].copy_from_slice(&blob_va.to_le_bytes());
    noisy_heap[0x100 + 0x88 + 0x10..0x100 + 0x88 + 0x18]
        .copy_from_slice(&blob_len_u64.to_le_bytes());
    noisy_heap[0x200..0x200 + blob_decoy_xor.len()].copy_from_slice(&blob_decoy_xor);

    let source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_module_base_addr(mod_base)
        .with_region(mod_base + 0x1000, anchor.to_vec())
        .with_region(heap_base, noisy_heap)
        .with_region(0x3000_0000, format!("x'{MASTER_HEX_A}'").into_bytes());

    let rules = ScanRuleSet {
        max_pbkdf2_candidates: 2,
        ..ScanRuleSet::default_wechat4()
    };
    let outcome = scan_with_source(&source, &rules, &db_storage, None, &[])
        .unwrap_or_else(|e| panic!("legacy fallback must keep independent budget: {e}"));

    assert_eq!(
        outcome.key_set.master_key,
        Some(master_key.with_mode(KeyMode::Passphrase))
    );
    assert!(outcome.candidates_tested >= 3);
}

#[test]
fn scan_with_source_controlled_aborts_immediately_when_cancelled() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");

    let key = parse_key(MASTER_HEX_A);
    create_synthetic_db(&scratch, &db_storage.join("contact/contact.db"), &key, 0x81);

    let source = InMemoryScanSource::new()
        .with_region(0x3000_0000, format!("x'{MASTER_HEX_A}'").into_bytes());
    let rules = ScanRuleSet::default_wechat4();
    let cancelled = AtomicBool::new(true);
    let control = ScanControl::with_cancel_and_progress(Some(&cancelled), None);

    let err = scan_with_source_controlled(&source, &rules, &db_storage, None, &[], &control)
        .err()
        .unwrap_or_else(|| panic!("pre-cancelled scan must return SCAN_CANCELLED"));
    assert_eq!(err.code(), "SCAN_CANCELLED");
    assert_eq!(err, KeyError::ScanCancelled { tested: 0 });
}

#[test]
fn scan_with_source_controlled_bounds_pbkdf2_globally_and_reports_mismatch_hint() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");

    let key = parse_key(MASTER_HEX_A);
    for (rel, seed) in [
        ("contact/contact.db", 0x91_u8),
        ("session/session.db", 0x92_u8),
        ("message/message_0.db", 0x93_u8),
    ] {
        create_synthetic_db(&scratch, &db_storage.join(rel), &key, seed);
    }

    let anchor = b"com.Tencent.WCDB.Config.Cipher\0";
    let pe_bytes = build_minimal_pe64_with_rdata(anchor);
    let mod_base: usize = 0x1_8000_0000;
    let heap_base: usize = 0x2_0000_0000;
    let xor_mask = &ConfigCipherRule::default_wechat42().xor_masks[0];
    let lit_decoy = format!("x'{PSEUDO_HEX_C}{}'", format_salt_hex(&[0x99_u8; 16]));
    let blob_decoy_xor: Vec<u8> = lit_decoy
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ xor_mask[i % xor_mask.len()])
        .collect();

    let mut noisy_heap = vec![0_u8; 0x1000];
    let cfg_va = u64::try_from(heap_base + 0x100).unwrap_or(0);
    let blob_va = u64::try_from(heap_base + 0x200).unwrap_or(0);
    let blob_len_u64 = u64::try_from(blob_decoy_xor.len()).unwrap_or(0);
    let anchor_va_u64 = u64::try_from(mod_base + 0x1000).unwrap_or(0);
    noisy_heap[0x10..0x18].copy_from_slice(&anchor_va_u64.to_le_bytes());
    noisy_heap[0x18..0x20].copy_from_slice(&30_u64.to_le_bytes());
    noisy_heap[0x28..0x30].copy_from_slice(&cfg_va.to_le_bytes());
    noisy_heap[0x100 + 0x88 + 0x08..0x100 + 0x88 + 0x10].copy_from_slice(&blob_va.to_le_bytes());
    noisy_heap[0x100 + 0x88 + 0x10..0x100 + 0x88 + 0x18]
        .copy_from_slice(&blob_len_u64.to_le_bytes());
    noisy_heap[0x200..0x200 + blob_decoy_xor.len()].copy_from_slice(&blob_decoy_xor);

    let mut noise_ascii = String::new();
    for idx in 0..16_u8 {
        use core::fmt::Write as _;
        let _ = write!(noise_ascii, " {:02x}{} ", idx, "aa".repeat(31));
    }

    let source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_module_base_addr(mod_base)
        .with_region(mod_base + 0x1000, anchor.to_vec())
        .with_region(heap_base, noisy_heap)
        .with_region(0x3000_0000, noise_ascii.into_bytes());

    let rules = ScanRuleSet {
        max_pbkdf2_candidates: 4,
        ..ScanRuleSet::default_wechat4()
    };

    let events: Arc<Mutex<Vec<ScanProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let on_progress = move |progress: ScanProgress| {
        if let Ok(mut guard) = events_sink.lock() {
            guard.push(progress);
        }
    };
    let control = ScanControl::with_cancel_and_progress(None, Some(&on_progress));

    let err = scan_with_source_controlled(&source, &rules, &db_storage, None, &[], &control)
        .err()
        .unwrap_or_else(|| panic!("mismatched process must return SCAN_NOT_FOUND"));
    assert_eq!(err.code(), "SCAN_NOT_FOUND");
    let msg = err.to_string();
    assert!(msg.contains("Config.Cipher"), "unexpected msg: {msg}");

    let recorded = events
        .lock()
        .unwrap_or_else(|e| panic!("lock events failed: {e}"));
    assert!(recorded.iter().any(|p| p.phase == ScanPhase::ConfigCipher));
    assert!(
        recorded
            .iter()
            .any(|p| p.phase == ScanPhase::LegacyPbkdf2Fallback && p.candidates_budget == Some(4))
    );
    // 确认未对 3 个库重复叠加 PBKDF2 预算（仅单次预算上限）。
    let max_pbkdf2_seen = recorded
        .iter()
        .filter(|p| p.phase == ScanPhase::LegacyPbkdf2Fallback)
        .map(|p| p.candidates_tested)
        .max()
        .unwrap_or(0);
    assert!(
        max_pbkdf2_seen <= 60,
        "unexpectedly high tested count: {max_pbkdf2_seen}"
    );
}

#[test]
fn external_provider_rejects_root_and_drive_relative_executable_paths() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    for (idx, bad_exec) in [r"\Windows\System32\cmd.exe", "C:evil.exe", "/bin/sh"].iter().enumerate() {
        let pdir = workspace.join("providers").join(format!("bad_{idx}"));
        if let Err(err) = fs::create_dir_all(&pdir) {
            panic!("mkdir provider failed: {err}");
        }
        let manifest = format!(
            r#"{{
  "id": "bad_{idx}",
  "name": "Bad Provider {idx}",
  "version": "1.0.0",
  "executable": "{}"
}}"#,
            bad_exec.replace('\\', r"\\")
        );
        if let Err(err) = fs::write(pdir.join("provider.json"), manifest) {
            panic!("write provider.json failed: {err}");
        }
        let err = discover_providers(Some(&workspace), None)
            .err()
            .unwrap_or_else(|| panic!("bad executable `{bad_exec}` must be rejected"));
        assert_eq!(err.code(), "PROVIDER_PROTOCOL_VIOLATION");
        let _ = fs::remove_dir_all(&pdir);
    }
}

#[test]
fn legacy_pbkdf2_scan_preserves_passphrase_mode() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let scratch = dir.path().join("scratch");
    if let Err(err) = fs::create_dir_all(&scratch) {
        panic!("mkdir scratch failed: {err}");
    }
    let db_storage = dir.path().join("db_storage");
    let master_key = KeyHex::from_passphrase_hex(MASTER_HEX_A)
        .unwrap_or_else(|e| panic!("parse key A failed: {e}"));
    let per_db_key = KeyHex::from_passphrase_hex(PER_DB_HEX_B)
        .unwrap_or_else(|e| panic!("parse key B failed: {e}"));

    if let Err(err) = write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("contact").join("contact.db"),
        &master_key,
        [0x11_u8; 16],
        &["CREATE TABLE t(id INTEGER PRIMARY KEY);"],
    ) {
        panic!("write contact.db failed: {err}");
    }
    if let Err(err) = write_synthetic_encrypted_db(
        &scratch,
        &db_storage.join("message").join("message_0.db"),
        &per_db_key,
        [0x22_u8; 16],
        &["CREATE TABLE t(id INTEGER PRIMARY KEY);"],
    ) {
        panic!("write message_0.db failed: {err}");
    }

    let source = InMemoryScanSource::new()
        .with_region(0x1000_0000, format!("{MASTER_HEX_A} {PER_DB_HEX_B}").into_bytes());
    let rules = ScanRuleSet::default_wechat4();
    let outcome = scan_with_source(&source, &rules, &db_storage, None, &[])
        .unwrap_or_else(|e| panic!("legacy scan must succeed: {e}"));

    assert_eq!(
        outcome.key_set.master_key.as_ref().map(KeyHex::mode),
        Some(KeyMode::Passphrase)
    );
    assert_eq!(
        outcome
            .key_set
            .resolve_for_db("message/message_0.db")
            .map(KeyHex::mode),
        Some(KeyMode::Passphrase)
    );
}

#[test]
fn manual_emoticon_key_persists_across_dpapi_vault_offline_read() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("offline").join("db_storage");

    let key_a = parse_key(MASTER_HEX_A);
    create_synthetic_db(
        &scratch,
        &db_storage.join("contact").join("contact.db"),
        &key_a,
        0x44,
    );

    let emoticon_hex = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let provider = ManualKeyProvider::from_parts_with_emoticon(
        Some(MASTER_HEX_A),
        &BTreeMap::new(),
        Some((V2_AES_HEX, 0x3C)),
        Some(emoticon_hex),
    )
    .unwrap_or_else(|e| panic!("manual provider with emoticon key failed: {e}"));

    let verified_ks = provider
        .acquire_verified_keyset(&KeyRequest::new(
            "offline_em_01",
            "wxid_synthetic_em",
            db_storage.to_string_lossy().as_ref(),
        ))
        .unwrap_or_else(|e| panic!("verify manual keyset failed: {e}"));
    let expected_em = OfflineEmoticonKey::from_aes_hex(emoticon_hex)
        .unwrap_or_else(|e| panic!("parse expected emoticon key failed: {e}"));
    assert_eq!(verified_ks.emoticon_key.as_ref(), Some(&expected_em));

    let meta = VaultMetadata::new(
        "offline_em_01",
        "wxid_synthetic_em",
        AccountSourceKind::ManualImport,
        db_storage.to_string_lossy().as_ref(),
    );
    save_verified_vault(&workspace, &meta, &verified_ks, &[])
        .unwrap_or_else(|e| panic!("save vault failed: {e}"));

    fs::remove_dir_all(&db_storage).unwrap_or_else(|e| panic!("remove db_storage failed: {e}"));
    let (_loaded_meta, media_keys) = read_vault_metadata_and_media_keys(&workspace, "offline_em_01")
        .unwrap_or_else(|e| panic!("read offline media keys failed: {e}"));
    assert_eq!(media_keys.emoticon_key.as_ref(), Some(&expected_em));
    assert_eq!(
        media_keys.emoticon_key.as_ref().map(OfflineEmoticonKey::redacted_tag),
        Some(expected_em.redacted_tag())
    );
}

fn build_synthetic_vs_fixed_file_info(major: u16, minor: u16, build: u16, rev: u16) -> Vec<u8> {
    let mut rsrc = Vec::with_capacity(80);
    rsrc.extend_from_slice(b"\x00\x00VS_VERSION_INFO\x00\x00");
    // VS_FIXEDFILEINFO (52 bytes): dwSignature = 0xFEEF04BD, dwStrucVersion = 0x00010000
    rsrc.extend_from_slice(&[0xBD, 0x04, 0xEF, 0xFE]);
    rsrc.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
    let ver_high = (u32::from(major) << 16) | u32::from(minor);
    let ver_low = (u32::from(build) << 16) | u32::from(rev);
    rsrc.extend_from_slice(&ver_high.to_le_bytes());
    rsrc.extend_from_slice(&ver_low.to_le_bytes());
    rsrc.extend_from_slice(&ver_high.to_le_bytes());
    rsrc.extend_from_slice(&ver_low.to_le_bytes());
    rsrc.resize(rsrc.len() + 36, 0);
    rsrc
}

fn build_minimal_pe64_with_rdata_and_rsrc(rdata_payload: &[u8], rsrc_payload: &[u8]) -> Vec<u8> {
    const PE_OFFSET: u32 = 0x80;
    const FILE_HDR_OFFSET: usize = PE_OFFSET as usize + 4;
    const OPT_HDR_OFFSET: usize = FILE_HDR_OFFSET + 20;
    const OPT_HDR_SIZE: u16 = 0xf0;
    const SEC0_OFFSET: usize = OPT_HDR_OFFSET + OPT_HDR_SIZE as usize;
    const SEC1_OFFSET: usize = SEC0_OFFSET + 40;
    const RAW0_OFFSET: u32 = 0x400;

    let rdata_size = rdata_payload.len().max(0x40);
    let raw1_offset_usize = RAW0_OFFSET as usize + ((rdata_size + 0x1ff) & !0x1ff);
    let rsrc_size = rsrc_payload.len().max(0x40);
    let total_len = raw1_offset_usize + rsrc_size;
    let mut img = vec![0_u8; total_len];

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

    // SectionHeader[0]: ".rdata"
    let rdata_len_u32 = u32::try_from(rdata_size).unwrap_or(0x40);
    img[SEC0_OFFSET..SEC0_OFFSET + 6].copy_from_slice(b".rdata");
    img[SEC0_OFFSET + 8..SEC0_OFFSET + 12].copy_from_slice(&rdata_len_u32.to_le_bytes());
    img[SEC0_OFFSET + 12..SEC0_OFFSET + 16].copy_from_slice(&0x1000_u32.to_le_bytes());
    img[SEC0_OFFSET + 16..SEC0_OFFSET + 20].copy_from_slice(&rdata_len_u32.to_le_bytes());
    img[SEC0_OFFSET + 20..SEC0_OFFSET + 24].copy_from_slice(&RAW0_OFFSET.to_le_bytes());
    img[SEC0_OFFSET + 36..SEC0_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

    // SectionHeader[1]: ".rsrc"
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
    img[raw1_offset_usize..raw1_offset_usize + rsrc_payload.len()].copy_from_slice(rsrc_payload);
    img
}

fn prepare_layered_rule_fixture(install_dir: &Path, workspace: &Path) {
    fs::write(
        install_dir.join("key-rules/01-install.json"),
        r#"{
            "schema_version": 1,
            "pack_id": "install-custom",
            "config_cipher_rules": [{
                "name": "wx4_custom_v49",
                "anchor_string": "com.Tencent.WCDB.Custom49",
                "node_back_offset": 16,
                "config_ptr_offset": 40,
                "blob_object_offset": 16,
                "blob_ptr_offset": 8,
                "blob_len_offset": 16,
                "xor_masks_hex": ["ff"]
            }]
        }"#,
    )
    .unwrap_or_else(|e| panic!("write install rule failed: {e}"));
    fs::write(install_dir.join("key-rules/99-broken.json"), "{ not json")
        .unwrap_or_else(|e| panic!("write broken rule failed: {e}"));
    fs::write(
        workspace.join("key-rules/10-ws.json"),
        r#"{
            "schema_version": 1,
            "pack_id": "ws-override",
            "config_cipher_rules": [{
                "name": "wx4_custom_v49",
                "min_version": "4.9.0.0",
                "max_version": "4.9.x",
                "anchor_string": "com.Tencent.WCDB.Custom49",
                "node_back_offset": 16,
                "config_ptr_offset": 40,
                "blob_object_offset": 136,
                "blob_ptr_offset": 8,
                "blob_len_offset": 16,
                "xor_masks_hex": ["55"]
            }],
            "pe_rules": [{
                "name": "custom_v49_pe",
                "section_name": ".rdata",
                "pattern_ascii": "com.Tencent.WCDB.Custom49"
            }]
        }"#,
    )
    .unwrap_or_else(|e| panic!("write workspace rule failed: {e}"));
}

#[test]
fn external_rule_pack_overrides_builtin_and_scans_with_hmac_gate() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let install_dir = dir.path().join("install");
    let workspace = dir.path().join("workspace");
    let scratch = dir.path().join("scratch");
    let db_storage = dir.path().join("db_storage");
    fs::create_dir_all(install_dir.join("key-rules"))
        .unwrap_or_else(|e| panic!("create install key-rules failed: {e}"));
    fs::create_dir_all(workspace.join("key-rules"))
        .unwrap_or_else(|e| panic!("create workspace key-rules failed: {e}"));
    fs::create_dir_all(scratch.join("raw"))
        .unwrap_or_else(|e| panic!("create scratch/raw failed: {e}"));
    fs::create_dir_all(db_storage.join("contact"))
        .unwrap_or_else(|e| panic!("create db_storage/contact failed: {e}"));

    let key = parse_key(MASTER_HEX_A);
    write_synthetic_raw_key_encrypted_db(
        &scratch.join("raw"),
        &db_storage.join("contact/contact.db"),
        &key,
        [0x66; 16],
        &["CREATE TABLE t(id INTEGER PRIMARY KEY);"],
    )
    .unwrap_or_else(|e| panic!("write raw encrypted db failed: {e}"));

    prepare_layered_rule_fixture(&install_dir, &workspace);

    let loaded = load_effective_scan_rules(Some(&workspace), Some(&install_dir), None)
        .unwrap_or_else(|e| panic!("load_effective_scan_rules failed: {e}"));
    assert_eq!(loaded.warnings.len(), 1);
    assert!(loaded.packs.iter().any(|p| p.pack_id == "ws-override"));

    let invalid_path = dir.path().join("bad_schema.json");
    fs::write(&invalid_path, r#"{"schema_version":99,"pack_id":"bad"}"#)
        .unwrap_or_else(|e| panic!("write invalid schema failed: {e}"));
    let err = load_rule_pack_from_file(&invalid_path, RulePackSource::Explicit)
        .err()
        .unwrap_or_else(|| panic!("bad schema_version must return InvalidRulePack"));
    assert_eq!(err.code(), "INVALID_RULE_PACK");

    let anchor = b"com.Tencent.WCDB.Custom49\0";
    let pe_bytes = build_minimal_pe64_with_rdata(anchor);
    let mod_base: usize = 0x1_8000_0000;
    let heap_base: usize = 0x2_0000_0000;
    let blob_plain = format!("x'{MASTER_HEX_A}{}'", format_salt_hex(&[0x66_u8; 16]));
    let blob_masked: Vec<u8> = blob_plain.as_bytes().iter().map(|b| b ^ 0x55_u8).collect();

    let mut heap = vec![0_u8; 0x1000];
    heap[0x10..0x18].copy_from_slice(&(mod_base as u64 + 0x1000).to_le_bytes());
    heap[0x18..0x20].copy_from_slice(&25_u64.to_le_bytes());
    heap[0x28..0x30].copy_from_slice(&(heap_base as u64 + 0x100).to_le_bytes());
    heap[0x100 + 0x88 + 0x08..0x100 + 0x88 + 0x10]
        .copy_from_slice(&(heap_base as u64 + 0x200).to_le_bytes());
    heap[0x100 + 0x88 + 0x10..0x100 + 0x88 + 0x18]
        .copy_from_slice(&(blob_masked.len() as u64).to_le_bytes());
    heap[0x200..0x200 + blob_masked.len()].copy_from_slice(&blob_masked);

    let source = InMemoryScanSource::new()
        .with_pe_bytes(pe_bytes)
        .with_module_base_addr(mod_base)
        .with_region(mod_base + 0x1000, anchor.to_vec())
        .with_region(heap_base, heap);

    let outcome = scan_with_source(&source, &loaded.rules, &db_storage, None, &[])
        .unwrap_or_else(|e| panic!("scan with merged external rules failed: {e}"));
    assert_eq!(
        outcome.key_set.resolve_for_db("contact/contact.db"),
        Some(&key.with_mode(KeyMode::RawEncKey))
    );
}

#[test]
fn pe_version_and_runtime_diagnostics_redact_sensitive_info() {
    let dir = tempdir().unwrap_or_else(|e| panic!("tempdir failed: {e}"));
    let anchor = b"com.Tencent.WCDB.Config.Cipher\0PRAGMA cipher_page_size = 4096;\0";
    let rsrc = build_synthetic_vs_fixed_file_info(4, 2, 1, 18);
    let pe_bytes = build_minimal_pe64_with_rdata_and_rsrc(anchor, &rsrc);

    assert_eq!(extract_pe_file_version(&pe_bytes).as_deref(), Some("4.2.1.18"));
    assert!(version_matches_range("4.2.1.18", Some("4.1.0"), Some("4.2.x")));
    assert!(!version_matches_range("4.0.9.1", Some("4.1.0"), None));

    let rules = ScanRuleSet::default_wechat4();
    let diag = diagnose_pe_bytes(&pe_bytes, &rules)
        .unwrap_or_else(|e| panic!("diagnose_pe_bytes failed: {e}"));
    assert_eq!(diag.status, WechatProbeStatus::PeFileProbed);
    assert_eq!(diag.is_64bit, Some(true));
    assert_eq!(diag.detected_version.as_deref(), Some("4.2.1.18"));
    assert_ne!(diag.matched_pe_rules, Vec::<String>::new());
    assert_ne!(diag.compatible_config_cipher_rules, Vec::<String>::new());

    let pe_file = dir.path().join("secret_username_dir_Weixin.dll");
    fs::write(&pe_file, &pe_bytes).unwrap_or_else(|e| panic!("write pe file failed: {e}"));
    let probed = probe_wechat_runtime_diagnostics(&rules, Some(&pe_file));
    assert_eq!(probed.status, WechatProbeStatus::PeFileProbed);
    assert_eq!(probed.detected_version.as_deref(), Some("4.2.1.18"));
    let json = serde_json::to_string(&probed).unwrap_or_else(|e| panic!("serialize diag failed: {e}"));
    assert!(!json.contains("secret_username_dir"));
    assert!(!json.contains("C:\\"));
}
