//! `SQLite` `-wal` 32 字节文件头与 24 字节帧头解析、已提交事务边界判定及加密帧解密合并。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::cipher::{DerivedDbKeys, decrypt_page_into};
use crate::error::CryptoError;
use crate::{SALT_SIZE, SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC};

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

struct ValidatedFrameData {
    frame_no: u32,
    pgno: u32,
    raw_page: Vec<u8>,
}

/// 单个新增已提交 WAL 帧（已按页号去重并保留最新提交的密文页）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalDeltaFrame {
    /// WAL 文件中的 1-based 帧序号。
    pub frame_no: u32,
    /// 1-based 数据库页号。
    pub pgno: u32,
    /// 4096 字节原始加密页（已通过 WAL 累加校验和，待 `SQLCipher` 解密）。
    pub raw_page: Vec<u8>,
}

/// WAL 增量快路径解析计划（存在严格新增已提交事务帧时产出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalDeltaPlan {
    /// 当前 WAL 文件头 `salt1`（大端 `u32`）。
    pub wal_salt1: u32,
    /// 当前 WAL 文件头 `salt2`（大端 `u32`）。
    pub wal_salt2: u32,
    /// 本次新增提交结束后的累计已提交帧数（`> prev_committed_frames`）。
    pub total_committed_frames: u32,
    /// 最新已提交事务边界帧的 WAL 累加校验和 `(csum1, csum2)`。
    pub last_csum: (u32, u32),
    /// 最新已提交事务声明的数据库总页数（末帧 `db_size`）。
    pub final_db_size_pages: u32,
    /// 新增已提交帧按页号覆盖去重后的待修补页列表（按 `pgno` 升序）。
    pub delta_frames: Vec<WalDeltaFrame>,
    /// 本次新增的原始已提交帧总数（去重前）。
    pub new_committed_frame_count: usize,
}

/// `parse_wal_delta_frames` 解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalDeltaResult {
    /// 校验链连续且存在严格新增已提交帧，可走 WAL-only 快路径。
    Delta(WalDeltaPlan),
    /// 校验链连续但暂无新增已提交帧（如尾部仅为未提交帧或半帧）。
    NoNewCommittedFrames,
    /// WAL 不存在、空/截断、换盐或历史校验链断开，需回退整库原子解密。
    ResetNeeded,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WalMergeStats {
    pub frames_applied: usize,
    pub wal_salt1: Option<u32>,
    pub wal_salt2: Option<u32>,
    pub wal_committed_frames: Option<u32>,
    pub wal_last_csum: Option<(u32, u32)>,
}

impl WalMergeStats {
    #[must_use]
    pub(crate) const fn wal_salts(&self) -> Option<(u32, u32)> {
        match (self.wal_salt1, self.wal_salt2) {
            (Some(s1), Some(s2)) => Some((s1, s2)),
            _ => None,
        }
    }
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

/// 以只读方式单遍解析 `-wal` 文件中已提交的事务帧，直接解密已验证的同一份帧数据并覆写到临时明文库文件。
///
/// 返回实际应用到临时明文库的已提交帧数（若无已提交事务则返回 `0`）。
pub fn merge_wal_into_decrypted_file(
    wal_path: &Path,
    derived: &DerivedDbKeys,
    tmp_db_file: &mut File,
) -> Result<usize, CryptoError> {
    let stats = merge_wal_into_decrypted_file_with_state(wal_path, derived, tmp_db_file)?;
    Ok(stats.frames_applied)
}

pub(crate) fn merge_wal_into_decrypted_file_with_state(
    wal_path: &Path,
    derived: &DerivedDbKeys,
    tmp_db_file: &mut File,
) -> Result<WalMergeStats, CryptoError> {
    let wal_file = File::open(wal_path)
        .map_err(|err| CryptoError::io(format!("只读打开 WAL 失败: {}", wal_path.display()), &err))?;
    let wal_len = wal_file
        .metadata()
        .map_err(|err| CryptoError::io(format!("读取 WAL 元数据失败: {}", wal_path.display()), &err))?
        .len();
    if wal_len == 0 {
        return Ok(WalMergeStats::default());
    }

    let mut reader = BufReader::new(wal_file);
    let hdr = parse_wal_header(&mut reader, wal_path)?;
    let wal_salt1 = u32::from_be_bytes(hdr.salt1);
    let wal_salt2 = u32::from_be_bytes(hdr.salt2);

    let mut running_csum = (hdr.csum1, hdr.csum2);
    let mut committed_last_csum = (hdr.csum1, hdr.csum2);
    let mut committed_frame_boundary: u32 = 0;
    let mut pending_tx: Vec<ValidatedFrameData> = Vec::new();
    let mut committed_frames: Vec<ValidatedFrameData> = Vec::new();
    let mut committed_db_size: u32 = 0;

    let mut frame_hdr = [0_u8; WAL_FRAME_HEADER_SIZE];
    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut frame_idx: u32 = 0;

    while let Some((pgno, db_size)) = read_next_valid_wal_frame(
        &mut reader,
        wal_path,
        &hdr,
        &mut running_csum,
        &mut frame_hdr,
        &mut page_buf,
    )? {
        frame_idx = frame_idx.saturating_add(1);
        pending_tx.push(ValidatedFrameData {
            frame_no: frame_idx,
            pgno,
            raw_page: page_buf.to_vec(),
        });

        if db_size > 0 {
            committed_frames.append(&mut pending_tx);
            committed_db_size = db_size;
            committed_frame_boundary = frame_idx;
            committed_last_csum = running_csum;
        }
    }

    if !committed_frames.is_empty() {
        let mut plain_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
        let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE)
            .map_err(|err| CryptoError::InvalidWal(err.to_string()))?;

        for frame in &committed_frames {
            decrypt_page_into(derived, &frame.raw_page, frame.pgno, &mut plain_page).map_err(
                |err| match err {
                    CryptoError::HmacMismatch | CryptoError::PageHmacMismatch { .. } => {
                        CryptoError::WalFrameHmacMismatch {
                            frame_no: frame.frame_no,
                            page_no: frame.pgno,
                        }
                    }
                    other => other,
                },
            )?;

            if frame.pgno == 1 {
                plain_page[..SALT_SIZE].copy_from_slice(SQLITE_HEADER_MAGIC);
            }

            let target_offset = u64::from(frame.pgno - 1) * page_size_u64;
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
    }

    Ok(WalMergeStats {
        frames_applied: committed_frames.len(),
        wal_salt1: Some(wal_salt1),
        wal_salt2: Some(wal_salt2),
        wal_committed_frames: Some(committed_frame_boundary),
        wal_last_csum: Some(committed_last_csum),
    })
}

/// 只读解析 `-wal` 文件头部的 `(salt1, salt2)`；若文件不存在或不足 32 字节则返回 `Ok(None)`。
pub(crate) fn read_wal_header_salts(wal_path: &Path) -> Result<Option<(u32, u32)>, CryptoError> {
    let wal_file = match File::open(wal_path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CryptoError::io(
                format!("只读打开 WAL 失败: {}", wal_path.display()),
                &err,
            ));
        }
    };
    let wal_len = wal_file
        .metadata()
        .map_err(|err| CryptoError::io(format!("读取 WAL 元数据失败: {}", wal_path.display()), &err))?
        .len();
    if wal_len < u64::try_from(WAL_HEADER_SIZE).unwrap_or(32) {
        return Ok(None);
    }
    let mut reader = BufReader::new(wal_file);
    let hdr = parse_wal_header(&mut reader, wal_path)?;
    Ok(Some((
        u32::from_be_bytes(hdr.salt1),
        u32::from_be_bytes(hdr.salt2),
    )))
}

/// 校验 `-wal` 32 字节头、`(salt1, salt2)` 与前 `prev_committed_frames` 帧校验链是否精确接续 `prev_last_csum`，
/// 并提取后续新增已提交事务帧（按页号去重取最新提交）。
pub fn parse_wal_delta_frames(
    wal_path: &Path,
    prev_salt1: u32,
    prev_salt2: u32,
    prev_committed_frames: u32,
    prev_last_csum: (u32, u32),
) -> Result<WalDeltaResult, CryptoError> {
    let wal_file = match File::open(wal_path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(WalDeltaResult::ResetNeeded),
        Err(err) => {
            return Err(CryptoError::io(
                format!("只读打开 WAL 失败: {}", wal_path.display()),
                &err,
            ));
        }
    };
    let wal_len = wal_file
        .metadata()
        .map_err(|err| CryptoError::io(format!("读取 WAL 元数据失败: {}", wal_path.display()), &err))?
        .len();
    if wal_len < u64::try_from(WAL_HEADER_SIZE).unwrap_or(32) {
        return Ok(WalDeltaResult::ResetNeeded);
    }

    let mut reader = BufReader::new(wal_file);
    let hdr = parse_wal_header(&mut reader, wal_path)?;
    let wal_salt1 = u32::from_be_bytes(hdr.salt1);
    let wal_salt2 = u32::from_be_bytes(hdr.salt2);

    if wal_salt1 != prev_salt1 || wal_salt2 != prev_salt2 {
        return Ok(WalDeltaResult::ResetNeeded);
    }

    let mut running_csum = (hdr.csum1, hdr.csum2);
    if prev_committed_frames == 0 && running_csum != prev_last_csum {
        return Ok(WalDeltaResult::ResetNeeded);
    }

    let mut frame_hdr = [0_u8; WAL_FRAME_HEADER_SIZE];
    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut frame_idx: u32 = 0;

    // 阶段 1：严格核验历史已提交前缀帧（1..=prev_committed_frames）是否完整且接续 prev_last_csum
    while frame_idx < prev_committed_frames {
        let Some((_pgno, db_size)) = read_next_valid_wal_frame(
            &mut reader,
            wal_path,
            &hdr,
            &mut running_csum,
            &mut frame_hdr,
            &mut page_buf,
        )?
        else {
            return Ok(WalDeltaResult::ResetNeeded);
        };
        frame_idx = frame_idx.saturating_add(1);
        if frame_idx == prev_committed_frames
            && (running_csum != prev_last_csum || db_size == 0)
        {
            return Ok(WalDeltaResult::ResetNeeded);
        }
    }

    // 阶段 2：仅提取新增已提交事务帧，尾部未提交或半帧按边界忽略
    let mut pending_tx: Vec<WalDeltaFrame> = Vec::new();
    let mut dedup_by_pgno: BTreeMap<u32, WalDeltaFrame> = BTreeMap::new();
    let mut total_committed_frames = prev_committed_frames;
    let mut last_committed_csum = running_csum;
    let mut final_db_size_pages: u32 = 0;
    let mut new_committed_frame_count: usize = 0;

    while let Some((pgno, db_size)) = read_next_valid_wal_frame(
        &mut reader,
        wal_path,
        &hdr,
        &mut running_csum,
        &mut frame_hdr,
        &mut page_buf,
    )? {
        frame_idx = frame_idx.saturating_add(1);
        pending_tx.push(WalDeltaFrame {
            frame_no: frame_idx,
            pgno,
            raw_page: page_buf.to_vec(),
        });

        if db_size > 0 {
            new_committed_frame_count = new_committed_frame_count.saturating_add(pending_tx.len());
            for frame in pending_tx.drain(..) {
                dedup_by_pgno.insert(frame.pgno, frame);
            }
            total_committed_frames = frame_idx;
            last_committed_csum = running_csum;
            final_db_size_pages = db_size;
        }
    }

    if total_committed_frames <= prev_committed_frames {
        return Ok(WalDeltaResult::NoNewCommittedFrames);
    }
    if final_db_size_pages == 0 {
        return Ok(WalDeltaResult::ResetNeeded);
    }

    dedup_by_pgno.retain(|&pgno, _| pgno <= final_db_size_pages);
    let delta_frames: Vec<WalDeltaFrame> = dedup_by_pgno.into_values().collect();

    Ok(WalDeltaResult::Delta(WalDeltaPlan {
        wal_salt1,
        wal_salt2,
        total_committed_frames,
        last_csum: last_committed_csum,
        final_db_size_pages,
        delta_frames,
        new_committed_frame_count,
    }))
}

fn read_next_valid_wal_frame(
    reader: &mut BufReader<File>,
    wal_path: &Path,
    hdr: &WalHeader,
    running_csum: &mut (u32, u32),
    frame_hdr: &mut [u8; WAL_FRAME_HEADER_SIZE],
    page_buf: &mut [u8; SQLCIPHER4_PAGE_SIZE],
) -> Result<Option<(u32, u32)>, CryptoError> {
    let hdr_read = read_up_to(reader, frame_hdr, wal_path)?;
    if hdr_read < WAL_FRAME_HEADER_SIZE {
        return Ok(None);
    }
    let page_read = read_up_to(reader, page_buf, wal_path)?;
    if page_read < SQLCIPHER4_PAGE_SIZE {
        return Ok(None);
    }

    let pgno = u32::from_be_bytes([frame_hdr[0], frame_hdr[1], frame_hdr[2], frame_hdr[3]]);
    let db_size = u32::from_be_bytes([frame_hdr[4], frame_hdr[5], frame_hdr[6], frame_hdr[7]]);
    let salt1 = [frame_hdr[8], frame_hdr[9], frame_hdr[10], frame_hdr[11]];
    let salt2 = [frame_hdr[12], frame_hdr[13], frame_hdr[14], frame_hdr[15]];
    let csum1 = u32::from_be_bytes([frame_hdr[16], frame_hdr[17], frame_hdr[18], frame_hdr[19]]);
    let csum2 = u32::from_be_bytes([frame_hdr[20], frame_hdr[21], frame_hdr[22], frame_hdr[23]]);

    if pgno == 0 || salt1 != hdr.salt1 || salt2 != hdr.salt2 {
        return Ok(None);
    }

    let next_csum = wal_checksum(hdr.big_endian_cksum, *running_csum, &frame_hdr[..8]);
    let next_csum = wal_checksum(hdr.big_endian_cksum, next_csum, page_buf);
    if next_csum != (csum1, csum2) {
        return Ok(None);
    }

    *running_csum = next_csum;
    Ok(Some((pgno, db_size)))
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

#[cfg(test)]
mod tests {
    use core::fmt;
    use std::fs::{self, File};
    use tempfile::TempDir;

    use super::*;
    use crate::key::KeyHex;
    use crate::test_support::{
        SyntheticWalFrame, build_encrypted_wal, build_encrypted_wal_with_raw_enc_key,
    };

    const TEST_KEY_HEX: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";

    fn must_ok<T, E: fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn make_page(marker: u8) -> Vec<u8> {
        let mut page = vec![marker; SQLCIPHER4_PAGE_SIZE];
        page[..SQLITE_HEADER_MAGIC.len()].copy_from_slice(SQLITE_HEADER_MAGIC);
        page
    }

    #[test]
    fn parse_wal_delta_extracts_only_new_committed_frames_and_dedups() {
        verify_wal_delta_append_for_endian(false);
        verify_wal_delta_append_for_endian(true);
    }

    fn verify_wal_delta_append_for_endian(big_endian: bool) {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let key = must_ok(KeyHex::from_raw_enc_hex(TEST_KEY_HEX), "解析密钥");
        let db_salt = [0x15_u8; SALT_SIZE];
        let wal_salts = (0x1122_3344, 0x5566_7788);

        let base_frames = vec![
            SyntheticWalFrame {
                pgno: 1,
                db_size: 0,
                plain_page: make_page(0x01),
            },
            SyntheticWalFrame {
                pgno: 2,
                db_size: 2,
                plain_page: make_page(0x02),
            },
        ];
        let wal1 = must_ok(
            build_encrypted_wal_with_raw_enc_key(&key, &db_salt, wal_salts, 1, big_endian, &base_frames),
            "构建基线 WAL",
        );
        let wal_path = tmp.path().join("test.db-wal");
        must_ok(fs::write(&wal_path, &wal1), "写入基线 WAL");

        let dummy_out = tmp.path().join("dummy.db");
        let mut dummy_file = must_ok(
            File::options().read(true).write(true).create(true).truncate(true).open(&dummy_out),
            "创建临时输出",
        );
        must_ok(
            dummy_file.set_len(u64::try_from(SQLCIPHER4_PAGE_SIZE * 2).unwrap_or(8192)),
            "设定长度",
        );
        let derived = DerivedDbKeys::from_raw_enc_key(&key, &db_salt);
        let base_stats = must_ok(
            merge_wal_into_decrypted_file_with_state(&wal_path, &derived, &mut dummy_file),
            "合并基线 WAL",
        );
        assert_eq!(base_stats.frames_applied, 2);
        assert_eq!(base_stats.wal_salt1, Some(wal_salts.0));
        assert_eq!(base_stats.wal_salt2, Some(wal_salts.1));
        assert_eq!(base_stats.wal_committed_frames, Some(2));
        let Some(base_csum) = base_stats.wal_last_csum else {
            panic!("必须返回基线校验和");
        };

        let mut with_uncommitted = base_frames.clone();
        with_uncommitted.push(SyntheticWalFrame {
            pgno: 2,
            db_size: 0,
            plain_page: make_page(0x99),
        });
        let mut wal_uncommitted = must_ok(
            build_encrypted_wal_with_raw_enc_key(&key, &db_salt, wal_salts, 1, big_endian, &with_uncommitted),
            "构建含未提交帧 WAL",
        );
        wal_uncommitted.truncate(wal_uncommitted.len() - 64);
        must_ok(fs::write(&wal_path, &wal_uncommitted), "写入含半帧 WAL");
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 2, base_csum),
                "解析仅有未提交半帧 WAL",
            ),
            WalDeltaResult::NoNewCommittedFrames
        );

        let mut extended_frames = base_frames;
        extended_frames.extend([
            SyntheticWalFrame { pgno: 2, db_size: 0, plain_page: make_page(0x21) },
            SyntheticWalFrame { pgno: 3, db_size: 3, plain_page: make_page(0x31) },
            SyntheticWalFrame { pgno: 2, db_size: 3, plain_page: make_page(0x22) },
            SyntheticWalFrame { pgno: 1, db_size: 0, plain_page: make_page(0xEE) },
        ]);
        let mut wal2 = must_ok(
            build_encrypted_wal_with_raw_enc_key(&key, &db_salt, wal_salts, 1, big_endian, &extended_frames),
            "构建增量 WAL",
        );
        wal2.truncate(wal2.len() - 100);
        must_ok(fs::write(&wal_path, &wal2), "写入增量 WAL");

        let delta_res = must_ok(
            parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 2, base_csum),
            "解析增量 WAL",
        );
        let WalDeltaResult::Delta(plan) = delta_res else {
            panic!("预期返回 WalDeltaResult::Delta，实际 {delta_res:?}");
        };
        assert_eq!(plan.total_committed_frames, 5);
        assert_eq!(plan.final_db_size_pages, 3);
        assert_eq!(plan.new_committed_frame_count, 3);
        assert_eq!(plan.delta_frames.len(), 2);
        assert_eq!(plan.delta_frames[0].pgno, 2);
        assert_eq!(plan.delta_frames[0].frame_no, 5);
        assert_eq!(plan.delta_frames[1].pgno, 3);
        assert_eq!(plan.delta_frames[1].frame_no, 4);

        let decrypted_p2 = must_ok(
            crate::cipher::decrypt_page(&derived, &plan.delta_frames[0].raw_page, 2),
            "解密第 2 页增量帧",
        );
        assert_eq!(decrypted_p2[20], 0x22);
    }

    #[test]
    fn parse_wal_delta_returns_reset_needed_on_salt_change_truncation_or_csum_break() {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let key = must_ok(KeyHex::from_raw_enc_hex(TEST_KEY_HEX), "解析密钥");
        let db_salt = [0x24_u8; SALT_SIZE];
        let wal_salts = (100, 200);

        let frames = vec![
            SyntheticWalFrame {
                pgno: 1,
                db_size: 1,
                plain_page: make_page(0x10),
            },
            SyntheticWalFrame {
                pgno: 2,
                db_size: 2,
                plain_page: make_page(0x20),
            },
        ];
        let wal_bytes = must_ok(
            build_encrypted_wal(&key, &db_salt, wal_salts, 1, false, &frames),
            "构建测试 WAL",
        );
        let wal_path = tmp.path().join("reset.db-wal");
        must_ok(fs::write(&wal_path, &wal_bytes), "写入 WAL");

        let mut f1_end_csum = wal_checksum(false, (0, 0), &wal_bytes[..24]);
        let f1_start = WAL_HEADER_SIZE;
        f1_end_csum = wal_checksum(false, f1_end_csum, &wal_bytes[f1_start..f1_start + 8]);
        f1_end_csum = wal_checksum(
            false,
            f1_end_csum,
            &wal_bytes[f1_start + WAL_FRAME_HEADER_SIZE..f1_start + WAL_FRAME_HEADER_SIZE + SQLCIPHER4_PAGE_SIZE],
        );

        // 1. salt 更换 -> ResetNeeded
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, 999, 200, 1, f1_end_csum),
                "salt 更换应返回 ResetNeeded"
            ),
            WalDeltaResult::ResetNeeded
        );

        // 2. prev_last_csum 不匹配 -> ResetNeeded
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 1, (1, 2)),
                "csum 断开应返回 ResetNeeded"
            ),
            WalDeltaResult::ResetNeeded
        );

        // 3. 历史帧数据篡改 -> ResetNeeded
        let mut tampered = wal_bytes.clone();
        tampered[f1_start + WAL_FRAME_HEADER_SIZE + 50] ^= 0xff;
        must_ok(fs::write(&wal_path, &tampered), "写入篡改 WAL");
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 1, f1_end_csum),
                "历史帧校验失败应返回 ResetNeeded"
            ),
            WalDeltaResult::ResetNeeded
        );

        // 4. WAL 截断为空 / 长度不足历史帧 -> ResetNeeded
        must_ok(fs::write(&wal_path, &wal_bytes[..WAL_HEADER_SIZE]), "写入截断 WAL");
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 1, f1_end_csum),
                "截断 WAL 应返回 ResetNeeded"
            ),
            WalDeltaResult::ResetNeeded
        );

        must_ok(fs::write(&wal_path, b""), "写入空 WAL");
        assert_eq!(
            must_ok(
                parse_wal_delta_frames(&wal_path, wal_salts.0, wal_salts.1, 1, f1_end_csum),
                "空 WAL 应返回 ResetNeeded"
            ),
            WalDeltaResult::ResetNeeded
        );
    }
}
