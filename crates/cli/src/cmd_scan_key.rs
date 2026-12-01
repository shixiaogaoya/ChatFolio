//! `scan-key` 子命令：本机只读内存扫描、手动导入、外部 `KeyProvider` 与 `DPAPI` 保险库。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chatfolio_core_crypto::{KeyHex, KeySet, OfflineV2MediaKey};
use chatfolio_core_db::{DiscoverConfig, discover_accounts};
use chatfolio_core_key::{
    AccountSourceKind, ExternalKeyProvider, KeyError, KeyProvider, KeyRequest, ManualKeyProvider,
    ReadOnlyMemoryScanner, VaultMetadata, VerifiedKeySetReport, discover_providers,
    load_and_verify_vault, load_effective_scan_rules, read_secret_all_from_stdin,
    read_secret_line_from_stdin, save_verified_vault, validate_account_id,
    verify_keyset_against_db_storage,
};

use crate::parse_flag_value;

#[derive(Clone, PartialEq, Eq)]
enum ScanChannel {
    ManualKeyStdin,
    KeysetStdin,
    ExternalProvider(String),
    LoadVault,
}

#[derive(Default)]
struct ScanKeyArgs {
    db_storage: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
    wxid: Option<String>,
    xwechat_dir: Option<PathBuf>,
    sample_db: Option<String>,
    channel: Option<ScanChannel>,
    install_dir: Option<PathBuf>,
    rules_path: Option<PathBuf>,
    confirm_provider: bool,
    save_vault: bool,
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let parsed = match parse_args(args) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("参数错误: {msg}");
            print_help();
            return ExitCode::from(2);
        }
    };

    match execute(&parsed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[scan-key] 失败 [{}]: {}", err.code(), err);
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<ScanKeyArgs, String> {
    let mut out = ScanKeyArgs::default();
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--db-storage" => {
                let val = parse_flag_value(args, &mut idx, "--db-storage")?;
                out.db_storage = Some(PathBuf::from(val));
            }
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                out.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                out.account = Some(val);
            }
            "--wxid" => {
                let val = parse_flag_value(args, &mut idx, "--wxid")?;
                out.wxid = Some(val);
            }
            "--xwechat-dir" => {
                let val = parse_flag_value(args, &mut idx, "--xwechat-dir")?;
                out.xwechat_dir = Some(PathBuf::from(val));
            }
            "--sample-db" => {
                let val = parse_flag_value(args, &mut idx, "--sample-db")?;
                out.sample_db = Some(val);
            }
            "--manual-key-hex" => {
                return Err(
                    "出于安全考虑已禁用 --manual-key-hex（明文参数会暴露在进程列表与命令历史中），请改用 --manual-key-stdin（无回显交互或标准输入）"
                        .to_owned(),
                );
            }
            "--keyset" => {
                return Err(
                    "出于安全考虑已禁用磁盘明文 --keyset，请改用 --keyset-stdin 或 --save-vault / --load-vault"
                        .to_owned(),
                );
            }
            "--manual-key-stdin" => set_scan_channel(&mut out.channel, ScanChannel::ManualKeyStdin)?,
            "--keyset-stdin" => set_scan_channel(&mut out.channel, ScanChannel::KeysetStdin)?,
            "--provider" => {
                let val = parse_flag_value(args, &mut idx, "--provider")?;
                set_scan_channel(&mut out.channel, ScanChannel::ExternalProvider(val))?;
            }
            "--install-dir" => {
                let val = parse_flag_value(args, &mut idx, "--install-dir")?;
                out.install_dir = Some(PathBuf::from(val));
            }
            "--rules" => {
                let val = parse_flag_value(args, &mut idx, "--rules")?;
                out.rules_path = Some(PathBuf::from(val));
            }
            "--confirm-provider" => out.confirm_provider = true,
            "--save-vault" => out.save_vault = true,
            "--load-vault" => set_scan_channel(&mut out.channel, ScanChannel::LoadVault)?,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    if (out.save_vault || out.channel == Some(ScanChannel::LoadVault))
        && (out.workspace.is_none() || out.account.is_none())
    {
        return Err("--save-vault 与 --load-vault 必须同时指定 --workspace 与 --account".to_owned());
    }

    Ok(out)
}

fn set_scan_channel(slot: &mut Option<ScanChannel>, ch: ScanChannel) -> Result<(), String> {
    if slot.is_some() {
        return Err(
            "--manual-key-stdin / --keyset-stdin / --provider / --load-vault 仅可任选其一"
                .to_owned(),
        );
    }
    *slot = Some(ch);
    Ok(())
}

fn execute(args: &ScanKeyArgs) -> Result<(), KeyError> {
    if let Some(account) = args.account.as_deref() {
        validate_account_id(account)?;
    }

    if args.channel == Some(ScanChannel::LoadVault) {
        return execute_load_vault(args);
    }

    let (db_storage_dir, auto_account_id, auto_wxid) = resolve_target_db_storage(args)?;
    let account_id = args
        .account
        .clone()
        .or(auto_account_id)
        .unwrap_or_else(|| "default".to_owned());
    let wxid = args
        .wxid
        .clone()
        .or(auto_wxid)
        .unwrap_or_else(|| account_id.clone());

    let mut request = KeyRequest::new(&account_id, &wxid, db_storage_dir.to_string_lossy().as_ref());
    if let Some(sample) = args.sample_db.as_deref() {
        request = request.with_sample_db(sample);
    }
    if let Some(xw) = args.xwechat_dir.as_ref() {
        request = request.with_account_dir(xw.to_string_lossy().as_ref());
    }

    let (provider_label, source_kind, key_set) = acquire_key_set(args, &request)?;
    let report = verify_keyset_against_db_storage(
        &key_set,
        &db_storage_dir,
        request.preferred_sample_db(),
        &request.target_dbs,
    )?;

    println!("[scan-key] 通道: {provider_label}");
    println!("[scan-key] db_storage: {}", db_storage_dir.display());
    print_keyset_summary(&key_set, &report);

    if args.save_vault {
        let Some(workspace) = args.workspace.as_deref() else {
            return Err(KeyError::MissingKey {
                detail: "保存保险库缺少 --workspace".to_owned(),
            });
        };
        let Some(acct) = args.account.as_deref() else {
            return Err(KeyError::MissingKey {
                detail: "保存保险库缺少 --account".to_owned(),
            });
        };
        let effective_kind = if args.xwechat_dir.is_some() {
            AccountSourceKind::OfflineDirectory
        } else {
            source_kind
        };
        let mut meta = VaultMetadata::new(
            acct,
            &wxid,
            effective_kind,
            db_storage_dir.to_string_lossy().as_ref(),
        );
        if let Some(xw) = args.xwechat_dir.as_ref() {
            meta = meta.with_xwechat_files_dir(xw.to_string_lossy().as_ref());
        }
        let vault_path = save_verified_vault(workspace, &meta, &key_set, &request.target_dbs)?;
        println!("[scan-key] 已加密写入 DPAPI 保险库: {}", vault_path.display());
    }

    Ok(())
}

fn execute_load_vault(args: &ScanKeyArgs) -> Result<(), KeyError> {
    let workspace = args.workspace.as_deref().ok_or_else(|| KeyError::MissingKey {
        detail: "缺少 --workspace".to_owned(),
    })?;
    let account = args.account.as_deref().ok_or_else(|| KeyError::MissingKey {
        detail: "缺少 --account".to_owned(),
    })?;

    let loaded = load_and_verify_vault(workspace, account, args.db_storage.as_deref(), &[])?;
    println!("[scan-key] 通道: dpapi-vault");
    println!(
        "[scan-key] 账号: {} (wxid={}, source_kind={:?})",
        loaded.metadata.account_id, loaded.metadata.wxid, loaded.metadata.source_kind
    );
    println!("[scan-key] db_storage: {}", loaded.metadata.db_storage_dir);
    print_keyset_summary(&loaded.key_set, &loaded.verification);
    Ok(())
}

fn acquire_key_set(
    args: &ScanKeyArgs,
    request: &KeyRequest,
) -> Result<(String, AccountSourceKind, KeySet), KeyError> {
    match args.channel.as_ref() {
        Some(ScanChannel::ManualKeyStdin) => {
            let hex = read_secret_line_from_stdin("请输入 64 位十六进制主密钥（输入无回显）: ")?;
            let provider = ManualKeyProvider::from_master_hex(&hex)?;
            let key_set = provider.acquire_verified_keyset(request)?;
            Ok((
                provider.provider_id().to_owned(),
                AccountSourceKind::ManualImport,
                key_set,
            ))
        }
        Some(ScanChannel::KeysetStdin) => {
            let raw =
                read_secret_all_from_stdin("请粘贴 KeySet JSON 并以 EOF 结束（输入无回显）: ")?;
            let provider = ManualKeyProvider::from_json_str(&raw)?;
            let key_set = provider.acquire_verified_keyset(request)?;
            Ok((
                "manual-keyset-stdin".to_owned(),
                AccountSourceKind::ManualImport,
                key_set,
            ))
        }
        Some(ScanChannel::ExternalProvider(provider_id)) => {
            let install_dir = args.install_dir.clone().or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
            });
            let providers = discover_providers(args.workspace.as_deref(), install_dir.as_deref())?;
            let discovered = providers
                .into_iter()
                .find(|p| p.manifest.id == *provider_id)
                .ok_or_else(|| KeyError::ProviderNotFound {
                    provider_id: provider_id.clone(),
                })?;
            let ext =
                ExternalKeyProvider::new(discovered).with_user_confirmation(args.confirm_provider);
            let key_set = ext.acquire_verified_keyset(request)?;
            Ok((
                format!("external:{}", ext.provider_id()),
                AccountSourceKind::ExternalProvider,
                key_set,
            ))
        }
        Some(ScanChannel::LoadVault) | None => {
            let install_dir = args.install_dir.clone().or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
            });
            let loaded = load_effective_scan_rules(
                args.workspace.as_deref(),
                install_dir.as_deref(),
                args.rules_path.as_deref(),
            )?;
            for warning in &loaded.warnings {
                println!("[scan-key] 规则包告警: {warning}");
            }
            println!(
                "[scan-key] 已加载扫 Key 规则包: {} 个（config_cipher={}, pe={}, markers={}）",
                loaded.packs.len(),
                loaded.rules.config_cipher_rules.len(),
                loaded.rules.pe_rules.len(),
                loaded.rules.memory_markers.len()
            );
            let scanner = ReadOnlyMemoryScanner::with_rules(loaded.rules);
            let key_set = scanner.acquire_verified_keyset(request)?;
            Ok((
                scanner.provider_id().to_owned(),
                AccountSourceKind::LocalProcess,
                key_set,
            ))
        }
    }
}

fn resolve_target_db_storage(
    args: &ScanKeyArgs,
) -> Result<(PathBuf, Option<String>, Option<String>), KeyError> {
    if let Some(explicit) = args.db_storage.as_ref() {
        return Ok((explicit.clone(), None, None));
    }

    let mut cfg = DiscoverConfig::standard(args.workspace.as_ref().map(|w| w.join("accounts")));
    if let Some(xw) = args.xwechat_dir.as_ref() {
        cfg.extra_xwechat_roots.push(xw.clone());
    }
    let accounts = discover_accounts(&cfg).map_err(|err| KeyError::NoDatabaseFound {
        db_storage_dir: format!("自动探测微信账号目录失败: {err}"),
    })?;

    let mut candidates: Vec<_> = accounts
        .into_iter()
        .filter(|a| a.has_source_db_storage)
        .collect();

    if let Some(target_account) = args.account.as_deref() {
        candidates.retain(|a| a.account_id == target_account || a.profile.wxid == target_account);
    }

    if candidates.len() == 1 {
        let Some(chosen) = candidates.into_iter().next() else {
            return Err(KeyError::NoDatabaseFound {
                db_storage_dir: "<empty>".to_owned(),
            });
        };
        let db_storage = chosen.source_account_dir.join("db_storage");
        return Ok((db_storage, Some(chosen.account_id), Some(chosen.profile.wxid)));
    }

    if candidates.is_empty() {
        return Err(KeyError::NoDatabaseFound {
            db_storage_dir: "未自动探测到含 db_storage 的微信账号，请显式传入 --db-storage <dir>"
                .to_owned(),
        });
    }

    let ids: Vec<String> = candidates.into_iter().map(|c| c.account_id).collect();
    Err(KeyError::MissingKey {
        detail: format!(
            "探测到多个候选账号，请通过 --account 或 --db-storage 指定目标: {}",
            ids.join(", ")
        ),
    })
}

fn print_keyset_summary(key_set: &KeySet, report: &VerifiedKeySetReport) {
    let master_fp = key_set
        .master_key
        .as_ref()
        .map_or_else(|| "none".to_owned(), KeyHex::redacted_tag);
    let v2_fp = key_set
        .v2_media_key
        .as_ref()
        .map_or_else(|| "none".to_owned(), OfflineV2MediaKey::redacted_tag);

    println!(
        "[scan-key] 脱敏指纹: master={master_fp}, per_db_keys={}, v2_media={v2_fp}",
        key_set.db_keys.len()
    );
    for (rel, key) in &key_set.db_keys {
        println!("[scan-key]   per-db {rel} -> {}", key.redacted_tag());
    }
    if let Some(anchor) = report.anchor_db_rel_path.as_deref() {
        println!("[scan-key] 锚点验真库: {anchor}");
    }
    println!(
        "[scan-key] 逐库 HMAC-SHA512 验真通过 ({} 个): {}",
        report.verified_dbs.len(),
        report.verified_dbs.join(", ")
    );
}

pub fn print_help() {
    println!("用法: chatfolio-cli scan-key [选项]");
    println!("  --db-storage <dir>       目标账号 db_storage 目录（省略时尝试只读自动探测）");
    println!("  --manual-key-stdin       通过无回显终端/标准输入导入 64 位十六进制主密钥并强制逐库验真");
    println!("  --keyset-stdin           通过无回显终端/标准输入导入 KeySet JSON 并强制逐库验真");
    println!("  --provider <id>          使用工作区/安装目录 providers/<id>/provider.json 扩展");
    println!("  --confirm-provider       用户显式确认拉起外部 KeyProvider 子进程");
    println!("  --workspace <dir>        工作目录根路径（用于保存/加载 vault.dpapi 或发现 providers）");
    println!("  --account <account_id>   账号隔离标识");
    println!("  --save-vault             验真后加密保存至 accounts/<account_id>/vault.dpapi");
    println!("  --load-vault             从 accounts/<account_id>/vault.dpapi 加载并复验");
    println!("  --xwechat-dir <dir>      可选关联离线 xwechat_files 根目录");
    println!("  --wxid <wxid>            可选显式指定目标账号 wxid");
    println!("  --install-dir <dir>      可选安装目录（用于发现安装目录内置 providers/ 与 key-rules/）");
    println!("  --rules <file-or-dir>    可选外置扫 Key JSON 规则包文件或目录（最高优先级）");
    println!("  --sample-db <rel_path>   可选优先验真锚点数据库相对路径");
}
