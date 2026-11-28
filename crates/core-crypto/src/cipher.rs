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
use crate::key::KeyHex;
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
        let mut enc_key = [0_u8; 32];
        pbkdf2_hmac::<Sha512>(key.as_bytes(), salt, PBKDF2_ROUNDS, &mut enc_key);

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

/// 校验证明给定 32 字节密钥是否匹配首页缓冲区（`page0` 至少 4096 字节）。
pub fn verify_first_page(key: &KeyHex, page0: &[u8]) -> Result<KeyVerifyStatus, CryptoError> {
    validate_first_page_len(page0.len())?;
    let first_page = &page0[..SQLCIPHER4_PAGE_SIZE];
    let salt: [u8; SALT_SIZE] = first_page[..SALT_SIZE]
        .try_into()
        .map_err(|_| CryptoError::InvalidPageLayout {
            actual_bytes: page0.len(),
        })?;
    let derived = DerivedDbKeys::derive(key, &salt);
    match verify_page_hmac(&derived.mac_key, first_page, 1) {
        Ok(()) => Ok(KeyVerifyStatus::Verified),
        Err(CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. }) => {
            Ok(KeyVerifyStatus::Rejected)
        }
        Err(other) => Err(other),
    }
}

/// 以严格只读模式打开数据库文件并读取前 4096 字节执行首页 `HMAC-SHA512` 校验。
pub fn verify_first_page_file(key: &KeyHex, db_path: &Path) -> Result<KeyVerifyStatus, CryptoError> {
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
    verify_first_page(key, &page0)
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
