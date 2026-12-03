//! WAL-only 快路径 `<target_db>.cfpatch` 崩断安全回滚日志、轻量只读校验与启动自愈恢复。

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::error::CryptoError;
use crate::{SQLCIPHER4_PAGE_SIZE, SQLITE_HEADER_MAGIC};

/// `.cfpatch` 回滚日志固定文件头魔数。
pub const CFPATCH_MAGIC: &[u8; 8] = b"CFPATCH1";

/// `.cfpatch` 回滚日志当前格式版本号。
pub const CFPATCH_VERSION: u32 = 1;

const CFPATCH_HEADER_SIZE: usize = 64;
const CFPATCH_RECORD_SIZE: usize = 4 + SQLCIPHER4_PAGE_SIZE;
const SQLITE_CHANGE_COUNTER_OFFSET: usize = 24;

static CFPATCH_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 启动或同步前 `.cfpatch` 自愈恢复统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalPatchRecoveryReport {
    /// 已校验并成功回滚旧页、清理 `.cfpatch` 的未完成修补数。
    pub rolled_back_patches: usize,
    /// 已清理的残缺 `.cfpatch.tmp` 临时文件数。
    pub cleaned_temp_files: usize,
}

/// 推导目标明文库对应的 `.cfpatch` 回滚日志路径（`<target_db>.cfpatch`）。
#[must_use]
pub fn cfpatch_path_for(target_db: &Path) -> PathBuf {
    let mut os = OsString::from(target_db.as_os_str());
    os.push(".cfpatch");
    PathBuf::from(os)
}

/// 扫描目标明文库目录，清理残缺 `.cfpatch.tmp` 并校验回放未完成的 `.cfpatch` 回滚日志，
/// 保证 `accounts/<account_id>/db/*.db` 始终为独立完整的单文件明文 `SQLite`。
pub fn recover_pending_wal_patches(
    target_db_dir: &Path,
) -> Result<WalPatchRecoveryReport, CryptoError> {
    if !target_db_dir.exists() {
        return Ok(WalPatchRecoveryReport::default());
    }

    let mut temp_files = Vec::new();
    let mut patch_files = Vec::new();

    for entry in WalkDir::new(target_db_dir).follow_links(false) {
        let entry = entry.map_err(|err| CryptoError::Io {
            context: format!("扫描 .cfpatch 回滚日志失败: {}", target_db_dir.display()),
            message: err.to_string(),
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str() else {
            continue;
        };
        if name.ends_with(".cfpatch.tmp") {
            temp_files.push(entry.into_path());
        } else if name.ends_with(".cfpatch") {
            patch_files.push(entry.into_path());
        }
    }

    temp_files.sort();
    patch_files.sort();

    let mut report = WalPatchRecoveryReport::default();

    for tmp_path in temp_files {
        match fs::remove_file(&tmp_path) {
            Ok(()) => {
                report.cleaned_temp_files += 1;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(CryptoError::io(
                    format!("清理残缺 .cfpatch.tmp 失败: {}", tmp_path.display()),
                    &err,
                ));
            }
        }
    }

    for patch_path in patch_files {
        let Some(target_db) = target_db_from_cfpatch_path(&patch_path) else {
            return Err(CryptoError::Io {
                context: format!("解析 .cfpatch 目标库路径失败: {}", patch_path.display()),
                message: "非法的 .cfpatch 文件名".to_owned(),
            });
        };
        rollback_single_cfpatch(&patch_path, &target_db)?;
        report.rolled_back_patches += 1;
    }

    Ok(report)
}

/// 读取已解密明文 `SQLite` 文件的 `(byte_len, change_counter)` 状态；不合法时返回 `None`。
#[must_use]
pub(crate) fn read_sqlite_file_state(db_path: &Path) -> Option<(u64, u32)> {
    let mut file = File::open(db_path).ok()?;
    let len = file.metadata().ok()?.len();
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE).ok()?;
    if len < page_size_u64 || !len.is_multiple_of(page_size_u64) {
        return None;
    }

    let mut head = [0_u8; 32];
    file.read_exact(&mut head).ok()?;
    if &head[..SQLITE_HEADER_MAGIC.len()] != SQLITE_HEADER_MAGIC {
        return None;
    }

    let cc_bytes = [
        head[SQLITE_CHANGE_COUNTER_OFFSET],
        head[SQLITE_CHANGE_COUNTER_OFFSET + 1],
        head[SQLITE_CHANGE_COUNTER_OFFSET + 2],
        head[SQLITE_CHANGE_COUNTER_OFFSET + 3],
    ];
    Some((len, u32::from_be_bytes(cc_bytes)))
}

/// 对目标明文 `SQLite` 执行 WAL-only 原地快路径修补：
/// 1. 排他写入 `.cfpatch.tmp` + `sync_all` + 原子 `rename` 到 `.cfpatch`；
/// 2. 覆写受影响新页并 `set_len` + `sync_all`；
/// 3. 关闭写句柄后执行轻量只读冒烟校验，失败时立即从 `.cfpatch` 回滚；
/// 4. 校验通过后删除 `.cfpatch`。
pub(crate) fn apply_wal_fast_patch(
    target_db: &Path,
    rel_label: &str,
    patched_pages: &[(u32, [u8; SQLCIPHER4_PAGE_SIZE])],
    final_db_size_pages: u32,
) -> Result<(), CryptoError> {
    if final_db_size_pages == 0 {
        return Err(CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: "WAL 提交的目标页数不能为 0".to_owned(),
        });
    }

    let cfpatch_path = cfpatch_path_for(target_db);
    if cfpatch_path.exists() {
        return Err(CryptoError::Io {
            context: format!("写入 .cfpatch 回滚日志失败: {}", cfpatch_path.display()),
            message: "目标库存在尚未恢复的 .cfpatch 文件".to_owned(),
        });
    }

    let mut target_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(target_db)
        .map_err(|err| {
            CryptoError::io(
                format!("打开目标明文库执行 WAL 快路径失败: {}", target_db.display()),
                &err,
            )
        })?;

    write_cfpatch_file(
        target_db,
        &cfpatch_path,
        &mut target_file,
        patched_pages,
        final_db_size_pages,
    )?;

    if let Err(err) =
        write_patched_pages_and_sync(&mut target_file, patched_pages, final_db_size_pages)
    {
        drop(target_file);
        let _ = rollback_single_cfpatch(&cfpatch_path, target_db);
        return Err(err);
    }
    drop(target_file);

    if let Err(smoke_err) = verify_wal_patch_smoke(target_db, final_db_size_pages, rel_label) {
        if let Err(rb_err) = rollback_single_cfpatch(&cfpatch_path, target_db) {
            return Err(CryptoError::QuickCheckFailed {
                rel_path: rel_label.to_owned(),
                detail: format!("{smoke_err}；且自动回滚失败: {rb_err}"),
            });
        }
        return Err(smoke_err);
    }

    fs::remove_file(&cfpatch_path).map_err(|err| {
        CryptoError::io(
            format!("删除已提交 .cfpatch 回滚日志失败: {}", cfpatch_path.display()),
            &err,
        )
    })?;

    Ok(())
}

/// 轻量只读冒烟校验：16B `SQLite` 魔数、页对齐且 `>= expected_min_pages * 4096`，
/// 并以只读方式打开执行 `SELECT count(*) FROM sqlite_master` 与 `PRAGMA schema_version`。
pub(crate) fn verify_wal_patch_smoke(
    target_db: &Path,
    expected_min_pages: u32,
    rel_label: &str,
) -> Result<(), CryptoError> {
    let mut file = File::open(target_db).map_err(|err| CryptoError::QuickCheckFailed {
        rel_path: rel_label.to_owned(),
        detail: format!("无法打开待校验目标库: {err}"),
    })?;
    let len = file
        .metadata()
        .map_err(|err| CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: format!("读取目标库长度失败: {err}"),
        })?
        .len();
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);
    let min_expected_bytes = u64::from(expected_min_pages.max(1)) * page_size_u64;
    if len < min_expected_bytes || !len.is_multiple_of(page_size_u64) {
        return Err(CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: format!(
                "目标库字节长度 {len} 非页对齐或小于期望最小长度 {min_expected_bytes}"
            ),
        });
    }

    let mut magic = [0_u8; 16];
    file.read_exact(&mut magic)
        .map_err(|err| CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: format!("读取 SQLite 文件头失败: {err}"),
        })?;
    drop(file);

    if &magic != SQLITE_HEADER_MAGIC {
        return Err(CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: "目标库缺失 SQLite format 3\\0 文件头魔数".to_owned(),
        });
    }

    let conn = Connection::open_with_flags(
        target_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| CryptoError::QuickCheckFailed {
        rel_path: rel_label.to_owned(),
        detail: format!("只读打开 SQLite 失败: {err}"),
    })?;

    let _table_count: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master;", [], |row| row.get(0))
        .map_err(|err| CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: format!("查询 sqlite_master 失败: {err}"),
        })?;

    let _schema_version: i64 = conn
        .query_row("PRAGMA schema_version;", [], |row| row.get(0))
        .map_err(|err| CryptoError::QuickCheckFailed {
            rel_path: rel_label.to_owned(),
            detail: format!("读取 PRAGMA schema_version 失败: {err}"),
        })?;

    Ok(())
}

fn write_cfpatch_file(
    target_db: &Path,
    cfpatch_path: &Path,
    target_file: &mut File,
    patched_pages: &[(u32, [u8; SQLCIPHER4_PAGE_SIZE])],
    final_db_size_pages: u32,
) -> Result<(), CryptoError> {
    let original_target_len = target_file
        .metadata()
        .map_err(|err| CryptoError::io("读取目标库原始元数据失败", &err))?
        .len();
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);
    if original_target_len < page_size_u64 || !original_target_len.is_multiple_of(page_size_u64) {
        return Err(CryptoError::InvalidPageLayout {
            actual_bytes: usize::try_from(original_target_len).unwrap_or(usize::MAX),
        });
    }
    let original_page_count = u32::try_from(original_target_len / page_size_u64).map_err(|_| {
        CryptoError::InvalidPageLayout {
            actual_bytes: usize::MAX,
        }
    })?;

    let mut backup_pgnos = BTreeSet::new();
    for &(pgno, _) in patched_pages {
        if pgno >= 1 && pgno <= original_page_count {
            backup_pgnos.insert(pgno);
        }
    }
    if final_db_size_pages < original_page_count {
        for pgno in (final_db_size_pages + 1)..=original_page_count {
            backup_pgnos.insert(pgno);
        }
    }

    let mut payload = Vec::with_capacity(backup_pgnos.len() * CFPATCH_RECORD_SIZE);
    let mut page_buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    for pgno in backup_pgnos {
        let offset = u64::from(pgno - 1) * page_size_u64;
        target_file
            .seek(SeekFrom::Start(offset))
            .map_err(|err| CryptoError::io("定位目标库旧页失败", &err))?;
        target_file
            .read_exact(&mut page_buf)
            .map_err(|err| CryptoError::io("读取目标库旧页失败", &err))?;
        payload.extend_from_slice(&pgno.to_le_bytes());
        payload.extend_from_slice(&page_buf);
    }

    let patch_page_count = u32::try_from(payload.len() / CFPATCH_RECORD_SIZE).map_err(|_| {
        CryptoError::InvalidPageLayout {
            actual_bytes: payload.len(),
        }
    })?;
    let payload_sha256: [u8; 32] = Sha256::digest(&payload).into();
    let page_size_u32 = u32::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);

    let mut header = [0_u8; CFPATCH_HEADER_SIZE];
    header[0..8].copy_from_slice(CFPATCH_MAGIC);
    header[8..12].copy_from_slice(&CFPATCH_VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&page_size_u32.to_le_bytes());
    header[16..20].copy_from_slice(&original_page_count.to_le_bytes());
    header[20..28].copy_from_slice(&original_target_len.to_le_bytes());
    header[28..32].copy_from_slice(&patch_page_count.to_le_bytes());
    header[32..64].copy_from_slice(&payload_sha256);

    let (tmp_path, mut tmp_file) = create_exclusive_cfpatch_temp(target_db)?;
    if let Err(err) = tmp_file
        .write_all(&header)
        .and_then(|()| tmp_file.write_all(&payload))
        .and_then(|()| tmp_file.flush())
        .and_then(|()| tmp_file.sync_all())
    {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(CryptoError::io(
            format!("写入 .cfpatch.tmp 失败: {}", tmp_path.display()),
            &err,
        ));
    }
    drop(tmp_file);

    if let Err(err) = fs::rename(&tmp_path, cfpatch_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CryptoError::io(
            format!("原子落盘 .cfpatch 失败: {}", cfpatch_path.display()),
            &err,
        ));
    }

    Ok(())
}

fn write_patched_pages_and_sync(
    target_file: &mut File,
    patched_pages: &[(u32, [u8; SQLCIPHER4_PAGE_SIZE])],
    final_db_size_pages: u32,
) -> Result<(), CryptoError> {
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);
    for (pgno, page_bytes) in patched_pages {
        if *pgno == 0 || *pgno > final_db_size_pages {
            continue;
        }
        let offset = u64::from(*pgno - 1) * page_size_u64;
        target_file
            .seek(SeekFrom::Start(offset))
            .map_err(|err| CryptoError::io("定位目标库修补页失败", &err))?;
        target_file
            .write_all(page_bytes)
            .map_err(|err| CryptoError::io("写入目标库修补页失败", &err))?;
    }

    let new_len = u64::from(final_db_size_pages) * page_size_u64;
    target_file
        .set_len(new_len)
        .map_err(|err| CryptoError::io("调整目标库长度失败", &err))?;
    target_file
        .sync_all()
        .map_err(|err| CryptoError::io("同步目标库落盘失败", &err))?;
    Ok(())
}

struct VerifiedCfpatch {
    original_target_len: u64,
    records: Vec<(u32, [u8; SQLCIPHER4_PAGE_SIZE])>,
}

fn rollback_single_cfpatch(cfpatch_path: &Path, target_db: &Path) -> Result<(), CryptoError> {
    let verified = read_and_verify_cfpatch(cfpatch_path)?;
    let page_size_u64 = u64::try_from(SQLCIPHER4_PAGE_SIZE).unwrap_or(4096);

    if let Some(parent) = target_db.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CryptoError::io(format!("创建目标目录失败: {}", parent.display()), &err))?;
    }
    let mut target_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(target_db)
        .map_err(|err| {
            CryptoError::io(
                format!("打开目标库回放 .cfpatch 失败: {}", target_db.display()),
                &err,
            )
        })?;

    for (pgno, old_page) in &verified.records {
        let offset = u64::from(*pgno - 1) * page_size_u64;
        target_file
            .seek(SeekFrom::Start(offset))
            .map_err(|err| CryptoError::io("定位回滚旧页失败", &err))?;
        target_file
            .write_all(old_page)
            .map_err(|err| CryptoError::io("回放旧页数据失败", &err))?;
    }

    target_file
        .set_len(verified.original_target_len)
        .map_err(|err| CryptoError::io("恢复目标库原始长度失败", &err))?;
    target_file
        .sync_all()
        .map_err(|err| CryptoError::io("同步回滚目标库落盘失败", &err))?;
    drop(target_file);

    fs::remove_file(cfpatch_path).map_err(|err| {
        CryptoError::io(
            format!("清理已回滚 .cfpatch 失败: {}", cfpatch_path.display()),
            &err,
        )
    })?;

    Ok(())
}

fn read_and_verify_cfpatch(cfpatch_path: &Path) -> Result<VerifiedCfpatch, CryptoError> {
    let mut patch_file = File::open(cfpatch_path).map_err(|err| {
        CryptoError::io(
            format!("打开 .cfpatch 回滚日志失败: {}", cfpatch_path.display()),
            &err,
        )
    })?;
    let patch_len = patch_file
        .metadata()
        .map_err(|err| {
            CryptoError::io(
                format!("读取 .cfpatch 元数据失败: {}", cfpatch_path.display()),
                &err,
            )
        })?
        .len();
    if patch_len < u64::try_from(CFPATCH_HEADER_SIZE).unwrap_or(64) {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 头部失败: {}", cfpatch_path.display()),
            message: format!("文件长度 {patch_len} 小于 64 字节固定头"),
        });
    }

    let mut hdr = [0_u8; CFPATCH_HEADER_SIZE];
    patch_file.read_exact(&mut hdr).map_err(|err| {
        CryptoError::io(
            format!("读取 .cfpatch 头部失败: {}", cfpatch_path.display()),
            &err,
        )
    })?;

    let (original_page_count, original_target_len, patch_page_count, expected_sha256) =
        parse_cfpatch_header(&hdr, patch_len, cfpatch_path)?;

    let mut hasher = Sha256::new();
    let record_count = usize::try_from(patch_page_count).unwrap_or(0);
    let mut records = Vec::with_capacity(record_count);
    let mut pgno_buf = [0_u8; 4];

    for _ in 0..record_count {
        patch_file.read_exact(&mut pgno_buf).map_err(|err| {
            CryptoError::io(
                format!("读取 .cfpatch 页号失败: {}", cfpatch_path.display()),
                &err,
            )
        })?;
        let pgno = u32::from_le_bytes(pgno_buf);
        if pgno == 0 || pgno > original_page_count {
            return Err(CryptoError::Io {
                context: format!("校验 .cfpatch 页号越界: {}", cfpatch_path.display()),
                message: format!("非法旧页号 {pgno}（original_page_count={original_page_count}）"),
            });
        }
        let mut old_page = [0_u8; SQLCIPHER4_PAGE_SIZE];
        patch_file.read_exact(&mut old_page).map_err(|err| {
            CryptoError::io(
                format!("读取 .cfpatch 旧页数据失败: {}", cfpatch_path.display()),
                &err,
            )
        })?;
        hasher.update(pgno_buf);
        hasher.update(old_page);
        records.push((pgno, old_page));
    }

    let actual_sha256: [u8; 32] = hasher.finalize().into();
    if actual_sha256 != expected_sha256 {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 摘要失败: {}", cfpatch_path.display()),
            message: "payload_sha256 校验不匹配，拒绝回放已损坏回滚日志".to_owned(),
        });
    }

    Ok(VerifiedCfpatch {
        original_target_len,
        records,
    })
}

fn parse_cfpatch_header(
    hdr: &[u8; CFPATCH_HEADER_SIZE],
    patch_len: u64,
    cfpatch_path: &Path,
) -> Result<(u32, u64, u32, [u8; 32]), CryptoError> {
    if &hdr[0..8] != CFPATCH_MAGIC {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 魔数失败: {}", cfpatch_path.display()),
            message: "魔数不匹配 CFPATCH1".to_owned(),
        });
    }
    let version = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    if version != CFPATCH_VERSION {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 版本失败: {}", cfpatch_path.display()),
            message: format!("不支持的 .cfpatch 版本 {version}"),
        });
    }
    let page_size = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
    if usize::try_from(page_size).ok() != Some(SQLCIPHER4_PAGE_SIZE) {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 页大小失败: {}", cfpatch_path.display()),
            message: format!("页大小 {page_size} 与要求 {SQLCIPHER4_PAGE_SIZE} 不符"),
        });
    }

    let original_page_count = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let original_target_len = u64::from_le_bytes([
        hdr[20], hdr[21], hdr[22], hdr[23], hdr[24], hdr[25], hdr[26], hdr[27],
    ]);
    let patch_page_count = u32::from_le_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);
    let expected_sha256: [u8; 32] = hdr[32..64]
        .try_into()
        .map_err(|_| CryptoError::CipherError("解析 .cfpatch payload_sha256 失败".to_owned()))?;

    let page_size_u64 = u64::from(page_size);
    if original_page_count == 0
        || original_target_len != u64::from(original_page_count) * page_size_u64
    {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 原始长度失败: {}", cfpatch_path.display()),
            message: format!(
                "original_page_count={original_page_count} 与 original_target_len={original_target_len} 不一致"
            ),
        });
    }

    let record_size_u64 = u64::try_from(CFPATCH_RECORD_SIZE).unwrap_or(4100);
    let header_size_u64 = u64::try_from(CFPATCH_HEADER_SIZE).unwrap_or(64);
    let expected_patch_len = u64::from(patch_page_count)
        .checked_mul(record_size_u64)
        .and_then(|n| n.checked_add(header_size_u64));
    if expected_patch_len != Some(patch_len) {
        return Err(CryptoError::Io {
            context: format!("校验 .cfpatch 总长度失败: {}", cfpatch_path.display()),
            message: format!("文件长度 {patch_len} 与头声明记录数 {patch_page_count} 不匹配"),
        });
    }

    Ok((
        original_page_count,
        original_target_len,
        patch_page_count,
        expected_sha256,
    ))
}

fn target_db_from_cfpatch_path(cfpatch_path: &Path) -> Option<PathBuf> {
    let name = cfpatch_path.file_name()?.to_str()?;
    let target_name = name.strip_suffix(".cfpatch")?;
    if target_name.is_empty() {
        return None;
    }
    Some(cfpatch_path.with_file_name(target_name))
}

fn create_exclusive_cfpatch_temp(target_db: &Path) -> Result<(PathBuf, File), CryptoError> {
    let parent = target_db.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target_db
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("chatfolio");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());

    for _ in 0..64_u8 {
        let seq = CFPATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.{nanos}.cfpatch.tmp"));
        match OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(CryptoError::io(
                    format!("排他创建 .cfpatch.tmp 失败: {}", candidate.display()),
                    &err,
                ));
            }
        }
    }

    Err(CryptoError::Io {
        context: format!("排他创建 .cfpatch.tmp 失败: {}", target_db.display()),
        message: "重试分配唯一 .cfpatch.tmp 文件名次数耗尽".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use core::fmt;
    use tempfile::TempDir;

    use super::*;
    use crate::test_support::build_plaintext_sqlite_with_reserve;

    fn must_ok<T, E: fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err}"),
        }
    }

    fn split_pages(bytes: &[u8]) -> Vec<(u32, [u8; SQLCIPHER4_PAGE_SIZE])> {
        let (chunks, _) = bytes.as_chunks::<SQLCIPHER4_PAGE_SIZE>();
        chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, chunk)| {
                let pgno = u32::try_from(idx + 1).ok()?;
                Some((pgno, *chunk))
            })
            .collect()
    }

    #[test]
    fn recover_cleans_orphan_cfpatch_tmp_without_touching_target_db() {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let db_dir = tmp.path().join("db");
        must_ok(fs::create_dir_all(&db_dir), "创建 db 目录");

        let plain_v1 = must_ok(
            build_plaintext_sqlite_with_reserve(
                tmp.path(),
                "v1.sqlite",
                &[
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);",
                    "INSERT INTO items VALUES (1, 'v1-intact');",
                ],
            ),
            "构造 v1 明文库",
        );
        let target_db = db_dir.join("message_0.db");
        must_ok(fs::write(&target_db, &plain_v1), "写入目标库");

        let orphan_tmp1 = db_dir.join(".message_0.db.123.0.cfpatch.tmp");
        let orphan_tmp2 = db_dir.join("message_0.db.cfpatch.tmp");
        must_ok(fs::write(&orphan_tmp1, b"CFPATCH1-incomplete"), "写入残缺 tmp1");
        must_ok(fs::write(&orphan_tmp2, b"half"), "写入残缺 tmp2");

        let report = must_ok(
            recover_pending_wal_patches(&db_dir),
            "执行启动恢复清理残缺 .cfpatch.tmp",
        );
        assert_eq!(report.cleaned_temp_files, 2);
        assert_eq!(report.rolled_back_patches, 0);
        assert!(!orphan_tmp1.exists());
        assert!(!orphan_tmp2.exists());
        assert_eq!(must_ok(fs::read(&target_db), "读取目标库"), plain_v1);
    }

    fn build_items_sqlite(root: &Path, name: &str, row_count: usize, prefix: &str) -> Vec<u8> {
        let mut stmts = vec!["CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);".to_owned()];
        for i in 1..=row_count {
            stmts.push(format!(
                "INSERT INTO items VALUES ({i}, '{prefix}-{i:04}-0123456789abcdef0123456789abcdef0123456789abcdef');"
            ));
        }
        let refs: Vec<&str> = stmts.iter().map(String::as_str).collect();
        must_ok(
            build_plaintext_sqlite_with_reserve(root, name, &refs),
            "构造合成明文库",
        )
    }

    #[test]
    fn crash_during_page_write_or_before_delete_recovers_byte_for_byte_even_across_rounds() {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let db_dir = tmp.path().join("db").join("message");
        must_ok(fs::create_dir_all(&db_dir), "创建 message 子目录");

        let v1_bytes = build_items_sqlite(tmp.path(), "v1.sqlite", 1, "msg-v1");
        let v2_bytes = build_items_sqlite(tmp.path(), "v2.sqlite", 200, "msg-v2-padding");
        let v3_bytes = build_items_sqlite(tmp.path(), "v3.sqlite", 1, "msg-v3-shrunk");
        assert!(v2_bytes.len() > v1_bytes.len());
        assert!(v3_bytes.len() < v2_bytes.len());

        let target_db = db_dir.join("message_0.db");
        must_ok(fs::write(&target_db, &v1_bytes), "写入初始 v1");

        // 第 1 次：完整正常应用 v1 -> v2（含页数增长）
        let v2_pages = split_pages(&v2_bytes);
        let v2_page_count = u32::try_from(v2_pages.len()).unwrap_or(1);
        must_ok(
            apply_wal_fast_patch(&target_db, "message/message_0.db", &v2_pages, v2_page_count),
            "第 1 次快路径 v1 -> v2",
        );
        assert!(!cfpatch_path_for(&target_db).exists());
        assert_eq!(must_ok(fs::read(&target_db), "校验 v2 落盘"), v2_bytes);

        // 第 2 次：模拟 v2 -> v3（页数收缩）写入 .cfpatch 后仅写部分页且发生崩溃
        let v3_pages = split_pages(&v3_bytes);
        let v3_page_count = u32::try_from(v3_pages.len()).unwrap_or(1);
        let cfpatch_path = cfpatch_path_for(&target_db);
        {
            let mut file = must_ok(
                OpenOptions::new().read(true).write(true).open(&target_db),
                "打开 v2 目标库",
            );
            must_ok(
                write_cfpatch_file(&target_db, &cfpatch_path, &mut file, &v3_pages[..1], v3_page_count),
                "落盘 v2->v3 .cfpatch",
            );
            // 仅覆写第 1 页并截断，制造半写崩溃态
            must_ok(
                write_patched_pages_and_sync(&mut file, &v3_pages[..1], v3_page_count),
                "写入部分页模拟崩溃",
            );
        }
        assert!(cfpatch_path.exists());

        // 启动自愈恢复：必须完整回滚回 v2（含被截断的尾页），且清除 .cfpatch
        let report = must_ok(
            recover_pending_wal_patches(tmp.path().join("db").as_path()),
            "执行崩溃后自愈恢复",
        );
        assert_eq!(report.rolled_back_patches, 1);
        assert!(!cfpatch_path.exists());
        assert_eq!(must_ok(fs::read(&target_db), "校验恢复后与 v2 字节一致"), v2_bytes);

        // 节点 3：全部新页已写入并通过冒烟校验，但在删除 .cfpatch 前崩溃 -> 恢复仍回到 v2
        {
            let mut file = must_ok(
                OpenOptions::new().read(true).write(true).open(&target_db),
                "再次打开 v2 目标库",
            );
            must_ok(
                write_cfpatch_file(&target_db, &cfpatch_path, &mut file, &v3_pages, v3_page_count),
                "落盘节点 3 .cfpatch",
            );
            must_ok(
                write_patched_pages_and_sync(&mut file, &v3_pages, v3_page_count),
                "写入完整 v3 页",
            );
        }
        must_ok(
            verify_wal_patch_smoke(&target_db, v3_page_count, "message/message_0.db"),
            "节点 3 轻量校验通过",
        );
        let report_node3 = must_ok(
            recover_pending_wal_patches(tmp.path().join("db").as_path()),
            "节点 3 崩溃恢复",
        );
        assert_eq!(report_node3.rolled_back_patches, 1);
        assert!(!cfpatch_path.exists());
        assert_eq!(must_ok(fs::read(&target_db), "节点 3 恢复应回到 v2"), v2_bytes);
    }

    #[test]
    fn smoke_check_failure_auto_rolls_back_and_corrupt_cfpatch_is_rejected() {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let db_dir = tmp.path().join("db");
        must_ok(fs::create_dir_all(&db_dir), "创建 db 目录");

        let v1_bytes = must_ok(
            build_plaintext_sqlite_with_reserve(
                tmp.path(),
                "v1.sqlite",
                &[
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);",
                    "INSERT INTO items VALUES (1, 'safe-v1');",
                ],
            ),
            "构造 v1",
        );
        let target_db = db_dir.join("contact.db");
        must_ok(fs::write(&target_db, &v1_bytes), "写入 v1");

        // 构造损坏的“新第 1 页”（破坏 SQLite 魔数），触发轻量校验失败与即时自动回滚
        let bad_pages = vec![(1_u32, [0xde_u8; SQLCIPHER4_PAGE_SIZE])];
        let err = apply_wal_fast_patch(
            &target_db,
            "contact/contact.db",
            &bad_pages,
            u32::try_from(v1_bytes.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(2),
        );
        assert!(matches!(err, Err(CryptoError::QuickCheckFailed { .. })));
        assert!(!cfpatch_path_for(&target_db).exists());
        assert_eq!(must_ok(fs::read(&target_db), "失败后必须自动回滚回 v1"), v1_bytes);

        // 篡改 .cfpatch 中的 payload 字节：recover_pending_wal_patches 必须拒绝应用且不破坏目标库
        let cfpatch_path = cfpatch_path_for(&target_db);
        {
            let mut file = must_ok(
                OpenOptions::new().read(true).write(true).open(&target_db),
                "打开目标库",
            );
            must_ok(
                write_cfpatch_file(&target_db, &cfpatch_path, &mut file, &[(1_u32, [0_u8; SQLCIPHER4_PAGE_SIZE])], 2),
                "写入合法 .cfpatch",
            );
        }
        let mut patch_bytes = must_ok(fs::read(&cfpatch_path), "读取 .cfpatch");
        let last = patch_bytes.len() - 1;
        patch_bytes[last] ^= 0xff;
        must_ok(fs::write(&cfpatch_path, &patch_bytes), "写入篡改 .cfpatch");

        let recover_err = recover_pending_wal_patches(&db_dir);
        assert!(recover_err.is_err());
        assert!(cfpatch_path.exists());
        assert_eq!(must_ok(fs::read(&target_db), "篡改回滚日志不得改写目标库"), v1_bytes);
    }

    #[test]
    fn lightweight_smoke_check_handles_proprietary_vtable_and_wal_mode_header() {
        let tmp = must_ok(TempDir::new(), "创建临时目录");
        let db_path = tmp.path().join("fts_wal_hdr.db");
        let _initial = must_ok(
            build_plaintext_sqlite_with_reserve(
                tmp.path(),
                "fts_wal_hdr.db",
                &[
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT);",
                    "INSERT INTO items VALUES (1, 'ok');",
                ],
            ),
            "构造基础库",
        );

        {
            let conn = must_ok(Connection::open(&db_path), "打开库注入虚表定义");
            must_ok(
                conn.execute_batch(
                    "PRAGMA writable_schema = ON;
                     INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
                     VALUES ('table', 'fts_v', 'fts_v', 0, 'CREATE VIRTUAL TABLE fts_v USING fts5(body, tokenize=MMFtsTokenizer)');
                     PRAGMA writable_schema = OFF;",
                ),
                "写入虚表定义",
            );
        }

        let mut bytes = must_ok(fs::read(&db_path), "读取含虚表库");
        bytes[18] = 2;
        bytes[19] = 2;
        must_ok(fs::write(&db_path, &bytes), "写入 WAL 头标志");

        let pages = u32::try_from(bytes.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(2);
        must_ok(
            verify_wal_patch_smoke(&db_path, pages, "fts_wal_hdr.db"),
            "含私有分词器虚表与 WAL 头标志位的库轻量冒烟校验必须通过",
        );

        let state = read_sqlite_file_state(&db_path);
        assert!(state.is_some());
    }
}
