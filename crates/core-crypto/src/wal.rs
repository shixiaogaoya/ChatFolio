//! `SQLite` `-wal` 32 字节文件头与 24 字节帧头解析、已提交事务边界判定及加密帧解密合并。

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::cipher::{DerivedDbKeys, decrypt_page_into};
use crate::error::CryptoError;
use crate::{SQLCIPHER4_PAGE_SIZE, SALT_SIZE, SQLITE_HEADER_MAGIC};

/// `SQLite` WAL 文件头大小（字节）。
pub const WAL_HEADER_SIZE: usize = 32;

/// `SQLite` WAL 帧头大小（字节）。
pub const WAL_FRAME_HEADER_SIZE: usize = 24;

/// 小端字序校验和对应的 WAL 魔数。
pub const WAL_MAGIC_LE: u32 = 0x377f_0682;

/// 大端字序校验和对应的 WAL 魔数。
pub const WAL_MAGIC_BE: u32 = 0x377f_0683;

/// `SQLite` WAL 格式版本号。
pub const WAL_FORMAT_VERSION: u32 = 3_007_000;

#[derive(Debug, Clone, Copy)]
struct WalHeader {
    big_endian_cksum: bool,
    salt1: [u8; 4],
    salt2: [u8; 4],
    csum1: u32,
    csum2: u32,
}

#[derive(Debug, Clone, Copy)]
struct ValidatedFrameMeta {
    frame_no: u32,
    pgno: u32,
    page_offset: u64,
}

/// 累计计算 `SQLite` WAL 校验和（输入长度须为 8 字节倍数）。
#[must_use]
pub fn wal_checksum(big_endian: bool, init: (u32, u32), data: &[u8]) -> (u32, u32) {
    let (mut s0, mut s1) = init;
    let (chunks, _) = data.as_chunks::<8>();
    for chunk in chunks {
        let w0 = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let w1 = [chunk[4], chunk[5], chunk[6], chunk[7]];
        let x0 = if big_endian {
            u32::from_be_bytes(w0)
        } else {
            u32::from_le_bytes(w0)
        };
        let x1 = if big_endian {
            u32::from_be_bytes(w1)
        } else {
            u32::from_le_bytes(w1)
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// 以只读方式解析 `-wal` 文件中已提交的事务帧，解密每帧页数据并覆写到已解密的临时明文库文件。
///
/// 返回实际应用到临时明文库的已提交帧数（若无已提交事务则返回 `0`）。
pub fn merge_wal_into_decrypted_file(
    wal_path: &Path,
    derived: &DerivedDbKeys,
    tmp_db_file: &mut File,
) -> Result<usize, CryptoError> {
    let wal_file = File::open(wal_path)
        .map_err(|err| CryptoError::io(format!("只读打开 WAL 失败: {}", wal_path.display()), &err))?;
    let wal_len = wal_file
        .metadata()
        .map_err(|err| CryptoError::io(format!("读取 WAL 元数据失败: {}", wal_path.display()), &err))?
        .len();
    if wal_len == 0 {
        return Ok(0);
    }

    let mut reader = BufReader::new(wal_file);
    let hdr = parse_wal_header(&mut reader, wal_path)?;

    let mut running_csum = (hdr.csum1, hdr.csum2);
    let mut valid_frames: Vec<ValidatedFrameMeta> = Vec::new();
    let mut committed_count: usize = 0;
    let mut committed_db_size: u32 = 0;

    let mut frame_hdr = [0_u8; WAL_FRAME_HEADER_SIZE];
    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut frame_idx: u32 = 0;
    let mut cursor_offset = u64::try_from(WAL_HEADER_SIZE)
        .map_err(|err| CryptoError::InvalidWal(err.to_string()))?;

    loop {
        let hdr_read = read_up_to(&mut reader, &mut frame_hdr, wal_path)?;
        if hdr_read < WAL_FRAME_HEADER_SIZE {
            // 遇到 EOF 或未写完的半帧头：截断停止，保留到上一已提交事务边界。
            break;
        }
        let page_read = read_up_to(&mut reader, &mut page_buf, wal_path)?;
        if page_read < SQLCIPHER4_PAGE_SIZE {
            // 遇到未写完的半帧页数据：截断停止。
            break;
        }

        let pgno = u32::from_be_bytes([frame_hdr[0], frame_hdr[1], frame_hdr[2], frame_hdr[3]]);
        let db_size = u32::from_be_bytes([frame_hdr[4], frame_hdr[5], frame_hdr[6], frame_hdr[7]]);
        let salt1 = [frame_hdr[8], frame_hdr[9], frame_hdr[10], frame_hdr[11]];
        let salt2 = [frame_hdr[12], frame_hdr[13], frame_hdr[14], frame_hdr[15]];
        let csum1 = u32::from_be_bytes([frame_hdr[16], frame_hdr[17], frame_hdr[18], frame_hdr[19]]);
        let csum2 = u32::from_be_bytes([frame_hdr[20], frame_hdr[21], frame_hdr[22], frame_hdr[23]]);

        if pgno == 0 || salt1 != hdr.salt1 || salt2 != hdr.salt2 {
            break;
        }

        let next_csum = wal_checksum(hdr.big_endian_cksum, running_csum, &frame_hdr[..8]);
        let next_csum = wal_checksum(hdr.big_endian_cksum, next_csum, &page_buf);
        if next_csum != (csum1, csum2) {
            break;
        }
        running_csum = next_csum;
        frame_idx = frame_idx.saturating_add(1);

        let page_offset = cursor_offset + u64::try_from(WAL_FRAME_HEADER_SIZE).unwrap_or(24);
        valid_frames.push(ValidatedFrameMeta {
            frame_no: frame_idx,
            pgno,
            page_offset,
        });

        if db_size > 0 {
            committed_count = valid_frames.len();
            committed_db_size = db_size;
        }

        cursor_offset += u64::try_from(WAL_FRAME_HEADER_SIZE + SQLCIPHER4_PAGE_SIZE)
            .map_err(|err| CryptoError::InvalidWal(err.to_string()))?;
    }

    if committed_count == 0 {
        return Ok(0);
    }

    let mut plain_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut wal_file = reader.into_inner();
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE)
        .map_err(|err| CryptoError::InvalidWal(err.to_string()))?;

    for meta in &valid_frames[..committed_count] {
        wal_file
            .seek(SeekFrom::Start(meta.page_offset))
            .map_err(|err| CryptoError::io(format!("定位 WAL 帧失败: {}", wal_path.display()), &err))?;
        wal_file
            .read_exact(&mut page_buf)
            .map_err(|err| CryptoError::io(format!("读取 WAL 帧页失败: {}", wal_path.display()), &err))?;

        decrypt_page_into(derived, &page_buf, meta.pgno, &mut plain_page).map_err(|err| {
            match err {
                CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. } => {
                    CryptoError::WalFrameHmacMismatch {
                        frame_no: meta.frame_no,
                        page_no: meta.pgno,
                    }
                }
                other => other,
            }
        })?;

        if meta.pgno == 1 {
            plain_page[..SALT_SIZE].copy_from_slice(SQLITE_HEADER_MAGIC);
        }

        let target_offset = u64::from(meta.pgno - 1) * page_size_u64;
        tmp_db_file
            .seek(SeekFrom::Start(target_offset))
            .map_err(|err| CryptoError::io("定位临时明文库页失败", &err))?;
        tmp_db_file
            .write_all(&plain_page)
            .map_err(|err| CryptoError::io("覆写临时明文库 WAL 帧页失败", &err))?;
    }

    let final_len = u64::from(committed_db_size) * page_size_u64;
    tmp_db_file
        .set_len(final_len)
        .map_err(|err| CryptoError::io("调整临时明文库尺寸至 WAL db_size 失败", &err))?;

    Ok(committed_count)
}

fn parse_wal_header(reader: &mut BufReader<File>, wal_path: &Path) -> Result<WalHeader, CryptoError> {
    let mut hdr = [0_u8; WAL_HEADER_SIZE];
    let n = read_up_to(reader, &mut hdr, wal_path)?;
    if n < WAL_HEADER_SIZE {
        return Err(CryptoError::InvalidWal(format!(
            "文件头不足 32 字节（实际 {n} 字节）"
        )));
    }

    let magic = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let big_endian_cksum = match magic {
        WAL_MAGIC_LE => false,
        WAL_MAGIC_BE => true,
        _ => {
            return Err(CryptoError::InvalidWal(format!(
                "非法 WAL 魔数 0x{magic:08x}"
            )));
        }
    };

    let format_ver = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if format_ver != WAL_FORMAT_VERSION {
        return Err(CryptoError::InvalidWal(format!(
            "不支持的 WAL 格式版本 {format_ver}"
        )));
    }

    let page_size = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    if usize::try_from(page_size).ok() != Some(SQLCIPHER4_PAGE_SIZE) {
        return Err(CryptoError::InvalidWal(format!(
            "WAL 页大小 {page_size} 与 SQLCipher 4 要求（{SQLCIPHER4_PAGE_SIZE}）不匹配"
        )));
    }

    let csum1 = u32::from_be_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
    let csum2 = u32::from_be_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);
    let expected = wal_checksum(big_endian_cksum, (0, 0), &hdr[..24]);
    if expected != (csum1, csum2) {
        return Err(CryptoError::InvalidWal("WAL 文件头校验和不匹配".to_owned()));
    }

    Ok(WalHeader {
        big_endian_cksum,
        salt1: [hdr[16], hdr[17], hdr[18], hdr[19]],
        salt2: [hdr[20], hdr[21], hdr[22], hdr[23]],
        csum1,
        csum2,
    })
}

fn read_up_to(
    reader: &mut BufReader<File>,
    buf: &mut [u8],
    path: &Path,
) -> Result<usize, CryptoError> {
    let mut total = 0_usize;
    while total < buf.len() {
        let n = reader
            .read(&mut buf[total..])
            .map_err(|err| CryptoError::io(format!("读取 WAL 失败: {}", path.display()), &err))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}
