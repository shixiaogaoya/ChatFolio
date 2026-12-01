//! `add-setup-wizard` 桌面引导向导核心服务、DTO 契约、脱敏错误映射与只读/DPAPI 编排。

use core::fmt;
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use chatfolio_core_crypto::{
    DbDecryptOutcome, DecryptAccountOptions, KeyHex, KeyMode, KeySet, OfflineEmoticonKey,
    OfflineV2MediaKey, decrypt_account,
};
use chatfolio_core_db::{
    DiscoverConfig, PlaintextImportMetadata, PlaintextImportOptions, SourceKind, discover_accounts,
    import_plaintext_db_dir as core_import_plaintext_db_dir, read_account_self_identity,
    read_plaintext_import_metadata,
};
use chatfolio_core_key::{
    AccountSourceKind, ExternalKeyProvider, KEY_RULES_DIR_NAME, KeyError, KeyProvider,
    KeyRequest, LoadedRulePackSummary, ReadOnlyMemoryScanner, ScanControl, ScanProgress,
    VaultMetadata, VerifiedKeySetReport, WechatRuntimeDiagnostics, discover_providers,
    list_vault_accounts, load_and_verify_vault, load_effective_scan_rules,
    probe_wechat_runtime_diagnostics, save_verified_vault, validate_account_id, vault_file_path,
    verify_keyset_against_db_storage,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::config::{self, ConfigPaths, GlobalConfig};
pub use crate::error::{AppError, SetupErrorDto};
use crate::fts::{FtsDecryptGuard, FtsState};
use crate::viewer::{AccountWriteGuard, ViewerState};

/// 候选账号聚合视图条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct SetupAccountItem {
    pub account_id: String,
    pub wxid: String,
    pub display_name: String,
    pub nick_name: Option<String>,
    pub alias: Option<String>,
    pub has_avatar: bool,
    pub source_kind: String,
    pub source_account_dir: Option<String>,
    pub db_storage_dir: Option<String>,
    pub has_source_db_storage: bool,
    pub has_vault: bool,
    pub has_decrypted_db: bool,
    pub is_active: bool,
    pub latest_activity_unix: Option<u64>,
    pub decrypted_db_count: usize,
}

/// 外部 `providers/` CLI 扩展清单 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExternalProviderItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub timeout_secs: u64,
    pub supports_per_db_keys: bool,
    pub supports_v2_media_key: bool,
}

/// 内存只读扫 Key 实时进度事件 DTO（不包含任何明文密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanProgressDto {
    pub phase: String,
    pub candidates_tested: usize,
    pub candidates_budget: Option<usize>,
    pub matched_dbs: usize,
    pub total_dbs: usize,
    pub message: String,
}

impl From<ScanProgress> for ScanProgressDto {
    fn from(progress: ScanProgress) -> Self {
        Self {
            phase: progress.phase.as_str().to_owned(),
            candidates_tested: progress.candidates_tested,
            candidates_budget: progress.candidates_budget,
            matched_dbs: progress.matched_dbs,
            total_dbs: progress.total_dbs,
            message: progress.message,
        }
    }
}

/// 本机 `0x0410` 只读扫 Key 请求参数。
#[derive(Debug, Clone, Deserialize)]
pub struct ScanAccountKeyInput {
    pub account_id: String,
    pub wxid: String,
    pub db_storage_dir: String,
    pub source_account_dir: Option<String>,
    pub is_offline: bool,
}

/// 手动导入密钥请求参数（析构时自动擦除明文载荷）。
#[derive(Clone, Deserialize)]
pub struct ImportManualKeyInput {
    pub account_id: String,
    pub wxid: String,
    pub db_storage_dir: String,
    pub source_account_dir: Option<String>,
    pub is_offline: bool,
    pub input_mode: String,
    pub secret_payload: String,
    pub key_mode: String,
    pub offline_v2_key_hex: Option<String>,
    pub offline_v2_xor_hex: Option<String>,
    #[serde(default)]
    pub offline_emoticon_key_hex: Option<String>,
}

impl Drop for ImportManualKeyInput {
    fn drop(&mut self) {
        self.secret_payload.zeroize();
        if let Some(ref mut v2_key) = self.offline_v2_key_hex {
            v2_key.zeroize();
        }
        if let Some(ref mut v2_xor) = self.offline_v2_xor_hex {
            v2_xor.zeroize();
        }
        if let Some(ref mut em_key) = self.offline_emoticon_key_hex {
            em_key.zeroize();
        }
    }
}

impl fmt::Debug for ImportManualKeyInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportManualKeyInput")
            .field("account_id", &self.account_id)
            .field("wxid", &self.wxid)
            .field("db_storage_dir", &self.db_storage_dir)
            .field("source_account_dir", &self.source_account_dir)
            .field("is_offline", &self.is_offline)
            .field("input_mode", &self.input_mode)
            .field("secret_payload", &"[REDACTED]")
            .field("key_mode", &self.key_mode)
            .field(
                "offline_v2_key_hex",
                &self.offline_v2_key_hex.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "offline_v2_xor_hex",
                &self.offline_v2_xor_hex.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "offline_emoticon_key_hex",
                &self.offline_emoticon_key_hex.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// 调用外部 `KeyProvider` CLI 扩展请求参数。
#[derive(Debug, Clone, Deserialize)]
pub struct RunExternalProviderInput {
    pub provider_id: String,
    pub confirmed: bool,
    pub account_id: String,
    pub wxid: String,
    pub db_storage_dir: String,
    pub source_account_dir: Option<String>,
    pub is_offline: bool,
}

/// 已验真保险库脱敏摘要 DTO（绝不返回明文密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VaultSummaryDto {
    pub account_id: String,
    pub source_kind: String,
    pub master_fingerprint: Option<String>,
    pub per_db_key_count: usize,
    pub has_v2_media_key: bool,
    pub v2_media_fingerprint: Option<String>,
    pub has_emoticon_key: bool,
    pub emoticon_key_fingerprint: Option<String>,
    pub verified_dbs: Vec<String>,
    pub anchor_db: Option<String>,
    pub saved_at_unix: u64,
}

/// 首次并行增量解密请求参数。
#[derive(Debug, Clone, Deserialize)]
pub struct RunInitialDecryptInput {
    pub account_id: String,
    pub db_storage_dir: String,
    pub force_full: bool,
}

/// 单个数据库解密执行条目 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecryptEntryDto {
    pub relative_path: String,
    pub skipped: bool,
    pub page_count: u64,
    pub wal_frames_applied: usize,
}

/// 账号首次并行解密汇总 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecryptRunSummaryDto {
    pub account_id: String,
    pub target_db_dir: String,
    pub manifest_path: String,
    pub total_found: usize,
    pub decrypted: usize,
    pub skipped: usize,
    pub wal_dbs_merged: usize,
    pub wal_frames_applied: usize,
    pub entries: Vec<DecryptEntryDto>,
}

/// 规则包加载情况与微信 `4.x+` 运行时脱敏联合诊断 DTO（不含本地绝对路径/PID/密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyRulesDiagnosticsDto {
    pub packs: Vec<LoadedRulePackSummary>,
    pub warnings: Vec<String>,
    pub runtime: WechatRuntimeDiagnostics,
    pub workspace_rules_dir_exists: bool,
}

/// 外部已解密明文 `SQLite` 目录直导请求参数。
#[derive(Debug, Clone, Deserialize)]
pub struct ImportPlaintextDbDirInput {
    pub source_db_dir: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub wxid: Option<String>,
    #[serde(default)]
    pub source_account_dir: Option<String>,
    #[serde(default)]
    pub force_overwrite: bool,
}

/// 外部明文 `SQLite` 目录直导完成汇总 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportPlaintextDbResultDto {
    pub account_id: String,
    pub wxid: String,
    pub target_db_dir: String,
    pub metadata_path: String,
    pub imported_db_count: usize,
    pub imported_files: Vec<String>,
    pub imported_at_unix: u64,
}

#[derive(Debug, Deserialize, Default)]
struct ProviderOptionalMeta {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    supports_per_db_keys: Option<bool>,
    #[serde(default)]
    supports_v2_media_key: Option<bool>,
}

/// 聚合本机探测账号、可选离线目录账号与工作区已有保险库账号。
pub fn discover_setup_accounts(
    offline_dir: Option<&str>,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    discover_setup_accounts_inner(offline_dir, None)
}

/// 在 `ViewerState` 只读守卫保护下聚合探测账号，并为已解密账号回填微信昵称、微信号与头像存在状态。
pub fn discover_setup_accounts_with_viewer(
    offline_dir: Option<&str>,
    viewer: &ViewerState,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    discover_setup_accounts_inner(offline_dir, Some(viewer))
}

fn discover_setup_accounts_inner(
    offline_dir: Option<&str>,
    viewer: Option<&ViewerState>,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    let cfg = config::load_global_config_with_paths(&paths).map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })?;
    let config_path = PathBuf::from(&cfg.workspace_dir).join("config.json");
    discover_setup_accounts_in_workspace_inner(
        Path::new(&cfg.workspace_dir),
        cfg.active_account_id.as_deref(),
        Some(&config_path),
        offline_dir,
        true,
        viewer,
    )
}

/// 在指定工作区内执行账号发现聚合（供生产逻辑与隔离单元测试复用）。
pub fn discover_setup_accounts_in_workspace(
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    config_path: Option<&Path>,
    offline_dir: Option<&str>,
    include_system_probes: bool,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    discover_setup_accounts_in_workspace_inner(
        workspace_dir,
        active_account_id,
        config_path,
        offline_dir,
        include_system_probes,
        None,
    )
}

fn resolve_account_identity_if_ready(
    account_id: &str,
    wxid: &str,
    db_dir: &Path,
    has_decrypted_db: bool,
    viewer: Option<&ViewerState>,
) -> chatfolio_core_db::AccountSelfIdentity {
    if !has_decrypted_db || !db_dir.is_dir() {
        return chatfolio_core_db::AccountSelfIdentity::default();
    }
    let _read_guard = match viewer {
        Some(v) => match v.acquire_read_guard(account_id) {
            Ok(guard) => Some(guard),
            Err(_) => return chatfolio_core_db::AccountSelfIdentity::default(),
        },
        None => None,
    };
    read_account_self_identity(db_dir, wxid).unwrap_or_default()
}

fn build_discovered_setup_item(
    acct: chatfolio_core_db::DiscoveredAccount,
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    viewer: Option<&ViewerState>,
) -> SetupAccountItem {
    let account_ws_dir = workspace_dir.join("accounts").join(&acct.account_id);
    let db_dir = account_ws_dir.join("db");
    let has_vault = account_ws_dir.join("vault.dpapi").is_file();
    let decrypted_db_count = count_sqlite_main_dbs(&db_dir);
    let has_decrypted_db = decrypted_db_count > 0;
    let db_storage_path = acct
        .has_source_db_storage
        .then(|| acct.source_account_dir.join("db_storage"));
    let latest_activity_unix =
        compute_latest_activity_unix(db_storage_path.as_deref(), &account_ws_dir);
    let is_active = active_account_id == Some(acct.account_id.as_str());
    let identity = resolve_account_identity_if_ready(
        &acct.account_id,
        &acct.profile.wxid,
        &db_dir,
        has_decrypted_db,
        viewer,
    );
    let display_name = identity
        .display_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(acct.profile.display_name);

    SetupAccountItem {
        account_id: acct.account_id,
        wxid: acct.profile.wxid,
        display_name,
        nick_name: identity.nick_name,
        alias: identity.alias,
        has_avatar: identity.has_avatar,
        source_kind: db_source_kind_str(acct.source_kind).to_owned(),
        source_account_dir: Some(acct.source_account_dir.to_string_lossy().into_owned()),
        db_storage_dir: db_storage_path.map(|p| p.to_string_lossy().into_owned()),
        has_source_db_storage: acct.has_source_db_storage,
        has_vault,
        has_decrypted_db,
        is_active,
        latest_activity_unix,
        decrypted_db_count,
    }
}

fn build_vault_only_setup_item(
    account_id: String,
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    viewer: Option<&ViewerState>,
) -> SetupAccountItem {
    let account_ws_dir = workspace_dir.join("accounts").join(&account_id);
    let db_dir = account_ws_dir.join("db");
    let decrypted_db_count = count_sqlite_main_dbs(&db_dir);
    let has_decrypted_db = decrypted_db_count > 0;
    let wxid = extract_wxid_from_account_id(&account_id);
    let latest_activity_unix = compute_latest_activity_unix(None, &account_ws_dir);
    let is_active = active_account_id == Some(account_id.as_str());
    let identity =
        resolve_account_identity_if_ready(&account_id, &wxid, &db_dir, has_decrypted_db, viewer);
    let display_name = identity
        .display_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wxid.clone());

    SetupAccountItem {
        account_id,
        wxid,
        display_name,
        nick_name: identity.nick_name,
        alias: identity.alias,
        has_avatar: identity.has_avatar,
        source_kind: "vault_only".to_owned(),
        source_account_dir: None,
        db_storage_dir: None,
        has_source_db_storage: false,
        has_vault: true,
        has_decrypted_db,
        is_active,
        latest_activity_unix,
        decrypted_db_count,
    }
}

fn discover_setup_accounts_in_workspace_inner(
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    config_path: Option<&Path>,
    offline_dir: Option<&str>,
    include_system_probes: bool,
    viewer: Option<&ViewerState>,
) -> Result<Vec<SetupAccountItem>, SetupErrorDto> {
    let workspace_accounts_dir = workspace_dir.join("accounts");
    let mut discover_cfg = DiscoverConfig {
        include_windows_defaults: include_system_probes,
        include_windows_registry: include_system_probes,
        extra_xwechat_roots: Vec::new(),
        config_paths: config_path.map_or_else(Vec::new, |p| vec![p.to_path_buf()]),
        workspace_accounts_dir: Some(workspace_accounts_dir),
    };

    if let Some(raw_offline) = offline_dir {
        let trimmed = raw_offline.trim();
        if !trimmed.is_empty() {
            if trimmed.contains('\0') {
                return Err(SetupErrorDto::new(
                    "INVALID_ARGUMENT",
                    "离线目录路径包含非法空字符。",
                    "请输入合法的本地离线 xwechat_files 目录路径。",
                ));
            }
            let offline_path = PathBuf::from(trimmed);
            if !offline_path.is_dir() {
                return Err(SetupErrorDto::new(
                    "INVALID_ARGUMENT",
                    format!("指定的离线目录不存在或不是有效目录: {trimmed}"),
                    "请选择包含账号子目录或 db_storage 的离线 xwechat_files 目录。",
                ));
            }
            discover_cfg.extra_xwechat_roots.push(offline_path);
        }
    }

    let discovered = discover_accounts(&discover_cfg)?;
    let vault_accounts = list_vault_accounts(workspace_dir)?;

    let mut seen_account_ids = HashSet::new();
    let mut items = Vec::with_capacity(discovered.len() + vault_accounts.len());

    for acct in discovered {
        if seen_account_ids.insert(acct.account_id.clone()) {
            items.push(build_discovered_setup_item(
                acct,
                workspace_dir,
                active_account_id,
                viewer,
            ));
        }
    }

    for account_id in vault_accounts {
        if seen_account_ids.insert(account_id.clone()) {
            items.push(build_vault_only_setup_item(
                account_id,
                workspace_dir,
                active_account_id,
                viewer,
            ));
        }
    }

    collect_plaintext_import_setup_items(
        workspace_dir,
        active_account_id,
        viewer,
        &mut seen_account_ids,
        &mut items,
    );

    items.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.latest_activity_unix.cmp(&a.latest_activity_unix))
            .then_with(|| a.account_id.cmp(&b.account_id))
    });

    Ok(items)
}

fn collect_plaintext_import_setup_items(
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    viewer: Option<&ViewerState>,
    seen_account_ids: &mut HashSet<String>,
    items: &mut Vec<SetupAccountItem>,
) {
    let accounts_root = workspace_dir.join("accounts");
    let Ok(entries) = fs::read_dir(&accounts_root) else {
        return;
    };
    let mut dir_names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    dir_names.sort();

    for account_id in dir_names {
        if seen_account_ids.contains(&account_id) || validate_account_id(&account_id).is_err() {
            continue;
        }
        let Ok(Some(meta)) = read_plaintext_import_metadata(workspace_dir, &account_id) else {
            continue;
        };
        if seen_account_ids.insert(account_id) {
            items.push(build_plaintext_import_setup_item(
                meta,
                workspace_dir,
                active_account_id,
                viewer,
            ));
        }
    }
}

fn build_plaintext_import_setup_item(
    meta: PlaintextImportMetadata,
    workspace_dir: &Path,
    active_account_id: Option<&str>,
    viewer: Option<&ViewerState>,
) -> SetupAccountItem {
    let account_id = meta.account_id;
    let wxid = if meta.wxid.trim().is_empty() {
        extract_wxid_from_account_id(&account_id)
    } else {
        meta.wxid.trim().to_owned()
    };
    let account_ws_dir = workspace_dir.join("accounts").join(&account_id);
    let db_dir = account_ws_dir.join("db");
    let decrypted_db_count = count_sqlite_main_dbs(&db_dir);
    let has_decrypted_db = decrypted_db_count > 0;
    let source_account_dir = meta
        .source_account_dir
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && Path::new(s).is_dir());
    let latest_activity_unix = compute_latest_activity_unix(None, &account_ws_dir);
    let is_active = active_account_id == Some(account_id.as_str());
    let identity =
        resolve_account_identity_if_ready(&account_id, &wxid, &db_dir, has_decrypted_db, viewer);
    let display_name = identity
        .display_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wxid.clone());

    SetupAccountItem {
        account_id,
        wxid,
        display_name,
        nick_name: identity.nick_name,
        alias: identity.alias,
        has_avatar: identity.has_avatar,
        source_kind: "plaintext_import".to_owned(),
        source_account_dir,
        db_storage_dir: None,
        has_source_db_storage: false,
        has_vault: false,
        has_decrypted_db,
        is_active,
        latest_activity_unix,
        decrypted_db_count,
    }
}

/// 当缺失 `vault.dpapi` 时，从 `plaintext_import.json` 回退解析 `wxid` 与关联只读媒体源目录。
pub(crate) fn resolve_fallback_plaintext_identity(
    workspace_dir: &Path,
    account_id: &str,
) -> (Option<String>, Option<PathBuf>, bool) {
    let Ok(Some(meta)) = read_plaintext_import_metadata(workspace_dir, account_id) else {
        return (None, None, false);
    };
    let wxid = Some(meta.wxid.trim().to_owned()).filter(|s| !s.is_empty());
    let src_dir = meta
        .source_account_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    (wxid, src_dir, true)
}

/// 查询当前生效的外置/内置扫 `Key` 规则包清单与脱敏微信 `4.x+` 运行时/`PE` 版本诊断。
pub fn get_key_rules_diagnostics(
    pe_path_override: Option<&str>,
) -> Result<KeyRulesDiagnosticsDto, SetupErrorDto> {
    let cfg = load_active_config()?;
    let install_dir = current_install_dir();
    let pe_override = pe_path_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new);
    get_key_rules_diagnostics_in_workspace(
        Path::new(&cfg.workspace_dir),
        install_dir.as_deref(),
        pe_override,
    )
}

/// 在指定工作区和安装目录执行脱敏扫 `Key` 规则与微信运行时诊断。
pub fn get_key_rules_diagnostics_in_workspace(
    workspace_dir: &Path,
    install_dir: Option<&Path>,
    pe_path_override: Option<&Path>,
) -> Result<KeyRulesDiagnosticsDto, SetupErrorDto> {
    let loaded = load_effective_scan_rules(Some(workspace_dir), install_dir, None)?;
    let runtime = probe_wechat_runtime_diagnostics(&loaded.rules, pe_path_override);
    let workspace_rules_dir_exists = workspace_dir.join(KEY_RULES_DIR_NAME).is_dir();
    Ok(KeyRulesDiagnosticsDto {
        packs: loaded.packs,
        warnings: loaded.warnings,
        runtime,
        workspace_rules_dir_exists,
    })
}

/// 从外部已解密明文 `SQLite` 目录直导至工作区 `accounts/<account_id>/db/` 并落盘 `plaintext_import.json`。
pub fn import_plaintext_db_dir_with_viewer_and_fts(
    input: &ImportPlaintextDbDirInput,
    viewer: &ViewerState,
    fts: &FtsState,
) -> Result<ImportPlaintextDbResultDto, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    import_plaintext_db_dir_with_paths_and_states(&paths, input, viewer, Some(fts))
}

/// 在指定 [`ConfigPaths`]、[`ViewerState`] 与可选 [`FtsState`] 下执行账号排他锁保护的明文库直导。
pub fn import_plaintext_db_dir_with_paths_and_states(
    paths: &ConfigPaths,
    input: &ImportPlaintextDbDirInput,
    viewer: &ViewerState,
    fts: Option<&FtsState>,
) -> Result<ImportPlaintextDbResultDto, SetupErrorDto> {
    let source_raw = input.source_db_dir.trim();
    if source_raw.is_empty() || source_raw.contains('\0') {
        return Err(SetupErrorDto::new(
            "INVALID_ARGUMENT",
            "源明文数据库目录路径为空或包含非法空字符。",
            "请选择包含已解密微信 .db 文件的本地目录。",
        ));
    }

    let account_id = resolve_plaintext_target_account_id(input);
    validate_account_id(&account_id)?;
    let wxid = input
        .wxid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(account_id.as_str())
        .to_owned();

    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确。",
        )
    })?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    let source_account_path = input
        .source_account_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let guards = acquire_account_exclusive_guards(&account_id, viewer, fts)?;
    let report = core_import_plaintext_db_dir(&PlaintextImportOptions {
        workspace_dir: &workspace_dir,
        account_id: &account_id,
        wxid: &wxid,
        source_db_dir: Path::new(source_raw),
        source_account_dir: source_account_path.as_deref(),
        force_overwrite: input.force_overwrite,
    })
    .map_err(map_plaintext_import_error)?;

    config::update_active_account_id_with_paths(paths, Some(account_id.clone())).map_err(
        |msg| {
            SetupErrorDto::new(
                "CONFIG_ERROR",
                msg,
                "明文库已完成导入，但更新 config.json 中的激活账号失败。",
            )
        },
    )?;
    drop(guards);
    viewer.invalidate_all();

    Ok(ImportPlaintextDbResultDto {
        account_id: report.account_id,
        wxid: report.wxid,
        target_db_dir: report.target_db_dir.to_string_lossy().into_owned(),
        metadata_path: report.metadata_path.to_string_lossy().into_owned(),
        imported_db_count: report.imported_db_count,
        imported_files: report.imported_files,
        imported_at_unix: report.imported_at_unix,
    })
}

fn resolve_plaintext_target_account_id(input: &ImportPlaintextDbDirInput) -> String {
    if let Some(explicit) = input
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_owned();
    }
    if let Some(wxid) = input
        .wxid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && validate_account_id(wxid).is_ok()
    {
        return wxid.to_owned();
    }
    "plaintext_import".to_owned()
}

fn map_plaintext_import_error(err: chatfolio_core_db::DbError) -> SetupErrorDto {
    let msg = err.to_string();
    if msg.contains("[WORKSPACE_OVERLAP]") {
        return SetupErrorDto::new(
            "WORKSPACE_OVERLAP",
            msg,
            "源明文库目录必须独立于 ChatFolio 工作目录，绝不可互为父子或相同目录。",
        );
    }
    if msg.contains("[ENCRYPTED_DB_NOT_PLAINTEXT]") {
        return SetupErrorDto::new(
            "ENCRYPTED_DB_NOT_PLAINTEXT",
            msg,
            "检测到目录内含未解密 SQLCipher 4 文件，请先在步骤 2 获取密钥并解密。",
        );
    }
    if msg.contains("[PLAINTEXT_DB_EXISTS]") {
        return SetupErrorDto::new(
            "PLAINTEXT_DB_EXISTS",
            msg,
            "目标账号已存在本地数据库；如需覆盖更新请勾选「覆盖现有数据库」。",
        );
    }
    if msg.contains("[INVALID_PLAINTEXT_DB]") {
        return SetupErrorDto::new(
            "INVALID_PLAINTEXT_DB",
            msg,
            "请确认所选目录内至少包含 contact.db / session.db / message_0.db 之一。",
        );
    }
    AppError::from(err)
}

/// 扫描 `<workspace_dir>/providers/` 与安装目录 `providers/` 下外部扩展清单。
pub fn list_external_providers() -> Result<Vec<ExternalProviderItem>, SetupErrorDto> {
    let cfg = load_active_config()?;
    let install_dir = current_install_dir();
    list_external_providers_in_dirs(Path::new(&cfg.workspace_dir), install_dir.as_deref())
}

/// 在指定工作区和安装目录下扫描外部扩展清单。
pub fn list_external_providers_in_dirs(
    workspace_dir: &Path,
    install_dir: Option<&Path>,
) -> Result<Vec<ExternalProviderItem>, SetupErrorDto> {
    let discovered = discover_providers(Some(workspace_dir), install_dir)?;
    let mut items = Vec::with_capacity(discovered.len());

    for entry in discovered {
        let optional_meta: ProviderOptionalMeta = fs::read_to_string(&entry.manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let version = optional_meta
            .version
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| format!("schema-v{}", entry.manifest.schema_version));
        let description = optional_meta
            .description
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| {
                if entry.manifest.requires_admin {
                    format!(
                        "本地扩展可执行文件：{}（清单声明需要管理员权限）",
                        entry.manifest.executable
                    )
                } else {
                    format!("本地扩展可执行文件：{}", entry.manifest.executable)
                }
            });
        let source = match entry.source {
            chatfolio_core_key::ProviderSource::Workspace => "workspace",
            chatfolio_core_key::ProviderSource::InstallDir => "install_dir",
        };

        items.push(ExternalProviderItem {
            id: entry.manifest.id,
            name: entry.manifest.name,
            version,
            description,
            source: source.to_owned(),
            timeout_secs: entry.manifest.timeout_sec,
            supports_per_db_keys: optional_meta.supports_per_db_keys.unwrap_or(true),
            supports_v2_media_key: optional_meta.supports_v2_media_key.unwrap_or(true),
        });
    }

    Ok(items)
}

/// 执行本机 `0x0410` 只读内存扫 Key，验真通过后保存至 `vault.dpapi`。
pub fn scan_account_key(input: &ScanAccountKeyInput) -> Result<VaultSummaryDto, SetupErrorDto> {
    scan_account_key_with_control(input, &ScanControl::noop())
}

/// 带协作式取消与进度回调执行本机 `0x0410` 只读内存扫 Key 并入库。
pub fn scan_account_key_with_control(
    input: &ScanAccountKeyInput,
    control: &ScanControl<'_>,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let cfg = load_active_config()?;
    scan_account_key_in_workspace_with_control(Path::new(&cfg.workspace_dir), input, control)
}

/// 在指定工作区执行本机 `0x0410` 只读扫 Key 并写入 `vault.dpapi`。
pub fn scan_account_key_in_workspace(
    workspace_dir: &Path,
    input: &ScanAccountKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    scan_account_key_in_workspace_with_control(workspace_dir, input, &ScanControl::noop())
}

/// 在指定工作区带协作式取消与进度回调执行本机 `0x0410` 只读扫 Key 并写入 `vault.dpapi`。
pub fn scan_account_key_in_workspace_with_control(
    workspace_dir: &Path,
    input: &ScanAccountKeyInput,
    control: &ScanControl<'_>,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    validate_account_id(&input.account_id)?;
    let db_storage_path = validate_db_storage_dir(&input.db_storage_dir)?;
    ensure_no_workspace_overlap(workspace_dir, db_storage_path)?;

    let request = build_key_request(
        &input.account_id,
        &input.wxid,
        db_storage_path,
        input.source_account_dir.as_deref(),
    );

    let loaded = load_effective_scan_rules(
        Some(workspace_dir),
        current_install_dir().as_deref(),
        None,
    )?;
    let scanner = ReadOnlyMemoryScanner::with_rules(loaded.rules);
    let key_set = scanner.acquire_verified_keyset_with_control(&request, control)?;
    let source_kind = if input.is_offline {
        AccountSourceKind::OfflineDirectory
    } else {
        AccountSourceKind::LocalProcess
    };

    save_verified_keyset_and_summarize(
        workspace_dir,
        &input.account_id,
        &input.wxid,
        source_kind,
        db_storage_path,
        input.source_account_dir.as_deref(),
        &key_set,
    )
}

/// 手动导入单主密钥或 `KeySet` JSON（及可选离线 V2 图片密钥），验真通过后保存至 `vault.dpapi`。
pub fn import_manual_key(input: &ImportManualKeyInput) -> Result<VaultSummaryDto, SetupErrorDto> {
    let cfg = load_active_config()?;
    import_manual_key_in_workspace(Path::new(&cfg.workspace_dir), input)
}

/// 在指定工作区执行手动导入密钥解析、强制逐库验真与 DPAPI 入库。
pub fn import_manual_key_in_workspace(
    workspace_dir: &Path,
    input: &ImportManualKeyInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    validate_account_id(&input.account_id)?;
    let db_storage_path = validate_db_storage_dir(&input.db_storage_dir)?;
    ensure_no_workspace_overlap(workspace_dir, db_storage_path)?;

    let key_mode = parse_key_mode(&input.key_mode)?;
    let secret_payload = Zeroizing::new(input.secret_payload.clone());
    let trimmed_payload = secret_payload.trim();
    if trimmed_payload.is_empty() {
        return Err(KeyError::MissingKey {
            detail: "手动导入的密钥内容不能为空".to_owned(),
        }
        .into());
    }

    let mut key_set = match input.input_mode.trim() {
        "master_hex" => {
            let master_key = KeyHex::from_hex_with_mode(trimmed_payload, key_mode).map_err(|_| {
                KeyError::InvalidKeyFormat {
                    detail: "master_key 必须为 64 位合法十六进制字符串".to_owned(),
                }
            })?;
            KeySet::with_master_key(master_key)
        }
        "keyset_json" => {
            let mut parsed =
                KeySet::from_json_str(trimmed_payload).map_err(|_| KeyError::InvalidKeyFormat {
                    detail: "手动导入 KeySet JSON 解析失败或包含非法密钥字段".to_owned(),
                })?;
            if parsed.master_key.is_none() && parsed.db_keys.is_empty() {
                return Err(KeyError::MissingKey {
                    detail: "手动导入 KeySet JSON 中不包含可用的 master_key 或 db_keys".to_owned(),
                }
                .into());
            }
            if !key_mode.is_auto() {
                apply_fallback_key_mode(&mut parsed, key_mode);
            }
            parsed
        }
        other => {
            return Err(SetupErrorDto::new(
                "INVALID_ARGUMENT",
                format!("不支持的手动导入模式: {other}"),
                "input_mode 仅支持 `master_hex` 或 `keyset_json`。",
            ));
        }
    };

    if let Some(v2_media_key) = parse_optional_v2_media_key(
        input.offline_v2_key_hex.as_deref(),
        input.offline_v2_xor_hex.as_deref(),
    )? {
        key_set.v2_media_key = Some(v2_media_key);
    }

    if let Some(emoticon_key) =
        parse_optional_emoticon_key(input.offline_emoticon_key_hex.as_deref())?
    {
        key_set.emoticon_key = Some(emoticon_key);
    }

    save_verified_keyset_and_summarize(
        workspace_dir,
        &input.account_id,
        &input.wxid,
        AccountSourceKind::ManualImport,
        db_storage_path,
        input.source_account_dir.as_deref(),
        &key_set,
    )
}

/// 在用户显式确认后拉起外部 `KeyProvider` CLI 扩展获取密钥，验真通过后写入 `vault.dpapi`。
pub fn run_external_key_provider(
    input: &RunExternalProviderInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let cfg = load_active_config()?;
    let install_dir = current_install_dir();
    run_external_key_provider_in_workspace(
        Path::new(&cfg.workspace_dir),
        install_dir.as_deref(),
        input,
    )
}

/// 在指定工作区和安装目录下执行外部 `KeyProvider` 获取并入库。
pub fn run_external_key_provider_in_workspace(
    workspace_dir: &Path,
    install_dir: Option<&Path>,
    input: &RunExternalProviderInput,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let provider_id = input.provider_id.trim();
    if provider_id.is_empty() {
        return Err(SetupErrorDto::new(
            "INVALID_ARGUMENT",
            "provider_id 不能为空。",
            "请先从已发现的外部 KeyProvider 列表中选择一个有效扩展。",
        ));
    }
    if !input.confirmed {
        return Err(KeyError::ConfirmationRequired {
            provider_id: provider_id.to_owned(),
        }
        .into());
    }

    validate_account_id(&input.account_id)?;
    let db_storage_path = validate_db_storage_dir(&input.db_storage_dir)?;
    ensure_no_workspace_overlap(workspace_dir, db_storage_path)?;

    let providers = discover_providers(Some(workspace_dir), install_dir)?;
    let discovered = providers
        .into_iter()
        .find(|p| p.manifest.id == provider_id)
        .ok_or_else(|| KeyError::ProviderNotFound {
            provider_id: provider_id.to_owned(),
        })?;

    let request = build_key_request(
        &input.account_id,
        &input.wxid,
        db_storage_path,
        input.source_account_dir.as_deref(),
    );

    let key_set = ExternalKeyProvider::new(discovered)
        .with_user_confirmation(input.confirmed)
        .acquire_verified_keyset(&request)?;

    save_verified_keyset_and_summarize(
        workspace_dir,
        &input.account_id,
        &input.wxid,
        AccountSourceKind::ExternalProvider,
        db_storage_path,
        input.source_account_dir.as_deref(),
        &key_set,
    )
}

/// 检查指定账号的 `vault.dpapi` 并执行真库首页复验，返回脱敏摘要（不存在返回 `Ok(None)`）。
pub fn inspect_account_vault(
    account_id: &str,
    db_storage_dir: Option<&str>,
) -> Result<Option<VaultSummaryDto>, SetupErrorDto> {
    let cfg = load_active_config()?;
    inspect_account_vault_in_workspace(Path::new(&cfg.workspace_dir), account_id, db_storage_dir)
}

/// 在指定工作区检查并复验 `vault.dpapi`。
pub fn inspect_account_vault_in_workspace(
    workspace_dir: &Path,
    account_id: &str,
    db_storage_dir: Option<&str>,
) -> Result<Option<VaultSummaryDto>, SetupErrorDto> {
    let vault_path = vault_file_path(workspace_dir, account_id)?;
    if !vault_path.is_file() {
        return Ok(None);
    }

    let db_override = db_storage_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new);

    let loaded = load_and_verify_vault(workspace_dir, account_id, db_override, &[])?;
    let summary = build_vault_summary_dto(&loaded.metadata, &loaded.key_set, &loaded.verification);
    Ok(Some(summary))
}

/// 基于 `vault.dpapi` 复验执行首次（或强制全量）并行增量解密，并在成功后原子激活账号。
pub fn run_initial_decrypt(
    input: &RunInitialDecryptInput,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    run_initial_decrypt_with_paths(&paths, input)
}

/// 在持有目标账号排他 `AccountWriteGuard`（排空在途只读请求并释放 `ViewerSession` 句柄）下执行并行增量解密。
pub fn run_initial_decrypt_with_viewer(
    input: &RunInitialDecryptInput,
    viewer: &ViewerState,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    run_initial_decrypt_with_paths_and_viewer(&paths, input, viewer)
}

/// 在持有目标账号 `FtsDecryptGuard` 与 `AccountWriteGuard` 双向协同写守卫下执行并行增量解密。
pub fn run_initial_decrypt_with_viewer_and_fts(
    input: &RunInitialDecryptInput,
    viewer: &ViewerState,
    fts: &FtsState,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    run_initial_decrypt_with_paths_and_viewer_and_fts(&paths, input, viewer, fts)
}

/// 使用指定 [`ConfigPaths`] 与 [`ViewerState`] 执行排他写锁保护下的并行增量解密。
pub fn run_initial_decrypt_with_paths_and_viewer(
    paths: &ConfigPaths,
    input: &RunInitialDecryptInput,
    viewer: &ViewerState,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    run_initial_decrypt_with_paths_and_states(paths, input, viewer, None)
}

/// 使用指定 [`ConfigPaths`]、[`ViewerState`] 与 [`FtsState`] 执行双向排他保护下的并行增量解密。
pub fn run_initial_decrypt_with_paths_and_viewer_and_fts(
    paths: &ConfigPaths,
    input: &RunInitialDecryptInput,
    viewer: &ViewerState,
    fts: &FtsState,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    run_initial_decrypt_with_paths_and_states(paths, input, viewer, Some(fts))
}

/// 固定无环锁序的账号级排他同步/解密守卫：
/// 严格按 `FtsDecryptGuard` → `AccountWriteGuard` 顺序加锁，析构时按逆序自动释放。
pub(crate) struct AccountExclusiveGuards {
    // 字段声明顺序决定析构顺序：先释放 write_guard，再释放 fts_guard。
    _write_guard: AccountWriteGuard,
    _fts_guard: Option<FtsDecryptGuard>,
}

/// 按固定锁序获取目标账号排他守卫（先 `FtsState` 排他写守卫，再 `ViewerState` 写守卫）。
pub(crate) fn acquire_account_exclusive_guards(
    account_id: &str,
    viewer: &ViewerState,
    fts: Option<&FtsState>,
) -> Result<AccountExclusiveGuards, AppError> {
    validate_account_id(account_id)?;
    let fts_guard = fts
        .map(|state| state.acquire_decrypt_guard(account_id))
        .transpose()?;
    let write_guard = viewer.acquire_write_guard(account_id)?;
    Ok(AccountExclusiveGuards {
        _write_guard: write_guard,
        _fts_guard: fts_guard,
    })
}

fn run_initial_decrypt_with_paths_and_states(
    paths: &ConfigPaths,
    input: &RunInitialDecryptInput,
    viewer: &ViewerState,
    fts: Option<&FtsState>,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    let _guards = acquire_account_exclusive_guards(&input.account_id, viewer, fts)?;
    let summary = run_initial_decrypt_with_paths(paths, input)?;
    // 解密成功后 active_account_id 已切至目标账号，确保释放可能残留的其他旧账号浏览会话。
    viewer.invalidate_all();
    Ok(summary)
}

/// 使用指定 [`ConfigPaths`] 执行首次并行增量解密并原子更新 `active_account_id`。
pub fn run_initial_decrypt_with_paths(
    paths: &ConfigPaths,
    input: &RunInitialDecryptInput,
) -> Result<DecryptRunSummaryDto, SetupErrorDto> {
    validate_account_id(&input.account_id)?;
    let db_storage_path = validate_db_storage_dir(&input.db_storage_dir)?;

    let cfg = config::load_global_config_with_paths(paths).map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确。",
        )
    })?;
    let workspace_dir = PathBuf::from(&cfg.workspace_dir);
    ensure_no_workspace_overlap(&workspace_dir, db_storage_path)?;

    let loaded = load_and_verify_vault(
        &workspace_dir,
        &input.account_id,
        Some(db_storage_path),
        &[],
    )?;

    let mut options =
        DecryptAccountOptions::for_workspace(db_storage_path, &workspace_dir, &input.account_id);
    options.force_full = input.force_full;

    let target_db_dir = options.target_db_dir().to_string_lossy().into_owned();
    let manifest_path = options.manifest_path().to_string_lossy().into_owned();

    let summary = decrypt_account(&options, &loaded.key_set)?;
    drop(loaded);

    let updated_cfg = config::update_active_account_id_with_paths(
        paths,
        Some(input.account_id.clone()),
    )
    .map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "解密已完成，但更新 config.json 中的激活账号失败；请检查配置文件写入权限。",
        )
    })?;
    let _ = updated_cfg;

    let (wal_dbs_merged, wal_frames_applied, entries) = summarize_decrypt_entries(summary.entries);

    Ok(DecryptRunSummaryDto {
        account_id: input.account_id.clone(),
        target_db_dir,
        manifest_path,
        total_found: summary.total_found,
        decrypted: summary.decrypted,
        skipped: summary.skipped,
        wal_dbs_merged,
        wal_frames_applied,
        entries,
    })
}

pub(crate) fn summarize_decrypt_entries(
    raw_entries: Vec<DbDecryptOutcome>,
) -> (usize, usize, Vec<DecryptEntryDto>) {
    let mut wal_dbs_merged = 0_usize;
    let mut wal_frames_applied = 0_usize;
    let entries = raw_entries
        .into_iter()
        .map(|entry| {
            if !entry.skipped && entry.wal_frames_applied > 0 {
                wal_dbs_merged += 1;
                wal_frames_applied = wal_frames_applied.saturating_add(entry.wal_frames_applied);
            }
            DecryptEntryDto {
                relative_path: entry.relative_path,
                skipped: entry.skipped,
                page_count: entry.page_count,
                wal_frames_applied: entry.wal_frames_applied,
            }
        })
        .collect();
    (wal_dbs_merged, wal_frames_applied, entries)
}

/// 校验 `account_id` 并原子切换 `GlobalConfig.active_account_id`。
pub fn switch_active_account(account_id: &str) -> Result<GlobalConfig, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    switch_active_account_with_paths(&paths, account_id)
}

/// 切换 `GlobalConfig.active_account_id` 并显式失效旧 `ViewerSession` 只读句柄。
pub fn switch_active_account_with_viewer(
    account_id: &str,
    viewer: &ViewerState,
) -> Result<GlobalConfig, SetupErrorDto> {
    let paths = config::resolve_config_paths().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查 LOCALAPPDATA 或 USERPROFILE 环境变量配置。",
        )
    })?;
    switch_active_account_with_paths_and_viewer(&paths, account_id, viewer)
}

/// 使用指定 [`ConfigPaths`] 切换激活账号并显式失效旧 `ViewerSession`。
pub fn switch_active_account_with_paths_and_viewer(
    paths: &ConfigPaths,
    account_id: &str,
    viewer: &ViewerState,
) -> Result<GlobalConfig, SetupErrorDto> {
    let saved = switch_active_account_with_paths(paths, account_id)?;
    viewer.invalidate_all();
    Ok(saved)
}

/// 使用指定 [`ConfigPaths`] 校验并原子切换 `GlobalConfig.active_account_id`。
pub fn switch_active_account_with_paths(
    paths: &ConfigPaths,
    account_id: &str,
) -> Result<GlobalConfig, SetupErrorDto> {
    validate_account_id(account_id)?;
    config::update_active_account_id_with_paths(paths, Some(account_id.to_owned())).map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "保存激活账号至 config.json 失败，请检查工作区目录权限。",
        )
    })
}

/// 校验工作目录与源 `db_storage` 目录绝不重叠或相互包含。
pub fn ensure_no_workspace_overlap(
    workspace_dir: &Path,
    db_storage_dir: &Path,
) -> Result<(), SetupErrorDto> {
    let ws_raw = workspace_dir.to_string_lossy();
    config::validate_and_normalize_workspace_dir(&ws_raw).map_err(|msg| {
        SetupErrorDto::new(
            "WORKSPACE_OVERLAP",
            msg,
            "工作目录禁止指向或落入微信源数据目录（xwechat_files / db_storage）内，请更换独立目录。",
        )
    })?;

    let ws_norm = normalize_path_for_overlap(workspace_dir);
    let db_norm = normalize_path_for_overlap(db_storage_dir);

    if ws_norm == db_norm || ws_norm.starts_with(&db_norm) || db_norm.starts_with(&ws_norm) {
        return Err(SetupErrorDto::new(
            "WORKSPACE_OVERLAP",
            format!(
                "红线拦截：工作目录 ({}) 不得与微信源 db_storage 目录 ({}) 重叠或相互包含。",
                workspace_dir.display(),
                db_storage_dir.display()
            ),
            "请在“桌面概览”将工作目录调整为与微信数据目录完全独立的路径。",
        ));
    }

    Ok(())
}

fn load_active_config() -> Result<GlobalConfig, SetupErrorDto> {
    config::load_global_config().map_err(|msg| {
        SetupErrorDto::new(
            "CONFIG_ERROR",
            msg,
            "请检查工作区 config.json 与 bootstrap.json 是否格式正确且可读写。",
        )
    })
}

fn current_install_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

pub(crate) fn validate_db_storage_dir(raw: &str) -> Result<&Path, SetupErrorDto> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SetupErrorDto::new(
            "INVALID_ARGUMENT",
            "db_storage_dir 不能为空。",
            "请先选择包含 db_storage 的微信账号目录。",
        ));
    }
    if trimmed.contains('\0') {
        return Err(SetupErrorDto::new(
            "INVALID_ARGUMENT",
            "db_storage_dir 包含非法空字符。",
            "请提供合法的本地目录路径。",
        ));
    }
    let path = Path::new(trimmed);
    if !path.is_dir() {
        return Err(KeyError::NoDatabaseFound {
            db_storage_dir: trimmed.to_owned(),
        }
        .into());
    }
    Ok(path)
}

fn build_key_request(
    account_id: &str,
    wxid: &str,
    db_storage_path: &Path,
    source_account_dir: Option<&str>,
) -> KeyRequest {
    let mut request = KeyRequest::new(
        account_id,
        wxid,
        db_storage_path.to_string_lossy().as_ref(),
    );
    if let Some(src_dir) = source_account_dir.map(str::trim).filter(|s| !s.is_empty()) {
        request = request.with_account_dir(src_dir);
    }
    request
}

fn save_verified_keyset_and_summarize(
    workspace_dir: &Path,
    account_id: &str,
    wxid: &str,
    source_kind: AccountSourceKind,
    db_storage_path: &Path,
    source_account_dir: Option<&str>,
    key_set: &KeySet,
) -> Result<VaultSummaryDto, SetupErrorDto> {
    let report = verify_keyset_against_db_storage(key_set, db_storage_path, None, &[])?;

    let mut metadata = VaultMetadata::new(
        account_id,
        wxid,
        source_kind,
        db_storage_path.to_string_lossy().as_ref(),
    );
    if let Some(src_dir) = source_account_dir.map(str::trim).filter(|s| !s.is_empty()) {
        metadata = metadata.with_xwechat_files_dir(src_dir);
    }

    save_verified_vault(workspace_dir, &metadata, key_set, &[])?;
    Ok(build_vault_summary_dto(&metadata, key_set, &report))
}

fn build_vault_summary_dto(
    metadata: &VaultMetadata,
    key_set: &KeySet,
    report: &VerifiedKeySetReport,
) -> VaultSummaryDto {
    VaultSummaryDto {
        account_id: metadata.account_id.clone(),
        source_kind: account_source_kind_str(metadata.source_kind).to_owned(),
        master_fingerprint: key_set.master_key.as_ref().map(KeyHex::redacted_tag),
        per_db_key_count: key_set.db_keys.len(),
        has_v2_media_key: key_set.v2_media_key.is_some(),
        v2_media_fingerprint: key_set
            .v2_media_key
            .as_ref()
            .map(OfflineV2MediaKey::redacted_tag),
        has_emoticon_key: key_set.emoticon_key.is_some(),
        emoticon_key_fingerprint: key_set
            .emoticon_key
            .as_ref()
            .map(OfflineEmoticonKey::redacted_tag),
        verified_dbs: report.verified_dbs.clone(),
        anchor_db: report.anchor_db_rel_path.clone(),
        saved_at_unix: metadata.saved_at_unix,
    }
}

fn parse_key_mode(raw: &str) -> Result<KeyMode, SetupErrorDto> {
    match raw.trim() {
        "auto" => Ok(KeyMode::Auto),
        "raw_enc_key" => Ok(KeyMode::RawEncKey),
        "passphrase" => Ok(KeyMode::Passphrase),
        other => Err(SetupErrorDto::new(
            "INVALID_ARGUMENT",
            format!("不支持的密钥模式: {other}"),
            "key_mode 仅支持 `auto`、`raw_enc_key` 或 `passphrase`。",
        )),
    }
}

fn apply_fallback_key_mode(key_set: &mut KeySet, fallback_mode: KeyMode) {
    if let Some(master) = key_set.master_key.take() {
        let mode = if master.mode().is_auto() {
            fallback_mode
        } else {
            master.mode()
        };
        key_set.master_key = Some(master.with_mode(mode));
    }

    let existing = std::mem::take(&mut key_set.db_keys);
    for (rel, key) in existing {
        let mode = if key.mode().is_auto() {
            fallback_mode
        } else {
            key.mode()
        };
        key_set.db_keys.insert(rel, key.with_mode(mode));
    }
}

fn parse_optional_v2_media_key(
    key_hex_opt: Option<&str>,
    xor_hex_opt: Option<&str>,
) -> Result<Option<OfflineV2MediaKey>, SetupErrorDto> {
    let key_hex = key_hex_opt
        .map(|s| Zeroizing::new(s.trim().to_owned()))
        .filter(|s| !s.is_empty());
    let xor_hex = xor_hex_opt
        .map(|s| Zeroizing::new(s.trim().to_owned()))
        .filter(|s| !s.is_empty());

    let Some(aes_hex) = key_hex else {
        if xor_hex.is_some() {
            return Err(KeyError::InvalidKeyFormat {
                detail: "填写离线 V2 XOR 字节时必须同时提供 32 位十六进制 AES 密钥".to_owned(),
            }
            .into());
        }
        return Ok(None);
    };

    let xor_byte = match xor_hex {
        Some(raw_xor) => parse_v2_xor_hex(&raw_xor)?,
        None => 0_u8,
    };

    let v2 = OfflineV2MediaKey::from_aes_hex_and_xor(&aes_hex, xor_byte).map_err(|_| {
        KeyError::InvalidKeyFormat {
            detail: "offline_v2_key_hex 必须为 32 位合法十六进制字符串".to_owned(),
        }
    })?;

    Ok(Some(v2))
}

fn parse_optional_emoticon_key(
    key_hex_opt: Option<&str>,
) -> Result<Option<OfflineEmoticonKey>, SetupErrorDto> {
    let Some(aes_hex) = key_hex_opt
        .map(|s| Zeroizing::new(s.trim().to_owned()))
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let emoticon = OfflineEmoticonKey::from_aes_hex(&aes_hex).map_err(|_| {
        KeyError::InvalidKeyFormat {
            detail: "offline_emoticon_key_hex 必须为 32 位合法十六进制字符串".to_owned(),
        }
    })?;

    Ok(Some(emoticon))
}

fn parse_v2_xor_hex(raw: &str) -> Result<u8, SetupErrorDto> {
    let stripped = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    if stripped.is_empty() || stripped.len() > 2 || !stripped.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err(KeyError::InvalidKeyFormat {
            detail: "offline_v2_xor_hex 必须为 1 字节十六进制值（如 5a 或 0x5a）".to_owned(),
        }
        .into());
    }
    u8::from_str_radix(stripped, 16).map_err(|_| {
        KeyError::InvalidKeyFormat {
            detail: "offline_v2_xor_hex 解析失败".to_owned(),
        }
        .into()
    })
}

const fn db_source_kind_str(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::AutoDefault => "auto_default",
        SourceKind::AutoRegistry => "auto_registry",
        SourceKind::AutoConfig => "auto_config",
        SourceKind::ManualOffline => "manual_offline",
    }
}

pub(crate) const fn account_source_kind_str(kind: AccountSourceKind) -> &'static str {
    match kind {
        AccountSourceKind::LocalProcess => "local_process",
        AccountSourceKind::OfflineDirectory => "offline_directory",
        AccountSourceKind::ManualImport => "manual_import",
        AccountSourceKind::ExternalProvider => "external_provider",
    }
}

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

pub(crate) fn count_sqlite_main_dbs(dir: &Path) -> usize {
    if !dir.is_dir() {
        return 0;
    }
    let mut count = 0_usize;
    count_sqlite_main_dbs_recursive(dir, 0, &mut count);
    count
}

fn count_sqlite_main_dbs_recursive(dir: &Path, depth: usize, count: &mut usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count_sqlite_main_dbs_recursive(&path, depth + 1, count);
        } else if path.is_file() && is_sqlite_main_db(&path) {
            *count += 1;
        }
    }
}

fn compute_latest_activity_unix(
    source_db_storage: Option<&Path>,
    account_ws_dir: &Path,
) -> Option<u64> {
    let mut latest: Option<u64> = None;

    if let Some(src_dir) = source_db_storage {
        update_latest_mtime_in_dir(src_dir, 0, &mut latest);
    }
    update_latest_mtime_file(&account_ws_dir.join("vault.dpapi"), &mut latest);
    update_latest_mtime_file(&account_ws_dir.join("manifest.json"), &mut latest);
    update_latest_mtime_in_dir(&account_ws_dir.join("db"), 0, &mut latest);

    latest
}

fn update_latest_mtime_file(path: &Path, latest: &mut Option<u64>) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    let Ok(modified) = meta.modified() else {
        return;
    };
    let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
        return;
    };
    let secs = duration.as_secs();
    *latest = Some(latest.map_or(secs, |prev| prev.max(secs)));
}

fn update_latest_mtime_in_dir(dir: &Path, depth: usize, latest: &mut Option<u64>) {
    if depth > 3 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            update_latest_mtime_in_dir(&path, depth + 1, latest);
        } else if path.is_file() {
            update_latest_mtime_file(&path, latest);
        }
    }
}

fn normalize_path_for_overlap(path: &Path) -> PathBuf {
    let resolved = resolve_with_canonical_ancestor(path);
    let mut out = PathBuf::new();
    for component in resolved.components() {
        match component {
            Component::Prefix(prefix) => {
                let raw = prefix.as_os_str().to_string_lossy();
                let stripped = if let Some(unc_rest) = raw.strip_prefix(r"\\?\UNC\") {
                    format!(r"\\{unc_rest}")
                } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
                    rest.to_owned()
                } else {
                    raw.into_owned()
                };
                if cfg!(windows) {
                    out.push(stripped.to_ascii_lowercase());
                } else {
                    out.push(stripped);
                }
            }
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => {
                if cfg!(windows) {
                    out.push(seg.to_string_lossy().to_ascii_lowercase());
                } else {
                    out.push(seg);
                }
            }
        }
    }
    out
}

fn resolve_with_canonical_ancestor(path: &Path) -> PathBuf {
    let mut suffix_parts = Vec::new();
    let mut current = Some(path);
    while let Some(probe) = current {
        if probe.exists() {
            let base = fs::canonicalize(probe).unwrap_or_else(|_| probe.to_path_buf());
            let mut joined = base;
            for part in suffix_parts.into_iter().rev() {
                joined.push(part);
            }
            return joined;
        }
        if let Some(name) = probe.file_name() {
            suffix_parts.push(name.to_os_string());
        }
        current = probe.parent();
    }
    path.to_path_buf()
}

// 供测试和上层检查保持一致的脱敏摘要映射（保留扩展余地）
#[allow(dead_code)]
fn _assert_dto_types_send_sync()
where
    SetupErrorDto: Send + Sync,
    SetupAccountItem: Send + Sync,
    ExternalProviderItem: Send + Sync,
    VaultSummaryDto: Send + Sync,
    DecryptRunSummaryDto: Send + Sync,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatfolio_core_crypto::test_support::{
        SyntheticWalFrame, build_encrypted_wal, write_synthetic_encrypted_db,
        write_synthetic_raw_key_encrypted_db,
    };
    use chatfolio_core_crypto::{KeyHex, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
    use tempfile::TempDir;

    fn must_ok<T, E: fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(err) => panic!("{ctx}: {err:?}"),
        }
    }

    fn must_err<T: fmt::Debug, E>(res: Result<T, E>, ctx: &str) -> E {
        match res {
            Ok(v) => panic!("{ctx}: expected Err, got Ok({v:?})"),
            Err(err) => err,
        }
    }

    fn test_paths(temp: &TempDir) -> ConfigPaths {
        let app_data_dir = temp.path().join("ChatFolio");
        let default_workspace_dir = app_data_dir.join("workspace");
        ConfigPaths {
            app_data_dir,
            default_workspace_dir,
        }
    }

    const SYNTHETIC_HEX_A: &str =
        "00112233445566778899aabbccddeeff0123456789abcdef0123456789abcdef";
    const SYNTHETIC_HEX_B: &str =
        "ffeeddccbbaa99887766554433221100fedcba9876543210fedcba9876543210";
    const SYNTHETIC_V2_AES_HEX: &str = "0123456789abcdef0123456789abcdef";

    fn setup_encrypted_account(
        root: &Path,
        account_id: &str,
        key_hex: &str,
        raw_enc_mode: bool,
        with_wal: bool,
    ) -> PathBuf {
        let account_dir = root.join(account_id);
        let db_storage = account_dir.join("db_storage");
        let contact_dir = db_storage.join("contact");
        must_ok(fs::create_dir_all(&contact_dir), "create contact dir");

        let scratch = root.join(format!("_scratch_{account_id}"));
        must_ok(fs::create_dir_all(&scratch), "create scratch dir");

        let key = if raw_enc_mode {
            must_ok(KeyHex::from_raw_enc_hex(key_hex), "parse raw enc key")
        } else {
            must_ok(KeyHex::from_passphrase_hex(key_hex), "parse passphrase key")
        };
        let salt = [0x24_u8; SALT_SIZE];
        let dest = contact_dir.join("contact.db");
        let stmts = [
            "CREATE TABLE contact(id INTEGER PRIMARY KEY, username TEXT);
             INSERT INTO contact(username) VALUES ('wxid_synthetic_friend');",
        ];

        let plain = if raw_enc_mode {
            must_ok(
                write_synthetic_raw_key_encrypted_db(&scratch, &dest, &key, salt, &stmts),
                "write synthetic raw enc db",
            )
        } else {
            must_ok(
                write_synthetic_encrypted_db(&scratch, &dest, &key, salt, &stmts),
                "write synthetic passphrase db",
            )
        };

        if with_wal {
            let wal_bytes = must_ok(
                build_encrypted_wal(
                    &key,
                    &salt,
                    (0x1234_5678, 0x9abc_def0),
                    1,
                    false,
                    &[SyntheticWalFrame {
                        pgno: 1,
                        db_size: u32::try_from(plain.len() / SQLCIPHER4_PAGE_SIZE).unwrap_or(1),
                        plain_page: plain[..SQLCIPHER4_PAGE_SIZE].to_vec(),
                    }],
                ),
                "build encrypted wal",
            );
            let mut wal_path = dest.as_os_str().to_os_string();
            wal_path.push("-wal");
            must_ok(fs::write(PathBuf::from(wal_path), wal_bytes), "write wal");
        }

        let _ = fs::remove_dir_all(&scratch);
        db_storage
    }

    #[test]
    fn discover_setup_accounts_aggregates_offline_and_vault_only_and_sorts_active_first() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(
            config::load_global_config_with_paths(&paths),
            "load default config",
        );
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let offline_root = temp.path().join("offline_backup");
        let _db_a = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_alpha_1a2b",
            SYNTHETIC_HEX_A,
            false,
            false,
        );
        let _db_b = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_beta_3c4d",
            SYNTHETIC_HEX_A,
            false,
            false,
        );

        // 构造一个仅存在于 vault 的账号
        let vault_only_src = temp.path().join("detached_src");
        let vault_only_db = setup_encrypted_account(
            &vault_only_src,
            "wxid_synthetic_vaultonly",
            SYNTHETIC_HEX_A,
            false,
            false,
        );
        let meta = VaultMetadata::new(
            "wxid_synthetic_vaultonly",
            "wxid_synthetic_vaultonly",
            AccountSourceKind::OfflineDirectory,
            vault_only_db.to_string_lossy().as_ref(),
        );
        let key_set = KeySet::with_master_key(must_ok(
            KeyHex::from_passphrase_hex(SYNTHETIC_HEX_A),
            "key",
        ));
        must_ok(
            save_verified_vault(&workspace, &meta, &key_set, &[]),
            "save vault only",
        );

        // 将 beta 设为激活账号
        must_ok(
            switch_active_account_with_paths(&paths, "wxid_synthetic_beta_3c4d"),
            "switch active account",
        );

        let items = must_ok(
            discover_setup_accounts_in_workspace(
                &workspace,
                Some("wxid_synthetic_beta_3c4d"),
                Some(&workspace.join("config.json")),
                Some(offline_root.to_string_lossy().as_ref()),
                false,
            ),
            "discover accounts",
        );

        assert_eq!(items.len(), 3);
        assert_eq!(items[0].account_id, "wxid_synthetic_beta_3c4d");
        assert!(items[0].is_active);
        assert_eq!(items[0].source_kind, "manual_offline");
        assert_eq!(items[0].wxid, "wxid_synthetic_beta");

        let vault_only_item = items
            .iter()
            .find(|item| item.account_id == "wxid_synthetic_vaultonly")
            .unwrap_or_else(|| panic!("missing vault_only item"));
        assert_eq!(vault_only_item.source_kind, "vault_only");
        assert!(vault_only_item.has_vault);
        assert!(!vault_only_item.has_source_db_storage);

        // 不存在的离线目录应返回结构化 INVALID_ARGUMENT
        let bad = must_err(
            discover_setup_accounts_in_workspace(
                &workspace,
                None,
                None,
                Some(temp.path().join("missing_offline").to_string_lossy().as_ref()),
                false,
            ),
            "missing offline dir must fail",
        );
        assert_eq!(bad.code, "INVALID_ARGUMENT");
    }

    #[test]
    fn manual_import_rejects_wrong_key_and_malformed_hex_without_plaintext_leak() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "init config");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let offline_root = temp.path().join("offline_src");
        let db_storage_pass = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_manual",
            SYNTHETIC_HEX_A,
            false,
            false,
        );

        let wrong_err = must_err(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: "wxid_synthetic_manual".to_owned(),
                    wxid: "wxid_synthetic_manual".to_owned(),
                    db_storage_dir: db_storage_pass.to_string_lossy().into_owned(),
                    source_account_dir: None,
                    is_offline: true,
                    input_mode: "master_hex".to_owned(),
                    secret_payload: SYNTHETIC_HEX_B.to_owned(),
                    key_mode: "passphrase".to_owned(),
                    offline_v2_key_hex: None,
                    offline_v2_xor_hex: None,
                    offline_emoticon_key_hex: None,
                },
            ),
            "wrong key must be rejected",
        );
        assert_eq!(wrong_err.code, "HMAC_VERIFY_FAILED");
        assert!(!wrong_err.message.contains("ffeeddccbbaa"));
        assert!(!wrong_err.hint.contains("ffeeddccbbaa"));

        let bad_fmt = must_err(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: "wxid_synthetic_manual".to_owned(),
                    wxid: "wxid_synthetic_manual".to_owned(),
                    db_storage_dir: db_storage_pass.to_string_lossy().into_owned(),
                    source_account_dir: None,
                    is_offline: true,
                    input_mode: "master_hex".to_owned(),
                    secret_payload: "not_hex_secret_token_xyz".to_owned(),
                    key_mode: "auto".to_owned(),
                    offline_v2_key_hex: None,
                    offline_v2_xor_hex: None,
                    offline_emoticon_key_hex: None,
                },
            ),
            "malformed hex must fail",
        );
        assert_eq!(bad_fmt.code, "INVALID_KEY_FORMAT");
        assert!(!bad_fmt.message.contains("not_hex_secret_token_xyz"));
    }

    #[test]
    fn manual_import_supports_master_hex_keyset_json_v2_key_and_vault_inspect() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "init config");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let offline_root = temp.path().join("offline_src");
        let db_storage_pass = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_manual",
            SYNTHETIC_HEX_A,
            false,
            false,
        );

        let summary = must_ok(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: "wxid_synthetic_manual".to_owned(),
                    wxid: "wxid_synthetic_manual".to_owned(),
                    db_storage_dir: db_storage_pass.to_string_lossy().into_owned(),
                    source_account_dir: Some(
                        offline_root
                            .join("wxid_synthetic_manual")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    is_offline: true,
                    input_mode: "master_hex".to_owned(),
                    secret_payload: SYNTHETIC_HEX_A.to_owned(),
                    key_mode: "passphrase".to_owned(),
                    offline_v2_key_hex: Some(SYNTHETIC_V2_AES_HEX.to_owned()),
                    offline_v2_xor_hex: Some("0x5a".to_owned()),
                    offline_emoticon_key_hex: Some("11223344556677889900aabbccddeeff".to_owned()),
                },
            ),
            "valid manual import must succeed",
        );
        assert_eq!(summary.account_id, "wxid_synthetic_manual");
        assert_eq!(summary.source_kind, "manual_import");
        assert!(summary.master_fingerprint.as_deref().is_some_and(|f| f.starts_with("fp:")));
        assert!(summary.has_v2_media_key);
        assert!(summary.v2_media_fingerprint.as_deref().is_some_and(|f| f.starts_with("fp:")));
        assert!(summary.has_emoticon_key);
        assert!(
            summary
                .emoticon_key_fingerprint
                .as_deref()
                .is_some_and(|f| f.starts_with("fp:"))
        );
        assert_eq!(summary.verified_dbs, vec!["contact/contact.db".to_owned()]);
        assert_eq!(summary.anchor_db.as_deref(), Some("contact/contact.db"));
        assert!(!format!("{summary:?}").contains("001122334455"));
        assert!(!format!("{summary:?}").contains("aabbccddeeff"));

        let inspected = must_ok(
            inspect_account_vault_in_workspace(&workspace, "wxid_synthetic_manual", None),
            "inspect existing vault",
        );
        assert!(inspected.is_some());
        let none_vault = must_ok(
            inspect_account_vault_in_workspace(&workspace, "wxid_synthetic_missing", None),
            "inspect missing vault",
        );
        assert!(none_vault.is_none());

        let raw_db_storage = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_rawkey",
            SYNTHETIC_HEX_B,
            true,
            false,
        );
        let keyset_json = format!(
            "{{\"db_keys\":{{\"contact/contact.db\":\"{SYNTHETIC_HEX_B}\"}},\"key_mode\":\"raw_enc_key\"}}"
        );
        let json_summary = must_ok(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: "wxid_synthetic_rawkey".to_owned(),
                    wxid: "wxid_synthetic_rawkey".to_owned(),
                    db_storage_dir: raw_db_storage.to_string_lossy().into_owned(),
                    source_account_dir: None,
                    is_offline: true,
                    input_mode: "keyset_json".to_owned(),
                    secret_payload: keyset_json,
                    key_mode: "auto".to_owned(),
                    offline_v2_key_hex: Some(SYNTHETIC_V2_AES_HEX.to_owned()),
                    offline_v2_xor_hex: None,
                    offline_emoticon_key_hex: None,
                },
            ),
            "keyset json import must succeed",
        );
        assert_eq!(json_summary.per_db_key_count, 1);
        assert!(json_summary.master_fingerprint.is_none());
        assert!(json_summary.has_v2_media_key);
    }

    #[test]
    fn external_provider_requires_confirmation_and_lists_discovered_manifests() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "init config");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let provider_dir = workspace.join("providers").join("demo-ext");
        must_ok(fs::create_dir_all(&provider_dir), "mkdir provider dir");
        must_ok(fs::write(provider_dir.join("dummy.exe"), b""), "write dummy exe");
        must_ok(
            fs::write(
                provider_dir.join("provider.json"),
                r#"{
                  "schema_version": 1,
                  "id": "demo-ext",
                  "name": "示例外部扩展",
                  "version": "1.2.0",
                  "description": "仅用于测试清单发现",
                  "executable": "dummy.exe",
                  "timeout_sec": 30,
                  "supports_per_db_keys": true,
                  "supports_v2_media_key": false
                }"#,
            ),
            "write provider.json",
        );

        let listed = must_ok(
            list_external_providers_in_dirs(&workspace, None),
            "list external providers",
        );
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "demo-ext");
        assert_eq!(listed[0].version, "1.2.0");
        assert_eq!(listed[0].source, "workspace");
        assert_eq!(listed[0].timeout_secs, 30);
        assert!(listed[0].supports_per_db_keys);
        assert!(!listed[0].supports_v2_media_key);

        let db_storage = setup_encrypted_account(
            temp.path(),
            "wxid_synthetic_ext",
            SYNTHETIC_HEX_A,
            false,
            false,
        );

        let err = must_err(
            run_external_key_provider_in_workspace(
                &workspace,
                None,
                &RunExternalProviderInput {
                    provider_id: "demo-ext".to_owned(),
                    confirmed: false,
                    account_id: "wxid_synthetic_ext".to_owned(),
                    wxid: "wxid_synthetic_ext".to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    source_account_dir: None,
                    is_offline: false,
                },
            ),
            "unconfirmed external provider must be rejected",
        );
        assert_eq!(err.code, "CONFIRMATION_REQUIRED");
    }

    #[test]
    fn initial_decrypt_and_switch_active_account_roundtrip_and_overlap_guard() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "init config");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let offline_root = temp.path().join("offline_src");
        let db_storage = setup_encrypted_account(
            &offline_root,
            "wxid_synthetic_decrypt",
            SYNTHETIC_HEX_A,
            false,
            true,
        );

        // 先手动导入验真入库
        must_ok(
            import_manual_key_in_workspace(
                &workspace,
                &ImportManualKeyInput {
                    account_id: "wxid_synthetic_decrypt".to_owned(),
                    wxid: "wxid_synthetic_decrypt".to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    source_account_dir: None,
                    is_offline: true,
                    input_mode: "master_hex".to_owned(),
                    secret_payload: SYNTHETIC_HEX_A.to_owned(),
                    key_mode: "passphrase".to_owned(),
                    offline_v2_key_hex: None,
                    offline_v2_xor_hex: None,
                    offline_emoticon_key_hex: None,
                },
            ),
            "import manual key",
        );

        // 首次解密（含 WAL 帧合并）并自动激活账号
        let run_summary = must_ok(
            run_initial_decrypt_with_paths(
                &paths,
                &RunInitialDecryptInput {
                    account_id: "wxid_synthetic_decrypt".to_owned(),
                    db_storage_dir: db_storage.to_string_lossy().into_owned(),
                    force_full: false,
                },
            ),
            "initial decrypt",
        );
        assert_eq!(run_summary.account_id, "wxid_synthetic_decrypt");
        assert_eq!(run_summary.total_found, 1);
        assert_eq!(run_summary.decrypted, 1);
        assert_eq!(run_summary.skipped, 0);
        assert_eq!(run_summary.wal_dbs_merged, 1);
        assert_eq!(run_summary.wal_frames_applied, 1);
        assert!(Path::new(&run_summary.target_db_dir).join("contact/contact.db").is_file());
        assert!(Path::new(&run_summary.manifest_path).is_file());

        let reloaded_cfg = must_ok(
            config::load_global_config_with_paths(&paths),
            "reload config after decrypt",
        );
        assert_eq!(
            reloaded_cfg.active_account_id.as_deref(),
            Some("wxid_synthetic_decrypt")
        );

        // 切换激活账号往返
        let switched = must_ok(
            switch_active_account_with_paths(&paths, "wxid_synthetic_second"),
            "switch active account",
        );
        assert_eq!(
            switched.active_account_id.as_deref(),
            Some("wxid_synthetic_second")
        );

        // 工作目录与源 db_storage 重叠或相互包含拦截
        let overlapping_src = workspace.join("accounts").join("nested_src");
        must_ok(fs::create_dir_all(&overlapping_src), "mkdir overlap dir");
        let overlap_err = must_err(
            ensure_no_workspace_overlap(&workspace, &overlapping_src),
            "overlap must be rejected",
        );
        assert_eq!(overlap_err.code, "WORKSPACE_OVERLAP");

        let parent_overlap_err = must_err(
            ensure_no_workspace_overlap(&workspace, workspace.parent().unwrap_or(&workspace)),
            "parent overlap must be rejected",
        );
        assert_eq!(parent_overlap_err.code, "WORKSPACE_OVERLAP");
    }

    #[test]
    fn discover_setup_accounts_enriches_self_identity_and_avatar_for_decrypted_accounts() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let synth = must_ok(
            chatfolio_core_db::synthetic::generate_synthetic_account(temp.path()),
            "generate synthetic account",
        );

        let cfg = GlobalConfig {
            workspace_dir: temp.path().join("workspace").to_string_lossy().into_owned(),
            active_account_id: Some(synth.account_id.clone()),
            ..GlobalConfig::default()
        };
        must_ok(config::save_global_config_with_paths(&paths, cfg), "save config");

        let viewer = ViewerState::default();
        let items = must_ok(
            discover_setup_accounts_in_workspace_inner(
                Path::new(&temp.path().join("workspace")),
                Some(&synth.account_id),
                None,
                Some(synth.xwechat_root.to_string_lossy().as_ref()),
                false,
                Some(&viewer),
            ),
            "discover accounts",
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].display_name, "我(合成账号)");
        assert_eq!(items[0].nick_name.as_deref(), Some("我(合成账号)"));
        assert_eq!(items[0].alias.as_deref(), Some("me_alias"));
        assert!(items[0].has_avatar);

        let avatar_bytes = must_ok(
            crate::viewer::get_account_self_avatar_bytes_with_paths(
                &paths,
                &viewer,
                &synth.account_id,
            ),
            "read account self avatar",
        );
        assert!(avatar_bytes.starts_with(b"\x89PNG"));
    }

    fn build_synthetic_pe64_with_version(
        rdata_payload: &[u8],
        major: u16,
        minor: u16,
        build: u16,
        rev: u16,
    ) -> Vec<u8> {
        const PE_OFFSET: u32 = 0x80;
        const FILE_HDR_OFFSET: usize = PE_OFFSET as usize + 4;
        const OPT_HDR_OFFSET: usize = FILE_HDR_OFFSET + 20;
        const OPT_HDR_SIZE: u16 = 0xf0;
        const SEC0_OFFSET: usize = OPT_HDR_OFFSET + OPT_HDR_SIZE as usize;
        const SEC1_OFFSET: usize = SEC0_OFFSET + 40;
        const RAW0_OFFSET: u32 = 0x400;

        let mut rsrc_payload = Vec::with_capacity(80);
        rsrc_payload.extend_from_slice(b"\x00\x00VS_VERSION_INFO\x00\x00");
        rsrc_payload.extend_from_slice(&[0xBD, 0x04, 0xEF, 0xFE]);
        rsrc_payload.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
        let ver_high = (u32::from(major) << 16) | u32::from(minor);
        let ver_low = (u32::from(build) << 16) | u32::from(rev);
        rsrc_payload.extend_from_slice(&ver_high.to_le_bytes());
        rsrc_payload.extend_from_slice(&ver_low.to_le_bytes());
        rsrc_payload.extend_from_slice(&ver_high.to_le_bytes());
        rsrc_payload.extend_from_slice(&ver_low.to_le_bytes());
        rsrc_payload.resize(rsrc_payload.len() + 36, 0);

        let rdata_size = rdata_payload.len().max(0x40);
        let raw1_offset_usize = RAW0_OFFSET as usize + ((rdata_size + 0x1ff) & !0x1ff);
        let rsrc_size = rsrc_payload.len().max(0x40);
        let mut img = vec![0_u8; raw1_offset_usize + rsrc_size];

        img[0..2].copy_from_slice(b"MZ");
        img[0x3c..0x40].copy_from_slice(&PE_OFFSET.to_le_bytes());
        img[PE_OFFSET as usize..PE_OFFSET as usize + 4].copy_from_slice(b"PE\0\0");
        img[FILE_HDR_OFFSET..FILE_HDR_OFFSET + 2].copy_from_slice(&0x8664_u16.to_le_bytes());
        img[FILE_HDR_OFFSET + 2..FILE_HDR_OFFSET + 4].copy_from_slice(&2_u16.to_le_bytes());
        img[FILE_HDR_OFFSET + 16..FILE_HDR_OFFSET + 18]
            .copy_from_slice(&OPT_HDR_SIZE.to_le_bytes());
        img[FILE_HDR_OFFSET + 18..FILE_HDR_OFFSET + 20].copy_from_slice(&0x2022_u16.to_le_bytes());
        img[OPT_HDR_OFFSET..OPT_HDR_OFFSET + 2].copy_from_slice(&0x020b_u16.to_le_bytes());
        img[OPT_HDR_OFFSET + 32..OPT_HDR_OFFSET + 36].copy_from_slice(&0x1000_u32.to_le_bytes());
        img[OPT_HDR_OFFSET + 36..OPT_HDR_OFFSET + 40].copy_from_slice(&0x200_u32.to_le_bytes());
        img[OPT_HDR_OFFSET + 56..OPT_HDR_OFFSET + 60].copy_from_slice(&0x4000_u32.to_le_bytes());
        img[OPT_HDR_OFFSET + 60..OPT_HDR_OFFSET + 64]
            .copy_from_slice(&RAW0_OFFSET.to_le_bytes());
        img[OPT_HDR_OFFSET + 92..OPT_HDR_OFFSET + 96].copy_from_slice(&16_u32.to_le_bytes());

        let rdata_len_u32 = u32::try_from(rdata_size).unwrap_or(0x40);
        img[SEC0_OFFSET..SEC0_OFFSET + 6].copy_from_slice(b".rdata");
        img[SEC0_OFFSET + 8..SEC0_OFFSET + 12].copy_from_slice(&rdata_len_u32.to_le_bytes());
        img[SEC0_OFFSET + 12..SEC0_OFFSET + 16].copy_from_slice(&0x1000_u32.to_le_bytes());
        img[SEC0_OFFSET + 16..SEC0_OFFSET + 20].copy_from_slice(&rdata_len_u32.to_le_bytes());
        img[SEC0_OFFSET + 20..SEC0_OFFSET + 24].copy_from_slice(&RAW0_OFFSET.to_le_bytes());
        img[SEC0_OFFSET + 36..SEC0_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

        let raw1_u32 = u32::try_from(raw1_offset_usize).unwrap_or(0x600);
        let rsrc_len_u32 = u32::try_from(rsrc_size).unwrap_or(0x40);
        img[SEC1_OFFSET..SEC1_OFFSET + 5].copy_from_slice(b".rsrc");
        img[SEC1_OFFSET + 8..SEC1_OFFSET + 12].copy_from_slice(&rsrc_len_u32.to_le_bytes());
        img[SEC1_OFFSET + 12..SEC1_OFFSET + 16].copy_from_slice(&0x2000_u32.to_le_bytes());
        img[SEC1_OFFSET + 16..SEC1_OFFSET + 20].copy_from_slice(&rsrc_len_u32.to_le_bytes());
        img[SEC1_OFFSET + 20..SEC1_OFFSET + 24].copy_from_slice(&raw1_u32.to_le_bytes());
        img[SEC1_OFFSET + 36..SEC1_OFFSET + 40].copy_from_slice(&0x4000_0040_u32.to_le_bytes());

        img[RAW0_OFFSET as usize..RAW0_OFFSET as usize + rdata_payload.len()]
            .copy_from_slice(rdata_payload);
        img[raw1_offset_usize..raw1_offset_usize + rsrc_payload.len()]
            .copy_from_slice(&rsrc_payload);
        img
    }

    #[test]
    fn key_rules_diagnostics_reports_workspace_packs_and_redacts_paths() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let workspace = temp.path().join("secret_ws_holder");
        must_ok(fs::create_dir_all(workspace.join("key-rules")), "mkdir key-rules");
        must_ok(
            fs::write(
                workspace.join("key-rules/10-desktop.json"),
                r#"{"schema_version":1,"pack_id":"desktop-custom-pack"}"#,
            ),
            "write valid rule pack",
        );
        must_ok(
            fs::write(workspace.join("key-rules/bad.json"), "{ invalid"),
            "write invalid rule pack",
        );

        let pe_dir = temp.path().join("secret_pe_dir");
        must_ok(fs::create_dir_all(&pe_dir), "mkdir pe_dir");
        let pe_path = pe_dir.join("Weixin.dll");
        let pe_bytes = build_synthetic_pe64_with_version(
            b"com.Tencent.WCDB.Config.Cipher\0PRAGMA cipher_page_size = 4096;\0",
            4,
            2,
            1,
            18,
        );
        must_ok(fs::write(&pe_path, pe_bytes), "write synthetic PE");

        let dto = must_ok(
            get_key_rules_diagnostics_in_workspace(&workspace, None, Some(&pe_path)),
            "get_key_rules_diagnostics_in_workspace",
        );
        assert!(dto.workspace_rules_dir_exists);
        assert_eq!(dto.runtime.detected_version.as_deref(), Some("4.2.1.18"));
        assert!(dto.packs.iter().any(|p| p.pack_id == "desktop-custom-pack"));
        assert_eq!(dto.warnings.len(), 1);
        let json = must_ok(serde_json::to_string(&dto), "serialize diagnostics dto");
        assert!(!json.contains("secret_ws_holder"));
        assert!(!json.contains("secret_pe_dir"));
    }

    #[test]
    fn import_plaintext_db_dir_roundtrips_discover_viewer_sync_and_export_without_vault() {
        let temp = must_ok(TempDir::new(), "tempdir");
        let paths = test_paths(&temp);
        let cfg = must_ok(config::load_global_config_with_paths(&paths), "init config");
        let workspace = PathBuf::from(&cfg.workspace_dir);

        let seed_root = temp.path().join("seed_root");
        let synth = must_ok(
            chatfolio_core_db::synthetic::generate_synthetic_account(&seed_root),
            "generate synthetic account",
        );

        let viewer = ViewerState::default();
        let fts = FtsState::default();
        let import_res = must_ok(
            import_plaintext_db_dir_with_paths_and_states(
                &paths,
                &ImportPlaintextDbDirInput {
                    source_db_dir: synth.decrypted_db_dir.to_string_lossy().into_owned(),
                    account_id: Some("plain_gui_01".to_owned()),
                    wxid: Some("wxid_synthetic_self".to_owned()),
                    source_account_dir: None,
                    force_overwrite: false,
                },
                &viewer,
                Some(&fts),
            ),
            "import plaintext db dir",
        );
        assert_eq!(import_res.account_id, "plain_gui_01");
        assert!(!workspace.join("accounts/plain_gui_01/vault.dpapi").exists());

        let discovered = must_ok(
            discover_setup_accounts_in_workspace_inner(
                &workspace,
                Some("plain_gui_01"),
                None,
                None,
                false,
                Some(&viewer),
            ),
            "discover plaintext account",
        );
        let item = discovered
            .iter()
            .find(|a| a.account_id == "plain_gui_01")
            .unwrap_or_else(|| panic!("missing plaintext_import account"));
        assert_eq!(item.source_kind, "plaintext_import");
        assert!(!item.has_vault);
        assert!(item.has_decrypted_db);

        let ctx = must_ok(
            crate::viewer::get_viewer_account_context_with_paths(&paths, &viewer),
            "viewer context without vault",
        );
        assert_eq!(ctx.account_id, "plain_gui_01");
        assert_eq!(ctx.wxid, "wxid_synthetic_self");

        let sync_ov = must_ok(
            crate::sync::get_sync_overview_with_paths(&paths, &viewer, &fts, Some("plain_gui_01")),
            "sync overview without vault",
        );
        assert_eq!(sync_ov.source_kind, "plaintext_import");

        let exportable = must_ok(
            crate::export::list_exportable_accounts_with_paths(&paths, &viewer),
            "list exportable accounts",
        );
        assert!(exportable.iter().any(|a| a.account_id == "plain_gui_01"));

        let export_out = temp.path().join("plain_json_export");
        let export_state = crate::export::ExportState::default();
        let json_report = must_ok(
            crate::export::run_json_export_with_paths(
                &paths,
                &export_state,
                &viewer,
                &crate::export::RunJsonExportInput {
                    account_ids: vec!["plain_gui_01".to_owned()],
                    session_ids: None,
                    output_dir: export_out.to_string_lossy().into_owned(),
                    start_timestamp: None,
                    end_timestamp: None,
                    media: chatfolio_core_export::MediaExportOptions::none(),
                    cursor_path: None,
                    cursor_out_path: None,
                    since_timestamp: None,
                },
                None,
            ),
            "json export without vault",
        );
        assert!(PathBuf::from(&json_report.manifest_path).is_file());
        assert_plaintext_import_rejects_bad_sources(&paths, &workspace, &viewer, &fts, temp.path());
    }

    fn assert_plaintext_import_rejects_bad_sources(
        paths: &ConfigPaths,
        workspace: &Path,
        viewer: &ViewerState,
        fts: &FtsState,
        scratch_root: &Path,
    ) {
        let enc_db_dir = setup_encrypted_account(
            &scratch_root.join("enc_holder"),
            "enc_01",
            SYNTHETIC_HEX_A,
            false,
            false,
        );
        let enc_err = must_err(
            import_plaintext_db_dir_with_paths_and_states(
                paths,
                &ImportPlaintextDbDirInput {
                    source_db_dir: enc_db_dir.to_string_lossy().into_owned(),
                    account_id: Some("plain_enc_reject".to_owned()),
                    wxid: None,
                    source_account_dir: None,
                    force_overwrite: false,
                },
                viewer,
                Some(fts),
            ),
            "encrypted db dir must fail",
        );
        assert_eq!(enc_err.code, "ENCRYPTED_DB_NOT_PLAINTEXT");

        let overlap_err = must_err(
            import_plaintext_db_dir_with_paths_and_states(
                paths,
                &ImportPlaintextDbDirInput {
                    source_db_dir: workspace
                        .join("accounts/plain_gui_01/db")
                        .to_string_lossy()
                        .into_owned(),
                    account_id: Some("plain_overlap_reject".to_owned()),
                    wxid: None,
                    source_account_dir: None,
                    force_overwrite: false,
                },
                viewer,
                Some(fts),
            ),
            "workspace overlap must fail",
        );
        assert_eq!(overlap_err.code, "WORKSPACE_OVERLAP");
    }
}
