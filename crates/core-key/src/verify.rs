//! 强制逐库首页 `PBKDF2` + `HMAC-SHA512` 验真闸门。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use memotrace_core_crypto::{
    KeyHex, KeySet, KeyVerifyStatus, normalize_rel_path, verify_first_page_file,
};

use crate::error::KeyError;

/// 已通过强制逐库首页 `HMAC-SHA512` 自检的验证摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedKeySetReport {
    /// 全局主密钥所验证的锚点数据库相对路径（若存在 `master_key`）。
    pub anchor_db_rel_path: Option<String>,
    /// 所有完成逐库首页校验的数据库相对路径清单。
    pub verified_dbs: Vec<String>,
}

/// 在 `db_storage_dir` 下递归枚举真实 `.db` 数据库文件，返回 `(归一化相对路径, 绝对路径)` 列表。
pub fn discover_db_files(db_storage_dir: &Path) -> Result<Vec<(String, PathBuf)>, KeyError> {
    if !db_storage_dir.exists() || !db_storage_dir.is_dir() {
        return Err(KeyError::NoDatabaseFound {
            db_storage_dir: db_storage_dir.display().to_string(),
        });
    }

    let mut out = Vec::new();
    collect_db_files_recursive(db_storage_dir, db_storage_dir, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));

    if out.is_empty() {
        return Err(KeyError::NoDatabaseFound {
            db_storage_dir: db_storage_dir.display().to_string(),
        });
    }
    Ok(out)
}

fn collect_db_files_recursive(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), KeyError> {
    let entries = fs::read_dir(current)
        .map_err(|err| KeyError::io(format!("遍历目录失败: {}", current.display()), &err))?;

    for entry in entries {
        let entry = entry
            .map_err(|err| KeyError::io(format!("读取目录项失败: {}", current.display()), &err))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| KeyError::io(format!("读取文件类型失败: {}", path.display()), &err))?;

        if file_type.is_dir() {
            collect_db_files_recursive(root, &path, out)?;
        } else if file_type.is_file() && is_sqlite_main_db(&path) {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let norm = normalize_rel_path(&rel.to_string_lossy());
            if !norm.is_empty() {
                out.push((norm, path));
            }
        }
    }
    Ok(())
}

fn is_sqlite_main_db(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    if !ext.eq_ignore_ascii_case("db") {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    !lower.ends_with("-wal") && !lower.ends_with("-shm") && !lower.ends_with("-journal")
}

/// 选取用于验证全局 `master_key` 的锚点数据库：
/// 优先 `preferred_sample_db`，其次 `contact.db`（含 `*/contact.db`），最后回退到首个可用 `.db`。
pub fn find_anchor_db(
    db_storage_dir: &Path,
    preferred_sample_db: Option<&str>,
) -> Result<(String, PathBuf), KeyError> {
    let discovered = discover_db_files(db_storage_dir)?;
    if let Some(sample) = preferred_sample_db.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = match_db_in_discovered(db_storage_dir, &discovered, sample) {
            return Ok(found);
        }
        return Err(KeyError::TargetDbNotFound {
            rel_path: normalize_rel_path(sample),
        });
    }

    if let Some(contact_exact) = discovered.iter().find(|(rel, _)| rel == "contact.db") {
        return Ok(contact_exact.clone());
    }
    if let Some(contact_nested) = discovered
        .iter()
        .find(|(rel, _)| rel.rsplit('/').next() == Some("contact.db"))
    {
        return Ok(contact_nested.clone());
    }

    discovered
        .into_iter()
        .next()
        .ok_or_else(|| KeyError::NoDatabaseFound {
            db_storage_dir: db_storage_dir.display().to_string(),
        })
}

fn match_db_in_discovered(
    db_storage_dir: &Path,
    discovered: &[(String, PathBuf)],
    rel_or_path: &str,
) -> Option<(String, PathBuf)> {
    let candidate_path = Path::new(rel_or_path);
    if candidate_path.is_absolute() && candidate_path.is_file() {
        let norm = candidate_path
            .strip_prefix(db_storage_dir)
            .ok()
            .map_or_else(
                || normalize_rel_path(rel_or_path),
                |rel| normalize_rel_path(&rel.to_string_lossy()),
            );
        return Some((norm, candidate_path.to_path_buf()));
    }

    let norm = normalize_rel_path(rel_or_path);
    if norm.is_empty() {
        return None;
    }
    if let Some(exact) = discovered.iter().find(|(rel, _)| *rel == norm) {
        return Some(exact.clone());
    }
    if !norm.contains('/')
        && let Some(by_name) = discovered
            .iter()
            .find(|(rel, _)| rel.rsplit('/').next() == Some(norm.as_str()))
    {
        return Some(by_name.clone());
    }
    None
}

/// 强制逐库 `HMAC-SHA512` 验真闸门：
///
/// - `KeySet` 必须至少包含 `master_key` 或一条 `db_keys` 映射；
/// - 若存在 `master_key`，须通过锚点数据库（`preferred_sample_db`、`contact.db` 或首个可用 `.db`）首页 `HMAC-SHA512` 校验；
/// - 对 `db_keys` 中的每一项，须在 `db_storage_dir` 下解析到真实目标数据库并逐一通过 `verify_first_page_file`；
/// - 若调用方指定了 `target_dbs`，额外确认每个目标库在 `KeySet` 中解析到的密钥同样能通过对应真实库首页校验。
pub fn verify_keyset_against_db_storage(
    key_set: &KeySet,
    db_storage_dir: &Path,
    preferred_sample_db: Option<&str>,
    target_dbs: &[String],
) -> Result<VerifiedKeySetReport, KeyError> {
    if key_set.master_key.is_none() && key_set.db_keys.is_empty() {
        return Err(KeyError::MissingKey {
            detail: "KeySet 中既无全局 master_key 也无 db_keys 映射".to_owned(),
        });
    }

    let discovered = discover_db_files(db_storage_dir)?;
    let mut verified_set = BTreeSet::new();
    let mut anchor_db_rel_path = None;

    if let Some(master_key) = key_set.master_key.as_ref() {
        let (anchor_rel, anchor_path) =
            find_anchor_db_for_keyset(db_storage_dir, &discovered, key_set, preferred_sample_db)?;
        verify_single_db_file(master_key, &anchor_rel, &anchor_path)?;
        verified_set.insert(anchor_rel.clone());
        anchor_db_rel_path = Some(anchor_rel);
    }

    for (raw_rel, db_key) in &key_set.db_keys {
        let Some((resolved_rel, resolved_path)) =
            match_db_in_discovered(db_storage_dir, &discovered, raw_rel)
        else {
            return Err(KeyError::TargetDbNotFound {
                rel_path: normalize_rel_path(raw_rel),
            });
        };
        verify_single_db_file(db_key, &resolved_rel, &resolved_path)?;
        verified_set.insert(resolved_rel);
    }

    for target_rel in target_dbs {
        let trimmed = target_rel.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((resolved_rel, resolved_path)) =
            match_db_in_discovered(db_storage_dir, &discovered, trimmed)
        else {
            return Err(KeyError::TargetDbNotFound {
                rel_path: normalize_rel_path(trimmed),
            });
        };
        if verified_set.contains(&resolved_rel) {
            continue;
        }
        let resolved_key =
            key_set
                .resolve_for_db(&resolved_rel)
                .ok_or_else(|| KeyError::MissingKey {
                    detail: format!("目标数据库 {resolved_rel} 未匹配到可用密钥"),
                })?;
        verify_single_db_file(resolved_key, &resolved_rel, &resolved_path)?;
        verified_set.insert(resolved_rel);
    }

    Ok(VerifiedKeySetReport {
        anchor_db_rel_path,
        verified_dbs: verified_set.into_iter().collect(),
    })
}

fn find_anchor_db_for_keyset(
    db_storage_dir: &Path,
    discovered: &[(String, PathBuf)],
    key_set: &KeySet,
    preferred_sample_db: Option<&str>,
) -> Result<(String, PathBuf), KeyError> {
    if let Some(sample) = preferred_sample_db.map(str::trim).filter(|s| !s.is_empty()) {
        return find_anchor_db(db_storage_dir, Some(sample));
    }

    let is_overridden = |rel: &str| {
        if key_set.db_keys.contains_key(rel) {
            return true;
        }
        rel.rsplit('/')
            .next()
            .is_some_and(|name| key_set.db_keys.contains_key(name))
    };

    if let Some(contact_exact) = discovered
        .iter()
        .find(|(rel, _)| rel == "contact.db" && !is_overridden(rel))
    {
        return Ok(contact_exact.clone());
    }
    if let Some(contact_nested) = discovered
        .iter()
        .find(|(rel, _)| rel.rsplit('/').next() == Some("contact.db") && !is_overridden(rel))
    {
        return Ok(contact_nested.clone());
    }
    if let Some(first_non_overridden) = discovered.iter().find(|(rel, _)| !is_overridden(rel)) {
        return Ok(first_non_overridden.clone());
    }

    find_anchor_db(db_storage_dir, None)
}

/// 对单个数据库文件执行只读首页 `HMAC-SHA512` 校验；拒绝时返回脱敏的 `HmacVerifyFailed`。
pub fn verify_single_db_file(
    key: &KeyHex,
    rel_path: &str,
    db_path: &Path,
) -> Result<(), KeyError> {
    match verify_first_page_file(key, db_path)? {
        KeyVerifyStatus::Verified => Ok(()),
        KeyVerifyStatus::Rejected => Err(KeyError::HmacVerifyFailed {
            rel_path: normalize_rel_path(rel_path),
            key_tag: key.redacted_tag(),
        }),
    }
}
