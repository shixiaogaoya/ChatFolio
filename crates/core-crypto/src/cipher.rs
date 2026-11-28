//! `SQLCipher` 4 逐库密钥派生、首页快验与单页 `HMAC-SHA512` / `AES-256-CBC` 解密。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use aes::Aes256;
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha512;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::CryptoError;
use crate::key::{KeyHex, KeyMode, ResolvedKeyMode};
use crate::{
    PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC,
    validate_first_page_len,
};

type HmacSha512 = Hmac<Sha512>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;

/// 单页末尾 `HMAC-SHA512` 校验标签长度（字节）。
pub const HMAC_SIZE: usize = 64;

/// 单页末尾 `AES-256-CBC` `IV` 长度（字节）。
pub const IV_SIZE: usize = 16;

const HMAC_COVER_END: usize = SQLCIPHER4_PAGE_SIZE - HMAC_SIZE; // 4032
const PAYLOAD_END: usize = SQLCIPHER4_PAGE_SIZE - RESERVE_SIZE; // 4016

/// 数据库首页密钥校验状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerifyStatus {
    /// 已通过数据库真实首页 `HMAC-SHA512` 校验。
    Verified,
    /// 未通过校验。
    Rejected,
}

/// 单个数据库的派生加密密钥与 `HMAC` 校验密钥，离开作用域自动清零。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct DerivedDbKeys {
    enc_key: [u8; 32],
    mac_key: [u8; 32],
}

impl DerivedDbKeys {
    /// 使用 32 字节原始密钥与 16 字节首页 `salt` 派生 `enc_key`（256,000 轮）与 `mac_key`（2 轮）。
    #[must_use]
    pub fn derive(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        Self::derive_from_passphrase(key, salt)
    }

    /// `Passphrase` 模式：使用 32 字节口令与 16 字节 `salt` 执行 256,000 轮 `PBKDF2-HMAC-SHA512`
    /// 派生 `enc_key`，并再执行 2 轮派生 `mac_key`。
    #[must_use]
    pub fn derive_from_passphrase(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        let mut enc_key = [0_u8; 32];
        pbkdf2_hmac::<Sha512>(key.as_bytes(), salt, PBKDF2_ROUNDS, &mut enc_key);
        Self::from_enc_key_and_salt(enc_key, salt)
    }

    /// `RawEncKey` 模式：跳过 256,000 轮 `PBKDF2`，直接以 32 字节密钥作为 `enc_key`
    /// 并结合 `salt ^ 0x3a` 执行 2 轮 `PBKDF2-HMAC-SHA512` 派生 `mac_key`。
    #[must_use]
    pub fn from_raw_enc_key(key: &KeyHex, salt: &[u8; SALT_SIZE]) -> Self {
        Self::from_enc_key_and_salt(*key.as_bytes(), salt)
    }

    /// 对照数据库第 1 页（至少 4096 字节）按 `KeyMode` 解析并校验唯一有效的 `DerivedDbKeys` 与模式。
    pub fn resolve_for_first_page(
        key: &KeyHex,
        first_page: &[u8],
    ) -> Result<(Self, ResolvedKeyMode), CryptoError> {
        validate_first_page_len(first_page.len())?;
        let page = &first_page[..SQLCIPHER4_PAGE_SIZE];
        let salt: [u8; SALT_SIZE] =
            page[..SALT_SIZE]
                .try_into()
                .map_err(|_| CryptoError::InvalidPageLayout {
                    actual_bytes: first_page.len(),
                })?;

        match key.mode() {
            KeyMode::RawEncKey => {
                let derived = Self::from_raw_enc_key(key, &salt);
                verify_page_hmac(&derived.mac_key, page, 1)?;
                Ok((derived, ResolvedKeyMode::RawEncKey))
            }
            KeyMode::Passphrase => {
                let derived = Self::derive_from_passphrase(key, &salt);
                verify_page_hmac(&derived.mac_key, page, 1)?;
                Ok((derived, ResolvedKeyMode::Passphrase))
            }
            KeyMode::Auto => {
                let raw_derived = Self::from_raw_enc_key(key, &salt);
                match verify_page_hmac(&raw_derived.mac_key, page, 1) {
                    Ok(()) => return Ok((raw_derived, ResolvedKeyMode::RawEncKey)),
                    Err(CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. }) => {}
                    Err(other) => return Err(other),
                }

                let pass_derived = Self::derive_from_passphrase(key, &salt);
                verify_page_hmac(&pass_derived.mac_key, page, 1)?;
                Ok((pass_derived, ResolvedKeyMode::Passphrase))
            }
        }
    }

    fn from_enc_key_and_salt(enc_key: [u8; 32], salt: &[u8; SALT_SIZE]) -> Self {
        let mut mac_salt = [0_u8; SALT_SIZE];
        for (dst, &src) in mac_salt.iter_mut().zip(salt.iter()) {
            *dst = src ^ 0x3a;
        }
        let mut mac_key = [0_u8; 32];
        pbkdf2_hmac::<Sha512>(&enc_key, &mac_salt, 2, &mut mac_key);
        mac_salt.zeroize();

        Self { enc_key, mac_key }
    }

    #[must_use]
    pub(crate) const fn enc_key(&self) -> &[u8; 32] {
        &self.enc_key
    }

    #[must_use]
    pub(crate) const fn mac_key(&self) -> &[u8; 32] {
        &self.mac_key
    }
}

/// 校验证明给定 32 字节密钥是否匹配首页缓冲区（`page0` 至少 4096 字节），通过时返回解析出的模式。
pub fn verify_first_page_with_mode(
    key: &KeyHex,
    page0: &[u8],
) -> Result<Option<ResolvedKeyMode>, CryptoError> {
    match DerivedDbKeys::resolve_for_first_page(key, page0) {
        Ok((_, resolved)) => Ok(Some(resolved)),
        Err(CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// 校验证明给定 32 字节密钥是否匹配首页缓冲区（`page0` 至少 4096 字节）。
pub fn verify_first_page(key: &KeyHex, page0: &[u8]) -> Result<KeyVerifyStatus, CryptoError> {
    Ok(if verify_first_page_with_mode(key, page0)?.is_some() {
        KeyVerifyStatus::Verified
    } else {
        KeyVerifyStatus::Rejected
    })
}

/// 以严格只读模式打开数据库文件并读取前 4096 字节执行首页 `HMAC-SHA512` 校验，通过时返回解析出的模式。
pub fn verify_first_page_file_with_mode(
    key: &KeyHex,
    db_path: &Path,
) -> Result<Option<ResolvedKeyMode>, CryptoError> {
    let mut file = File::open(db_path)
        .map_err(|err| CryptoError::io(format!("只读打开数据库首页失败: {}", db_path.display()), &err))?;

    let mut page0 = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut read_total = 0_usize;
    while read_total < SQLCIPHER4_PAGE_SIZE {
        let n = file
            .read(&mut page0[read_total..])
            .map_err(|err| CryptoError::io(format!("读取数据库首页失败: {}", db_path.display()), &err))?;
        if n == 0 {
            break;
        }
        read_total += n;
    }

    validate_first_page_len(read_total)?;
    verify_first_page_with_mode(key, &page0)
}

/// 以严格只读模式打开数据库文件并读取前 4096 字节执行首页 `HMAC-SHA512` 校验。
pub fn verify_first_page_file(key: &KeyHex, db_path: &Path) -> Result<KeyVerifyStatus, CryptoError> {
    Ok(
        if verify_first_page_file_with_mode(key, db_path)?.is_some() {
            KeyVerifyStatus::Verified
        } else {
            KeyVerifyStatus::Rejected
        },
    )
}

/// 校验单个 4096 字节加密页的 `HMAC-SHA512`（1-based `page_no`）。
pub fn verify_page_hmac(
    mac_key: &[u8; 32],
    encrypted_page: &[u8],
    page_no: u32,
) -> Result<(), CryptoError> {
    if encrypted_page.len() != SQLCIPHER4_PAGE_SIZE || page_no == 0 {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: encrypted_page.len(),
        });
    }

    let offset = if page_no == 1 { SALT_SIZE } else { 0 };
    let mut mac = <HmacSha512 as Mac>::new_from_slice(mac_key)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    mac.update(&encrypted_page[offset..HMAC_COVER_END]);
    mac.update(&page_no.to_le_bytes());

    if mac
        .verify_slice(&encrypted_page[HMAC_COVER_END..SQLCIPHER4_PAGE_SIZE])
        .is_err()
    {
        return if page_no == 1 {
            Err(CryptoError::HmacMismatch)
        } else {
            Err(CryptoError::PageHmacMismatch { page_no })
        };
    }
    Ok(())
}

/// 解密单个 4096 字节加密页到 `out_page`：先验 `HMAC-SHA512`，再做 `AES-256-CBC` 解密，
/// 第 1 页写回 `SQLite format 3\0`，并清零末尾 80 字节保留区。
pub fn decrypt_page_into(
    derived: &DerivedDbKeys,
    encrypted_page: &[u8],
    page_no: u32,
    out_page: &mut [u8],
) -> Result<(), CryptoError> {
    if encrypted_page.len() != SQLCIPHER4_PAGE_SIZE || out_page.len() != SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: encrypted_page.len().min(out_page.len()),
        });
    }

    verify_page_hmac(&derived.mac_key, encrypted_page, page_no)?;

    let offset = if page_no == 1 { SALT_SIZE } else { 0 };
    let iv = &encrypted_page[PAYLOAD_END..HMAC_COVER_END];

    out_page[offset..PAYLOAD_END].copy_from_slice(&encrypted_page[offset..PAYLOAD_END]);
    let decryptor = Aes256CbcDec::new_from_slices(&derived.enc_key, iv)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    decryptor
        .decrypt_padded_mut::<NoPadding>(&mut out_page[offset..PAYLOAD_END])
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;

    if page_no == 1 {
        out_page[..SALT_SIZE].copy_from_slice(SQLITE_HEADER_MAGIC);
    }
    out_page[PAYLOAD_END..SQLCIPHER4_PAGE_SIZE].fill(0);
    Ok(())
}

/// 便捷单页解密，返回新建的 4096 字节明文页。
pub fn decrypt_page(
    derived: &DerivedDbKeys,
    encrypted_page: &[u8],
    page_no: u32,
) -> Result<[u8; SQLCIPHER4_PAGE_SIZE], CryptoError> {
    let mut out = [0_u8; SQLCIPHER4_PAGE_SIZE];
    decrypt_page_into(derived, encrypted_page, page_no, &mut out)?;
    Ok(out)
}
