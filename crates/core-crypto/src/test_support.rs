//! 代码合成 `SQLCipher` 4 加密数据库与 `-wal` 帧测试构造器，供单元测试及下游 crate 复用。

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use aes::Aes256;
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use rusqlite::Connection;
use sha2::Sha512;

use crate::cipher::{DerivedDbKeys, HMAC_SIZE};
use crate::error::CryptoError;
use crate::key::KeyHex;
use crate::wal::{WAL_FORMAT_VERSION, WAL_FRAME_HEADER_SIZE, WAL_HEADER_SIZE, WAL_MAGIC_BE, WAL_MAGIC_LE, wal_checksum};
use crate::{RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE, validate_first_page_len};

type HmacSha512 = Hmac<Sha512>;
type Aes256CbcEnc = cbc::Encryptor<Aes256>;

const HMAC_COVER_END: usize = SQLCIPHER4_PAGE_SIZE - HMAC_SIZE;
const PAYLOAD_END: usize = SQLCIPHER4_PAGE_SIZE - RESERVE_SIZE;

/// 构造带有 `page_size = 4096` 与 `reserve = 80`（`page0[20] = 80`）的明文 `SQLite` 数据库字节。
///
/// 通过先在空库写入页大小并将页头字节 `20` 设为 `80`，再执行建表与写入操作，
/// 保证生成的 `B-tree` 页与真实 `SQLCipher` 4（每页末尾留空 80 字节）布局完全一致。
pub fn build_plaintext_sqlite_with_reserve(
    work_dir: &Path,
    file_name: &str,
    statements: &[&str],
) -> Result<Vec<u8>, CryptoError> {
    let db_path = work_dir.join(file_name);
    {
        let conn = Connection::open(&db_path)
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        conn.execute_batch(
            "PRAGMA synchronous = OFF;
             PRAGMA journal_mode = DELETE;
             PRAGMA page_size = 4096;
             PRAGMA user_version = 1;",
        )
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
    }

    let mut initial_bytes = fs::read(&db_path)
        .map_err(|err| CryptoError::io(format!("读取初始合成库失败: {}", db_path.display()), &err))?;
    if initial_bytes.len() < SQLCIPHER4_PAGE_SIZE {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: initial_bytes.len(),
        });
    }
    initial_bytes[20] = u8::try_from(RESERVE_SIZE).unwrap_or(80);
    // 空库第 1 页 B-tree cell_content_area（页内偏移 105..107）需同步缩减为 usable_size = 4096 - 80 = 4016。
    let usable_u16 = u16::try_from(PAYLOAD_END).unwrap_or(4016);
    initial_bytes[105..107].copy_from_slice(&usable_u16.to_be_bytes());
    fs::write(&db_path, &initial_bytes)
        .map_err(|err| CryptoError::io(format!("写入 reserve=80 头失败: {}", db_path.display()), &err))?;

    {
        let conn = Connection::open(&db_path)
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        conn.execute_batch(
            "PRAGMA synchronous = OFF;
             PRAGMA journal_mode = MEMORY;
             BEGIN;",
        )
        .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        for stmt in statements {
            conn.execute_batch(stmt)
                .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
        }
        conn.execute_batch("COMMIT;")
            .map_err(|err| CryptoError::Sqlite(err.to_string()))?;
    }

    fs::read(&db_path)
        .map_err(|err| CryptoError::io(format!("读取合成明文库失败: {}", db_path.display()), &err))
}

/// 将单页 4096 字节明文按 `SQLCipher` 4 规范加密为 4096 字节密文页。
pub fn encrypt_page(
    derived: &DerivedDbKeys,
    plain_page: &[u8],
    page_no: u32,
    salt: &[u8; SALT_SIZE],
    iv: [u8; 16],
) -> Result<[u8; SQLCIPHER4_PAGE_SIZE], CryptoError> {
    if plain_page.len() != SQLCIPHER4_PAGE_SIZE || page_no == 0 {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: plain_page.len(),
        });
    }

    let mut out = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let offset = if page_no == 1 {
        out[..SALT_SIZE].copy_from_slice(salt);
        SALT_SIZE
    } else {
        0
    };

    out[offset..PAYLOAD_END].copy_from_slice(&plain_page[offset..PAYLOAD_END]);
    let encryptor = Aes256CbcEnc::new_from_slices(derived.enc_key(), &iv)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    encryptor
        .encrypt_padded_mut::<NoPadding>(&mut out[offset..PAYLOAD_END], PAYLOAD_END - offset)
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;

    out[PAYLOAD_END..HMAC_COVER_END].copy_from_slice(&iv);

    let mut mac = <HmacSha512 as Mac>::new_from_slice(derived.mac_key())
        .map_err(|err| CryptoError::CipherError(err.to_string()))?;
    mac.update(&out[offset..HMAC_COVER_END]);
    mac.update(&page_no.to_le_bytes());
    let tag = mac.finalize().into_bytes();
    out[HMAC_COVER_END..SQLCIPHER4_PAGE_SIZE].copy_from_slice(&tag);

    Ok(out)
}

/// 将整个明文 `SQLite`（页对齐且 `reserve = 80`）加密为 `SQLCipher` 4 数据库字节（`Passphrase` 模式）。
pub fn encrypt_sqlite_bytes(
    plain_db: &[u8],
    key: &KeyHex,
    salt: [u8; SALT_SIZE],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::derive_from_passphrase(key, &salt);
    encrypt_sqlite_bytes_with_derived(plain_db, &derived, salt)
}

/// 将整个明文 `SQLite` 直接使用 `raw_enc_key` 加密为 `SQLCipher` 4 数据库字节。
pub fn encrypt_sqlite_bytes_with_raw_enc_key(
    plain_db: &[u8],
    raw_enc_key: &KeyHex,
    salt: [u8; SALT_SIZE],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::from_raw_enc_key(raw_enc_key, &salt);
    encrypt_sqlite_bytes_with_derived(plain_db, &derived, salt)
}

fn encrypt_sqlite_bytes_with_derived(
    plain_db: &[u8],
    derived: &DerivedDbKeys,
    salt: [u8; SALT_SIZE],
) -> Result<Vec<u8>, CryptoError> {
    validate_first_page_len(plain_db.len())?;
    if !plain_db.len().is_multiple_of(SQLCIPHER4_PAGE_SIZE) {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: plain_db.len(),
        });
    }

    let mut encrypted = Vec::with_capacity(plain_db.len());

    let (chunks, _) = plain_db.as_chunks::<SQLCIPHER4_PAGE_SIZE>();
    for (idx, chunk) in chunks.iter().enumerate() {
        let page_no = u32::try_from(idx + 1).map_err(|_| CryptoError::InvalidPageLayout {
            actual_bytes: plain_db.len(),
        })?;
        let iv = deterministic_iv(page_no, &salt);
        let enc_page = encrypt_page(derived, chunk, page_no, &salt, iv)?;
        encrypted.extend_from_slice(&enc_page);
    }

    Ok(encrypted)
}

/// 生成合成 `SQLCipher` 4 加密库并写入 `dest_path`（`Passphrase` 模式）。
pub fn write_synthetic_encrypted_db(
    scratch_dir: &Path,
    dest_path: &Path,
    key: &KeyHex,
    salt: [u8; SALT_SIZE],
    statements: &[&str],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::derive_from_passphrase(key, &salt);
    write_synthetic_encrypted_db_with_derived(scratch_dir, dest_path, &derived, salt, statements)
}

/// 使用 `raw_enc_key` 直接加密合成 `SQLCipher` 4 数据库并写入 `dest_path`。
pub fn write_synthetic_raw_key_encrypted_db(
    scratch_dir: &Path,
    dest_path: &Path,
    raw_enc_key: &KeyHex,
    salt: [u8; SALT_SIZE],
    statements: &[&str],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::from_raw_enc_key(raw_enc_key, &salt);
    write_synthetic_encrypted_db_with_derived(scratch_dir, dest_path, &derived, salt, statements)
}

fn write_synthetic_encrypted_db_with_derived(
    scratch_dir: &Path,
    dest_path: &Path,
    derived: &DerivedDbKeys,
    salt: [u8; SALT_SIZE],
    statements: &[&str],
) -> Result<Vec<u8>, CryptoError> {
    let temp_name = format!(
        "plain_{}.sqlite",
        dest_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sample")
    );
    let plain = build_plaintext_sqlite_with_reserve(scratch_dir, &temp_name, statements)?;
    let encrypted = encrypt_sqlite_bytes_with_derived(&plain, derived, salt)?;
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CryptoError::io("创建合成加密库目录失败", &err))?;
    }
    let mut file = File::create(dest_path)
        .map_err(|err| CryptoError::io("写入合成加密库失败", &err))?;
    file.write_all(&encrypted)
        .map_err(|err| CryptoError::io("写入合成加密库内容失败", &err))?;
    Ok(plain)
}

/// 合成加密 `-wal` 帧输入描述。
#[derive(Debug, Clone)]
pub struct SyntheticWalFrame {
    /// 1-based 页号。
    pub pgno: u32,
    /// 提交帧填写当前库总页数（`> 0`），非提交帧填 `0`。
    pub db_size: u32,
    /// 该页明文（4096 字节）。
    pub plain_page: Vec<u8>,
}

/// 使用指定 `Passphrase` 密钥与主库 `salt` 构造合法的加密 `SQLite` `-wal` 文件字节流。
pub fn build_encrypted_wal(
    key: &KeyHex,
    db_salt: &[u8; SALT_SIZE],
    wal_salts: (u32, u32),
    checkpoint_seq: u32,
    big_endian_cksum: bool,
    frames: &[SyntheticWalFrame],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::derive_from_passphrase(key, db_salt);
    build_encrypted_wal_with_derived(
        &derived,
        db_salt,
        wal_salts,
        checkpoint_seq,
        big_endian_cksum,
        frames,
    )
}

/// 使用指定 `raw_enc_key` 与主库 `salt` 构造合法的加密 `SQLite` `-wal` 文件字节流。
pub fn build_encrypted_wal_with_raw_enc_key(
    raw_enc_key: &KeyHex,
    db_salt: &[u8; SALT_SIZE],
    wal_salts: (u32, u32),
    checkpoint_seq: u32,
    big_endian_cksum: bool,
    frames: &[SyntheticWalFrame],
) -> Result<Vec<u8>, CryptoError> {
    let derived = DerivedDbKeys::from_raw_enc_key(raw_enc_key, db_salt);
    build_encrypted_wal_with_derived(
        &derived,
        db_salt,
        wal_salts,
        checkpoint_seq,
        big_endian_cksum,
        frames,
    )
}

fn build_encrypted_wal_with_derived(
    derived: &DerivedDbKeys,
    db_salt: &[u8; SALT_SIZE],
    wal_salts: (u32, u32),
    checkpoint_seq: u32,
    big_endian_cksum: bool,
    frames: &[SyntheticWalFrame],
) -> Result<Vec<u8>, CryptoError> {
    let magic = if big_endian_cksum {
        WAL_MAGIC_BE
    } else {
        WAL_MAGIC_LE
    };

    let mut out = Vec::with_capacity(
        WAL_HEADER_SIZE + frames.len() * (WAL_FRAME_HEADER_SIZE + SQLCIPHER4_PAGE_SIZE),
    );
    let mut hdr = [0_u8; WAL_HEADER_SIZE];
    hdr[0..4].copy_from_slice(&magic.to_be_bytes());
    hdr[4..8].copy_from_slice(&WAL_FORMAT_VERSION.to_be_bytes());
    hdr[8..12].copy_from_slice(&u32::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096).to_be_bytes());
    hdr[12..16].copy_from_slice(&checkpoint_seq.to_be_bytes());
    hdr[16..20].copy_from_slice(&wal_salts.0.to_be_bytes());
    hdr[20..24].copy_from_slice(&wal_salts.1.to_be_bytes());

    let mut csum = wal_checksum(big_endian_cksum, (0, 0), &hdr[..24]);
    hdr[24..28].copy_from_slice(&csum.0.to_be_bytes());
    hdr[28..32].copy_from_slice(&csum.1.to_be_bytes());
    out.extend_from_slice(&hdr);

    for (idx, frame) in frames.iter().enumerate() {
        let iv_seed = u32::try_from(idx + 1).unwrap_or(1).wrapping_add(100);
        let iv = deterministic_iv(frame.pgno.wrapping_add(iv_seed), db_salt);
        let enc_page = encrypt_page(derived, &frame.plain_page, frame.pgno, db_salt, iv)?;

        let mut fhdr = [0_u8; WAL_FRAME_HEADER_SIZE];
        fhdr[0..4].copy_from_slice(&frame.pgno.to_be_bytes());
        fhdr[4..8].copy_from_slice(&frame.db_size.to_be_bytes());
        fhdr[8..12].copy_from_slice(&wal_salts.0.to_be_bytes());
        fhdr[12..16].copy_from_slice(&wal_salts.1.to_be_bytes());

        csum = wal_checksum(big_endian_cksum, csum, &fhdr[..8]);
        csum = wal_checksum(big_endian_cksum, csum, &enc_page);
        fhdr[16..20].copy_from_slice(&csum.0.to_be_bytes());
        fhdr[20..24].copy_from_slice(&csum.1.to_be_bytes());

        out.extend_from_slice(&fhdr);
        out.extend_from_slice(&enc_page);
    }

    Ok(out)
}

fn deterministic_iv(seed: u32, salt: &[u8; SALT_SIZE]) -> [u8; 16] {
    let mut iv = *salt;
    let seed_bytes = seed.to_le_bytes();
    for (idx, byte) in iv.iter_mut().enumerate() {
        *byte ^= seed_bytes[idx % 4].wrapping_add(u8::try_from(idx).unwrap_or(0));
    }
    iv
}
