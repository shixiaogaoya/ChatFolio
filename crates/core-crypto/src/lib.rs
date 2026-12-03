//! `SQLCipher` 4 加密参数常量、脱敏密钥抽象、单页/首页校验、`WAL` 帧合并与并行增量解密引擎。

mod cipher;
mod error;
mod key;
mod patch;
mod pipeline;
pub mod test_support;
mod wal;

pub use cipher::{
    DerivedDbKeyCache, DerivedDbKeys, HMAC_SIZE, IV_SIZE, KeyVerifyStatus, decrypt_page,
    decrypt_page_into, verify_first_page, verify_first_page_file,
    verify_first_page_file_with_mode, verify_first_page_with_mode, verify_page_hmac,
};
pub use error::CryptoError;
pub use key::{
    EMOTICON_AES_KEY_BYTES, KeyHex, KeyMode, KeySet, MASTER_KEY_BYTES, OfflineEmoticonKey,
    OfflineV2MediaKey, ResolvedKeyMode, V2_AES_KEY_BYTES, normalize_rel_path,
};
pub use patch::{
    CFPATCH_MAGIC, CFPATCH_VERSION, WalPatchRecoveryReport, cfpatch_path_for,
    recover_pending_wal_patches,
};
pub use pipeline::{
    DbDecryptOutcome, DecryptAccountOptions, DecryptDbStats, DecryptManifest, DecryptSummary,
    ManifestEntry, PreparedAccountSync, SyncDbChangeReason, SyncDbDiffItem, SyncDiffPreview,
    SyncPrepareOptions, commit_prepared_account_sync, decrypt_account, decrypt_database,
    inspect_account_sync_diff, prepare_account_sync, verify_decrypted_sqlite_smoke, wal_path_for,
};
pub use wal::{
    WAL_FORMAT_VERSION, WAL_FRAME_HEADER_SIZE, WAL_HEADER_SIZE, WAL_MAGIC_BE, WAL_MAGIC_LE,
    WalDeltaFrame, WalDeltaPlan, WalDeltaResult, merge_wal_into_decrypted_file,
    parse_wal_delta_frames, wal_checksum,
};

/// `SQLCipher` 4 默认分页大小（字节）。
pub const SQLCIPHER4_PAGE_SIZE: usize = 4096;

/// `SQLCipher` 4 文件头盐值长度（字节）。
pub const SALT_SIZE: usize = 16;

/// `SQLCipher` 4 `PBKDF2-HMAC-SHA512` 迭代轮数。
pub const PBKDF2_ROUNDS: u32 = 256_000;

/// `SQLCipher` 4 每页末尾保留区字节数（16B `IV` + 64B `HMAC-SHA512`）。
pub const RESERVE_SIZE: usize = 80;

/// 解密后明文 `SQLite` 必须写回的标准文件头魔数。
pub const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// 校验第一页缓冲区是否满足 `SQLCipher` 4 最小页面尺寸要求。
pub const fn validate_first_page_len(page_len: usize) -> Result<(), CryptoError> {
    if page_len < SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: page_len,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlcipher4_constants_match_wechat4_spec() {
        assert_eq!(SQLCIPHER4_PAGE_SIZE, 4096);
        assert_eq!(SALT_SIZE, 16);
        assert_eq!(PBKDF2_ROUNDS, 256_000);
        assert_eq!(RESERVE_SIZE, 80);
        assert_eq!(SQLITE_HEADER_MAGIC.len(), 16);
    }

    #[test]
    fn reject_short_first_page() {
        let err = validate_first_page_len(512);
        assert_eq!(
            err,
            Err(CryptoError::InvalidPageLayout { actual_bytes: 512 })
        );
        assert_eq!(validate_first_page_len(SQLCIPHER4_PAGE_SIZE), Ok(()));
    }
}
