//! 微信 4.x 密钥获取、强制逐库 `HMAC-SHA512` 验真、`Windows DPAPI` 保险库与外部扩展协议。

mod error;
mod external;
mod manual;
mod model;
mod rules;
mod scanner;
mod vault;
mod verify;
mod win32_ffi;

pub use error::KeyError;
pub use external::{
    DiscoveredProvider, ExternalKeyProvider, ProviderSource, discover_providers,
    load_provider_manifest,
};
pub use manual::ManualKeyProvider;
pub use chatfolio_core_crypto::{
    CryptoError, EMOTICON_AES_KEY_BYTES, KeyHex, KeyMode, KeySet, KeyVerifyStatus,
    MASTER_KEY_BYTES, OfflineEmoticonKey, OfflineV2MediaKey, ResolvedKeyMode, V2_AES_KEY_BYTES,
    normalize_rel_path,
};
pub use model::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, KeyProvider, KeyRequest,
    KeyResponse, MIN_PROCESS_READ_ACCESS, ProviderManifest,
};
pub use rules::{
    ExternalConfigCipherRule, ExternalKeyRulePack, ExternalMemoryMarkerRule,
    ExternalPeFeatureRule, KEY_RULES_DIR_NAME, KEY_RULES_SCHEMA_VERSION,
    KeyRulesDiagnosticsReport, LoadedRulePackSummary, LoadedRuleSetReport, MAX_RULE_FILE_BYTES,
    RulePackSource, WechatProbeStatus, WechatRuntimeDiagnostics, diagnose_pe_bytes,
    extract_pe_file_version, format_rules_diagnostics_json, load_effective_scan_rules,
    load_rule_pack_from_file, probe_wechat_runtime_diagnostics, version_matches_range,
};
pub use scanner::{
    CandidateKeyEncoding, ConfigCipherRule, InMemoryScanSource, MemoryMarkerRule,
    MemoryRegionSlice, MemoryScanOutcome, MemoryScanSource, PeFeatureHit, PeFeatureRule,
    PeScanSummary, PeSectionSummary, ReadOnlyMemoryScanner, ScanControl, ScanPhase, ScanProgress,
    ScanRuleSet, inspect_pe_bytes, scan_with_source, scan_with_source_controlled,
};
pub use vault::{
    AccountSourceKind, LoadedVault, VaultMetadata, VaultOfflineMediaKeys, list_vault_accounts,
    load_and_verify_vault, load_dpapi_secret, read_vault_metadata_and_media_keys,
    read_vault_metadata_and_v2_key, remove_dpapi_secret, remove_vault, save_dpapi_secret,
    save_verified_vault, secret_fingerprint_8, validate_account_id, vault_file_path,
};
pub use verify::{
    VerifiedKeySetReport, discover_db_files, find_anchor_db, verify_keyset_against_db_storage,
    verify_single_db_file,
};
pub use win32_ffi::{read_secret_all_from_stdin, read_secret_line_from_stdin};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_hex_never_leaks_plaintext_in_debug_or_display() {
        let synthetic_hex = "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
        let Ok(key) = KeyHex::from_hex(synthetic_hex) else {
            panic!("synthetic hex must parse");
        };

        let dbg = format!("{key:?}");
        let disp = format!("{key}");
        assert!(!dbg.contains("001122334455"));
        assert!(!disp.contains("89abcdef"));
        assert!(dbg.contains("REDACTED"));
        assert!(disp.starts_with("[REDACTED; fp:"));
    }

    #[test]
    fn process_access_mask_excludes_write_or_all_access() {
        const PROCESS_ALL_ACCESS: u32 = 0x001F_0FFF;
        assert_eq!(MIN_PROCESS_READ_ACCESS, 0x0410);
        assert_ne!(MIN_PROCESS_READ_ACCESS, PROCESS_ALL_ACCESS);
    }
}
