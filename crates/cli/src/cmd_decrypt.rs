//! `decrypt` 子命令：调用 `core-crypto` 并行增量解密并打印脱敏摘要。

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use memotrace_core_crypto::{
    DecryptAccountOptions, KeyHex, KeySet, OfflineV2MediaKey, decrypt_account,
};
use memotrace_core_key::{load_and_verify_vault, validate_account_id};
use zeroize::Zeroizing;

use crate::parse_flag_value;

#[derive(Default)]
struct DecryptArgs {
    source: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
    key_hex: Option<Zeroizing<String>>,
    keyset_path: Option<PathBuf>,
    use_vault: bool,
    force: bool,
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
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<DecryptArgs, String> {
    let mut out = DecryptArgs::default();
    let mut idx = 0_usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "--source" => {
                let val = parse_flag_value(args, &mut idx, "--source")?;
                out.source = Some(PathBuf::from(val));
            }
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                out.workspace = Some(PathBuf::from(val));
            }
            "--account" => {
                let val = parse_flag_value(args, &mut idx, "--account")?;
                out.account = Some(val);
            }
            "--key-hex" => {
                let val = parse_flag_value(args, &mut idx, "--key-hex")?;
                out.key_hex = Some(Zeroizing::new(val));
            }
            "--keyset" => {
                let val = parse_flag_value(args, &mut idx, "--keyset")?;
                out.keyset_path = Some(PathBuf::from(val));
            }
            "--use-vault" => {
                out.use_vault = true;
            }
            "--force" => {
                out.force = true;
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    if out.source.is_none() {
        return Err("必须指定 --source <db_storage_dir>".to_owned());
    }
    if out.workspace.is_none() {
        return Err("必须指定 --workspace <dir>".to_owned());
    }
    if out.account.is_none() {
        return Err("必须指定 --account <account_id>".to_owned());
    }
    let key_sources = usize::from(out.key_hex.is_some())
        + usize::from(out.keyset_path.is_some())
        + usize::from(out.use_vault);
    if key_sources > 1 {
        return Err("--key-hex / --keyset / --use-vault 仅可三选一".to_owned());
    }
    if key_sources == 0 {
        return Err(
            "必须提供 --key-hex <64hex>、--keyset <keyset_json_path> 或 --use-vault".to_owned(),
        );
    }

    Ok(out)
}

fn execute(args: &DecryptArgs) -> Result<(), String> {
    let Some(source) = args.source.as_ref() else {
        return Err("缺少 --source 参数".to_owned());
    };
    let Some(workspace) = args.workspace.as_ref() else {
        return Err("缺少 --workspace 参数".to_owned());
    };
    let Some(account) = args.account.as_deref() else {
        return Err("缺少 --account 参数".to_owned());
    };

    validate_account_id(account).map_err(|err| format!("账号标识校验失败: {err}"))?;
    let key_set = load_key_set(args, source, workspace, account)?;

    let mut options = DecryptAccountOptions::for_workspace(source, workspace, account);
    options.force_full = args.force;

    let master_fp = key_set
        .master_key
        .as_ref()
        .map_or_else(|| "none".to_owned(), KeyHex::redacted_tag);
    let per_db_count = key_set.db_keys.len();
    let v2_fp = key_set
        .v2_media_key
        .as_ref()
        .map_or_else(|| "none".to_owned(), OfflineV2MediaKey::redacted_tag);

    println!("[decrypt] 账号: {account}");
    println!("[decrypt] 只读源目录: {}", source.display());
    println!("[decrypt] 目标明文库: {}", options.target_db_dir().display());
    println!(
        "[decrypt] 密钥指纹: master={master_fp}, per_db_keys={per_db_count}, v2_media={v2_fp}"
    );
    for (rel, key) in &key_set.db_keys {
        println!("[decrypt]   per-db {rel} -> {}", key.redacted_tag());
    }

    let summary = decrypt_account(&options, &key_set)
        .map_err(|err| format!("[decrypt] 解密失败 (failed>=1): {err}"))?;

    let wal_frames_total: usize = summary.entries.iter().map(|e| e.wal_frames_applied).sum();
    let wal_dbs_merged = summary
        .entries
        .iter()
        .filter(|e| e.wal_frames_applied > 0)
        .count();

    println!(
        "[decrypt] 汇总: total={}, decrypted={}, skipped={}, failed=0, wal_dbs_merged={wal_dbs_merged}, wal_frames_applied={wal_frames_total}",
        summary.total_found, summary.decrypted, summary.skipped
    );

    for entry in &summary.entries {
        let mode = if entry.skipped { "SKIP" } else { "OK" };
        println!(
            "  [{mode}] {} -> pages={}, wal_frames={}, target={}",
            entry.relative_path,
            entry.page_count,
            entry.wal_frames_applied,
            entry.target_path.display()
        );
    }

    println!("[decrypt] 增量清单: {}", options.manifest_path().display());
    Ok(())
}

fn load_key_set(
    args: &DecryptArgs,
    source: &std::path::Path,
    workspace: &std::path::Path,
    account: &str,
) -> Result<KeySet, String> {
    if args.use_vault {
        let loaded = load_and_verify_vault(workspace, account, Some(source), &[])
            .map_err(|err| format!("从 DPAPI 保险库加载并验真失败 [{}]: {err}", err.code()))?;
        println!(
            "[decrypt] 保险库密钥已复验 (vault={}, verified_dbs={})",
            loaded.metadata.account_id,
            loaded.verification.verified_dbs.len()
        );
        return Ok(loaded.key_set);
    }

    if let Some(hex) = args.key_hex.as_ref() {
        let key = KeyHex::from_hex(hex)
            .map_err(|_| "提供的 --key-hex 格式非法（必须为 64 位十六进制字符串）".to_owned())?;
        return Ok(KeySet::with_master_key(key));
    }

    if let Some(path) = args.keyset_path.as_ref() {
        let raw = Zeroizing::new(
            fs::read_to_string(path)
                .map_err(|err| format!("读取 KeySet 文件 {} 失败: {err}", path.display()))?,
        );
        return KeySet::from_json_str(&raw)
            .map_err(|err| format!("解析 KeySet JSON {} 失败: {err}", path.display()));
    }

    Err("未指定密钥来源".to_owned())
}

pub fn print_help() {
    println!("用法: memotrace-cli decrypt [选项]");
    println!("  --source <db_storage_dir>    源微信 db_storage 目录（严格只读）");
    println!("  --workspace <dir>            工作目录根路径");
    println!("  --account <account_id>       账号隔离标识");
    println!("  --key-hex <64hex>            64 位十六进制单主密钥（与 --keyset / --use-vault 三选一）");
    println!("  --keyset <keyset_json_path>  KeySet JSON 配置文件路径（与 --key-hex / --use-vault 三选一）");
    println!("  --use-vault                  从 accounts/<account_id>/vault.dpapi 加载并复验后解密");
    println!("  --force                      忽略增量清单，全量重新解密");
}
