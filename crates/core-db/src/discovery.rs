//! 微信 4.x 多账号与离线 `xwechat_files` 目录只读探测及工作目录绑定。

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DbError;
use crate::model::AccountProfile;

const IGNORED_SUBDIRS: &[&str] = &[
    "all_users",
    "all users",
    "applet",
    "backup",
    "cache",
    "config",
    "ilink",
    "log",
    "logs",
    "net",
    "radium",
    "temp",
    "tmp",
    "wmpf",
    "xplugin",
    "xwechat",
];

/// 数据源发现渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    /// Windows 默认用户目录探测。
    AutoDefault,
    /// Windows 注册表 `FileSavePath` 探测。
    AutoRegistry,
    /// 配置文件路径探测。
    AutoConfig,
    /// 用户手动指定的离线 `xwechat_files` 备份目录。
    ManualOffline,
}

/// 探测到的候选微信账号描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAccount {
    pub account_id: String,
    pub profile: AccountProfile,
    pub source_kind: SourceKind,
    pub source_account_dir: PathBuf,
    pub decrypted_db_dir: Option<PathBuf>,
    pub has_source_db_storage: bool,
    pub has_decrypted_db: bool,
}

/// 账号只读源目录与工作区明文 `db/` 目录的绑定描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountBinding {
    pub account_id: String,
    pub wxid: String,
    pub display_name: String,
    pub source_account_dir: Option<PathBuf>,
    pub decrypted_db_dir: PathBuf,
}

/// 多账号自动探测配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoverConfig {
    /// 是否扫描 Windows 默认 `xwechat_files` / `xwechat` 路径。
    pub include_windows_defaults: bool,
    /// 是否查询 Windows 注册表 `HKCU\Software\Tencent\Weixin` / `WeChat`。
    pub include_windows_registry: bool,
    /// 额外指定的 `xwechat_files` 根目录列表。
    pub extra_xwechat_roots: Vec<PathBuf>,
    /// 配置文件路径列表（例如 `workspace/config.json`）。
    pub config_paths: Vec<PathBuf>,
    /// 统一工作目录中的 `accounts/` 路径，用于关联已解密 `db/`。
    pub workspace_accounts_dir: Option<PathBuf>,
}

impl DiscoverConfig {
    /// 构建启用全部默认探测途径的标准配置。
    #[must_use]
    pub fn standard(workspace_accounts_dir: Option<PathBuf>) -> Self {
        Self {
            include_windows_defaults: true,
            include_windows_registry: true,
            extra_xwechat_roots: Vec::new(),
            config_paths: Vec::new(),
            workspace_accounts_dir,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PartialConfigFile {
    source_xwechat_dir: Option<PathBuf>,
    xwechat_dir: Option<PathBuf>,
    xwechat_files_dir: Option<PathBuf>,
    #[serde(default)]
    xwechat_roots: Vec<PathBuf>,
    workspace_dir: Option<PathBuf>,
    accounts_dir: Option<PathBuf>,
}

/// 按配置自动探测候选微信账号目录（严格只读，不修改源目录）。
pub fn discover_accounts(config: &DiscoverConfig) -> Result<Vec<DiscoveredAccount>, DbError> {
    let mut candidate_roots: Vec<(PathBuf, SourceKind)> = Vec::new();
    let mut inferred_accounts_dir = config.workspace_accounts_dir.clone();

    for root in &config.extra_xwechat_roots {
        candidate_roots.push((root.clone(), SourceKind::ManualOffline));
    }

    for cfg_path in &config.config_paths {
        if let Some((roots, accounts_dir)) = load_roots_from_config(cfg_path)? {
            for r in roots {
                candidate_roots.push((r, SourceKind::AutoConfig));
            }
            if inferred_accounts_dir.is_none() {
                inferred_accounts_dir = accounts_dir;
            }
        }
    }

    if config.include_windows_registry {
        for root in query_windows_registry_roots() {
            candidate_roots.push((root, SourceKind::AutoRegistry));
        }
    }

    if config.include_windows_defaults {
        for root in discover_wechat_ini_roots() {
            candidate_roots.push((root, SourceKind::AutoConfig));
        }
        for root in default_windows_xwechat_roots() {
            candidate_roots.push((root, SourceKind::AutoDefault));
        }
    }

    let mut seen_dirs = BTreeSet::new();
    let mut discovered = Vec::new();

    for (root, kind) in candidate_roots {
        if !root.is_dir() {
            continue;
        }
        let items = discover_accounts_in_root(&root, inferred_accounts_dir.as_deref(), kind)?;
        for item in items {
            let canonical = fs::canonicalize(&item.source_account_dir)
                .unwrap_or_else(|_| item.source_account_dir.clone());
            if seen_dirs.insert(canonical) {
                discovered.push(item);
            }
        }
    }

    discovered.sort_by(|a, b| a.account_id.cmp(&b.account_id));
    Ok(discovered)
}

/// 在给定 `xwechat_files` 根目录（或单账号目录）中探测账号列表。
pub fn discover_accounts_in_root(
    xwechat_root: &Path,
    workspace_accounts_dir: Option<&Path>,
    source_kind: SourceKind,
) -> Result<Vec<DiscoveredAccount>, DbError> {
    if !xwechat_root.is_dir() {
        return Err(DbError::InvalidSource {
            path: xwechat_root.to_path_buf(),
            reason: "目录不存在或不是有效目录".to_owned(),
        });
    }

    if is_likely_account_dir(xwechat_root) {
        let Some(item) = build_discovered_account(xwechat_root, workspace_accounts_dir, source_kind) else {
            return Ok(Vec::new());
        };
        return Ok(vec![item]);
    }

    let mut out = Vec::new();
    let entries = fs::read_dir(xwechat_root)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if is_ignored_dir_name(&path) {
            continue;
        }
        if !is_likely_account_dir(&path)
            && !has_matching_workspace_db(&path, workspace_accounts_dir)
        {
            continue;
        }
        if let Some(item) = build_discovered_account(&path, workspace_accounts_dir, source_kind) {
            out.push(item);
        }
    }

    out.sort_by(|a, b| a.account_id.cmp(&b.account_id));
    Ok(out)
}

/// 手动指定离线 `xwechat_files` 目录并绑定到工作目录 `accounts/<account_id>/db/`。
pub fn open_offline_source(
    source_xwechat_dir: &Path,
    account_selector: Option<&str>,
    workspace_accounts_dir: &Path,
) -> Result<AccountBinding, DbError> {
    let candidates = discover_accounts_in_root(
        source_xwechat_dir,
        Some(workspace_accounts_dir),
        SourceKind::ManualOffline,
    )?;

    if candidates.is_empty() {
        return Err(DbError::InvalidSource {
            path: source_xwechat_dir.to_path_buf(),
            reason: "未在该离线目录中识别到有效的微信账号目录".to_owned(),
        });
    }

    let chosen = if let Some(selector) = account_selector {
        let trimmed = selector.trim();
        candidates
            .into_iter()
            .find(|c| c.account_id == trimmed || c.profile.wxid == trimmed)
            .ok_or_else(|| DbError::InvalidSource {
                path: source_xwechat_dir.to_path_buf(),
                reason: format!("未找到匹配账号 `{trimmed}`"),
            })?
    } else {
        if candidates.len() > 1 {
            let ids: Vec<String> = candidates.into_iter().map(|c| c.account_id).collect();
            return Err(DbError::InvalidArgument(format!(
                "离线目录存在多个账号，请显式指定 account_selector: {}",
                ids.join(", ")
            )));
        }
        let Some(first) = candidates.into_iter().next() else {
            return Err(DbError::InvalidSource {
                path: source_xwechat_dir.to_path_buf(),
                reason: "候选账号列表为空".to_owned(),
            });
        };
        first
    };

    let decrypted_db_dir = chosen
        .decrypted_db_dir
        .unwrap_or_else(|| workspace_accounts_dir.join(&chosen.account_id).join("db"));

    Ok(AccountBinding {
        account_id: chosen.account_id,
        wxid: chosen.profile.wxid,
        display_name: chosen.profile.display_name,
        source_account_dir: Some(chosen.source_account_dir),
        decrypted_db_dir,
    })
}

type ConfigRoots = (Vec<PathBuf>, Option<PathBuf>);

fn load_roots_from_config(cfg_path: &Path) -> Result<Option<ConfigRoots>, DbError> {
    if !cfg_path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(cfg_path)?;
    let parsed: PartialConfigFile = serde_json::from_str(&raw)?;
    let mut roots = parsed.xwechat_roots;
    if let Some(p) = parsed.source_xwechat_dir {
        roots.push(p);
    }
    if let Some(p) = parsed.xwechat_dir {
        roots.push(p);
    }
    if let Some(p) = parsed.xwechat_files_dir {
        roots.push(p);
    }
    let accounts_dir = parsed
        .accounts_dir
        .or_else(|| parsed.workspace_dir.map(|w| w.join("accounts")));
    Ok(Some((roots, accounts_dir)))
}

#[must_use]
fn default_windows_xwechat_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(profile) = env::var_os("USERPROFILE").map(PathBuf::from) {
        roots.push(profile.join("Documents").join("xwechat_files"));
        roots.push(profile.join("Documents").join("WeChat Files"));
    }
    if let Some(appdata) = env::var_os("APPDATA").map(PathBuf::from) {
        roots.push(appdata.join("Tencent").join("xwechat").join("xwechat_files"));
    }
    roots
}

#[must_use]
fn discover_wechat_ini_roots() -> Vec<PathBuf> {
    let Some(appdata) = env::var_os("APPDATA").map(PathBuf::from) else {
        return Vec::new();
    };
    let config_dirs = [
        appdata.join("Tencent").join("xwechat").join("config"),
        appdata
            .join("Tencent")
            .join("xwechat")
            .join("All Users")
            .join("config"),
        appdata
            .join("Tencent")
            .join("WeChat")
            .join("All Users")
            .join("config"),
    ];
    let mut roots = Vec::new();
    for dir in config_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("ini"))
                && let Ok(raw) = fs::read(&path)
            {
                roots.extend(parse_wechat_ini_roots(&raw));
            }
        }
    }
    roots
}

fn parse_wechat_ini_roots(raw: &[u8]) -> Vec<PathBuf> {
    if raw.is_empty() || raw.contains(&0) {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(raw) else {
        return Vec::new();
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut roots = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('[') || trimmed.starts_with('#') {
            continue;
        }
        let candidate = trimmed
            .split_once('=')
            .map_or(trimmed, |(_, rhs)| rhs.trim());
        let is_drive_or_mydoc = candidate.starts_with("MyDocument:")
            || candidate
                .as_bytes()
                .get(1)
                .is_some_and(|&b| b == b':')
            || candidate.starts_with('/');
        if is_drive_or_mydoc {
            expand_registry_save_path(candidate, &mut roots);
        }
    }
    roots
}

#[cfg(windows)]
fn query_windows_registry_roots() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let mut roots = Vec::new();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for subkey in [r"Software\Tencent\Weixin", r"Software\Tencent\WeChat"] {
        let Ok(key) = hkcu.open_subkey(subkey) else {
            continue;
        };
        let Ok(raw_path) = key.get_value::<String, _>("FileSavePath") else {
            continue;
        };
        expand_registry_save_path(&raw_path, &mut roots);
    }
    roots
}

#[cfg(not(windows))]
fn query_windows_registry_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(any(windows, test))]
fn expand_registry_save_path(raw: &str, out: &mut Vec<PathBuf>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let base = if let Some(rest) = trimmed.strip_prefix("MyDocument:") {
        let suffix = rest.trim_start_matches(['\\', '/']);
        let docs = env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|p| p.join("Documents"));
        match docs {
            Some(d) if suffix.is_empty() => d,
            Some(d) => d.join(suffix),
            None => return,
        }
    } else {
        PathBuf::from(trimmed)
    };
    out.push(base.join("xwechat_files"));
    out.push(base);
}

fn is_ignored_dir_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.') || IGNORED_SUBDIRS.contains(&lower.as_str())
}

fn is_likely_account_dir(path: &Path) -> bool {
    if is_ignored_dir_name(path) {
        return false;
    }
    if path.join("db_storage").is_dir() || path.join("msg").is_dir() {
        return true;
    }
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.starts_with("wxid_"))
}

fn has_matching_workspace_db(account_dir: &Path, workspace_accounts_dir: Option<&Path>) -> bool {
    let Some(ws_root) = workspace_accounts_dir else {
        return false;
    };
    let Some(name) = account_dir.file_name() else {
        return false;
    };
    ws_root.join(name).join("db").is_dir()
}

fn build_discovered_account(
    account_dir: &Path,
    workspace_accounts_dir: Option<&Path>,
    source_kind: SourceKind,
) -> Option<DiscoveredAccount> {
    let account_id = account_dir.file_name()?.to_str()?.to_owned();
    let wxid = extract_wxid_from_account_id(&account_id);
    let db_storage_dir = account_dir.join("db_storage");
    let has_source_db_storage = db_storage_dir.is_dir();

    let decrypted_db_dir = workspace_accounts_dir.map(|root| root.join(&account_id).join("db"));
    let has_decrypted_db = decrypted_db_dir.as_ref().is_some_and(|dir| dir.is_dir());

    let message_shard_count = if has_decrypted_db {
        decrypted_db_dir
            .as_deref()
            .map_or(0, count_message_shards_in_dir)
    } else if has_source_db_storage {
        count_message_shards_in_dir(&db_storage_dir)
    } else {
        0
    };

    Some(DiscoveredAccount {
        account_id: account_id.clone(),
        profile: AccountProfile {
            wxid: wxid.clone(),
            display_name: wxid,
            source_data_dir: account_dir.to_string_lossy().into_owned(),
            message_shard_count,
        },
        source_kind,
        source_account_dir: account_dir.to_path_buf(),
        decrypted_db_dir,
        has_source_db_storage,
        has_decrypted_db,
    })
}

/// 从诸如 `wxid_abc123_4f2a` 的账号目录名还原基础 `wxid`。
#[must_use]
pub(crate) fn extract_wxid_from_account_id(account_id: &str) -> String {
    if account_id.starts_with("wxid_")
        && let Some((head, tail)) = account_id.rsplit_once('_')
        && tail.len() == 4
        && tail.bytes().all(|b| b.is_ascii_hexdigit())
        && head.starts_with("wxid_")
        && head.len() > "wxid_".len()
    {
        return head.to_owned();
    }
    account_id.to_owned()
}

fn count_message_shards_in_dir(dir: &Path) -> usize {
    walkdir::WalkDir::new(dir)
        .max_depth(3)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy();
            crate::schema::is_numbered_shard_filename(&name, "message")
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_wxid_strips_trailing_4_hex_suffix() {
        assert_eq!(
            extract_wxid_from_account_id("wxid_synthetic_alice_4f2a"),
            "wxid_synthetic_alice"
        );
        assert_eq!(
            extract_wxid_from_account_id("wxid_synthetic_alice"),
            "wxid_synthetic_alice"
        );
        assert_eq!(extract_wxid_from_account_id("custom_user"), "custom_user");
    }

    #[test]
    fn expand_registry_path_handles_mydocument_prefix() {
        let mut out = Vec::new();
        expand_registry_save_path("MyDocument:", &mut out);
        if env::var_os("USERPROFILE").is_some() {
            assert_eq!(out.len(), 2);
            assert!(out[0].ends_with("xwechat_files"));
        }

        let mut custom = Vec::new();
        expand_registry_save_path(r"D:\WeChatData", &mut custom);
        assert_eq!(custom[0], PathBuf::from(r"D:\WeChatData\xwechat_files"));
        assert_eq!(custom[1], PathBuf::from(r"D:\WeChatData"));
    }

    #[test]
    fn parse_wechat_ini_roots_expands_custom_dir_and_rejects_binary() {
        let roots = parse_wechat_ini_roots(b"D:\\CustomWeChat\r\n");
        assert_eq!(
            roots,
            vec![
                PathBuf::from(r"D:\CustomWeChat\xwechat_files"),
                PathBuf::from(r"D:\CustomWeChat"),
            ]
        );
        assert_eq!(
            parse_wechat_ini_roots(b"\x00\x01binary"),
            [] as [PathBuf; 0]
        );
    }

    #[test]
    fn config_only_dir_is_not_treated_as_account_dir() {
        let Ok(tmp) = tempfile::tempdir() else {
            panic!("tempdir failed");
        };
        let appdata_like = tmp.path().join("xwechat");
        let cfg_only = appdata_like.join("config");
        if let Err(err) = fs::create_dir_all(&cfg_only) {
            panic!("mkdir failed: {err}");
        }
        assert!(!is_likely_account_dir(&appdata_like));

        let non_wx_dir = tmp.path().join("other_dir");
        if let Err(err) = fs::create_dir_all(non_wx_dir.join("config")) {
            panic!("mkdir failed: {err}");
        }
        assert!(!is_likely_account_dir(&non_wx_dir));

        let valid_acct = tmp.path().join("custom_acct_dir");
        if let Err(err) = fs::create_dir_all(valid_acct.join("db_storage")) {
            panic!("mkdir failed: {err}");
        }
        assert!(is_likely_account_dir(&valid_acct));
    }
}
