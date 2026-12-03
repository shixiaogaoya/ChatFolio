//! `decrypt` 子命令：调用 `core-crypto` 并行增量解密并打印脱敏摘要。

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use chatfolio_core_crypto::{
    DecryptAccountOptions, DecryptSummary, KeyHex, KeySet, OfflineV2MediaKey, SyncDbChangeReason,
    decrypt_account, inspect_account_sync_diff,
};
use chatfolio_core_key::{
    load_and_verify_vault, read_secret_all_from_stdin, read_secret_line_from_stdin,
    validate_account_id,
};

use crate::parse_flag_value;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DecryptKeySource {
    KeyStdin,
    KeysetStdin,
    UseVault,
}

#[derive(Default)]
struct DecryptArgs {
    source: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
    key_source: Option<DecryptKeySource>,
    force: bool,
    dry_run: bool,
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
                return Err(
                    "出于安全考虑已禁用 --key-hex（明文参数会暴露在进程列表与命令历史中），请改用 --key-stdin 或 --use-vault"
                        .to_owned(),
                );
            }
            "--keyset" => {
                return Err(
                    "出于安全考虑已禁用磁盘明文 --keyset，请改用 --keyset-stdin 或 --use-vault"
                        .to_owned(),
                );
            }
            "--key-stdin" => {
                set_decrypt_key_source(&mut out.key_source, DecryptKeySource::KeyStdin)?;
            }
            "--keyset-stdin" => {
                set_decrypt_key_source(&mut out.key_source, DecryptKeySource::KeysetStdin)?;
            }
            "--use-vault" => {
                set_decrypt_key_source(&mut out.key_source, DecryptKeySource::UseVault)?;
            }
            "--force" => {
                out.force = true;
            }
            "--dry-run" => {
                out.dry_run = true;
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
    if !out.dry_run && out.key_source.is_none() {
        return Err(
            "必须提供 --key-stdin、--keyset-stdin 或 --use-vault（或使用 --dry-run 执行无密钥预检）"
                .to_owned(),
        );
    }

    Ok(out)
}

fn set_decrypt_key_source(
    slot: &mut Option<DecryptKeySource>,
    new_source: DecryptKeySource,
) -> Result<(), String> {
    if slot.is_some() {
        return Err("--key-stdin / --keyset-stdin / --use-vault 仅可三选一".to_owned());
    }
    *slot = Some(new_source);
    Ok(())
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
    validate_workspace_differs_from_source(source, workspace)?;

    let mut options = DecryptAccountOptions::for_workspace(source, workspace, account);
    options.force_full = args.force;

    if args.dry_run {
        return execute_dry_run(&options, account, source);
    }

    let key_set = load_key_set(args, source, workspace, account)?;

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
        "{}",
        format_decrypt_summary_line(&summary, wal_dbs_merged, wal_frames_total)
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

fn execute_dry_run(
    options: &DecryptAccountOptions,
    account: &str,
    source: &Path,
) -> Result<(), String> {
    let preview = inspect_account_sync_diff(options)
        .map_err(|err| format!("[decrypt:dry-run] 只读增量预检失败: {err}"))?;
    let last_synced = preview
        .last_synced_unix
        .map_or_else(|| "none".to_owned(), |ts| ts.to_string());

    println!("[decrypt:dry-run] 账号: {account}");
    println!("[decrypt:dry-run] 只读源目录: {}", source.display());
    println!(
        "[decrypt:dry-run] 目标明文库: {}",
        options.target_db_dir().display()
    );
    println!(
        "[decrypt:dry-run] 清单状态: manifest_exists={}, last_synced_unix={last_synced}",
        preview.manifest_exists
    );
    println!(
        "[decrypt:dry-run] 预检汇总: total_source_dbs={}, unchanged_dbs={}, changed_dbs={}, pending_wal_dbs={}",
        preview.total_source_dbs,
        preview.unchanged_dbs,
        preview.changed_dbs.len(),
        preview.pending_wal_dbs
    );
    for item in &preview.changed_dbs {
        let reason_label = match item.reason {
            SyncDbChangeReason::NewDb => "new_db",
            SyncDbChangeReason::TargetMissing => "target_missing",
            SyncDbChangeReason::DbModified => "db_modified",
            SyncDbChangeReason::WalModified => "wal_modified",
            SyncDbChangeReason::DbAndWalModified => "db_and_wal_modified",
        };
        println!(
            "  [DIFF] {} -> reason={reason_label}, source_db_bytes={}, source_wal_bytes={}",
            item.relative_path, item.source_db_bytes, item.source_wal_bytes
        );
    }
    Ok(())
}

fn validate_workspace_differs_from_source(source: &Path, workspace: &Path) -> Result<(), String> {
    let ws_has_wechat_seg = workspace.components().any(|c| {
        matches!(c, Component::Normal(s) if s.to_string_lossy().eq_ignore_ascii_case("xwechat_files")
            || s.to_string_lossy().eq_ignore_ascii_case("db_storage"))
    });
    if ws_has_wechat_seg {
        return Err("拒绝将工作目录置于微信源数据目录（xwechat_files/db_storage）内".to_owned());
    }
    let src_norm = normalize_path_for_compare(source);
    let ws_norm = normalize_path_for_compare(workspace);
    if paths_overlap(&src_norm, &ws_norm) {
        return Err("--workspace 不得与微信源目录 --source 重叠或相互包含".to_owned());
    }
    Ok(())
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = std::fs::canonicalize(&abs) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            let mut out = strip_win_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return lexical_clean_path(&out);
        }
        cur = parent;
    }

    lexical_clean_path(&abs)
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn lexical_clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a_low = PathBuf::from(a.to_string_lossy().to_ascii_lowercase());
        let b_low = PathBuf::from(b.to_string_lossy().to_ascii_lowercase());
        a_low == b_low || a_low.starts_with(&b_low) || b_low.starts_with(&a_low)
    }
    #[cfg(not(windows))]
    {
        a == b || a.starts_with(b) || b.starts_with(a)
    }
}

fn load_key_set(
    args: &DecryptArgs,
    source: &std::path::Path,
    workspace: &std::path::Path,
    account: &str,
) -> Result<KeySet, String> {
    match args.key_source {
        Some(DecryptKeySource::UseVault) => {
            let loaded = load_and_verify_vault(workspace, account, Some(source), &[])
                .map_err(|err| format!("从 DPAPI 保险库加载并验真失败 [{}]: {err}", err.code()))?;
            println!(
                "[decrypt] 保险库密钥已复验 (vault={}, verified_dbs={})",
                loaded.metadata.account_id,
                loaded.verification.verified_dbs.len()
            );
            Ok(loaded.key_set)
        }
        Some(DecryptKeySource::KeyStdin) => {
            let hex = read_secret_line_from_stdin("请输入 64 位十六进制主密钥（输入无回显）: ")
                .map_err(|err| format!("读取主密钥失败 [{}]: {err}", err.code()))?;
            let key = KeyHex::from_hex(&hex)
                .map_err(|_| "提供的 64 位十六进制主密钥格式非法".to_owned())?;
            Ok(KeySet::with_master_key(key))
        }
        Some(DecryptKeySource::KeysetStdin) => {
            let raw = read_secret_all_from_stdin("请粘贴 KeySet JSON 并以 EOF 结束（输入无回显）: ")
                .map_err(|err| format!("读取 KeySet JSON 失败 [{}]: {err}", err.code()))?;
            KeySet::from_json_str(&raw)
                .map_err(|err| format!("解析标准输入 KeySet JSON 失败: {err}"))
        }
        None => Err("未指定密钥来源".to_owned()),
    }
}

pub fn print_help() {
    println!("用法: chatfolio-cli decrypt [选项]");
    println!("  --source <db_storage_dir>    源微信 db_storage 目录（严格只读）");
    println!("  --workspace <dir>            工作目录根路径");
    println!("  --account <account_id>       账号隔离标识");
    println!("  --key-stdin                  通过无回显终端/标准输入提供 64 位十六进制单主密钥");
    println!("  --keyset-stdin               通过无回显终端/标准输入提供 KeySet JSON");
    println!("  --use-vault                  从 accounts/<account_id>/vault.dpapi 加载并复验后解密");
    println!("  --force                      忽略增量清单，全量重新解密");
    println!("  --dry-run                    纯只读扫描源库与 manifest.json 输出增量差异摘要（无需密钥）");
}

fn format_decrypt_summary_line(
    summary: &DecryptSummary,
    wal_dbs_merged: usize,
    wal_frames_total: usize,
) -> String {
    format!(
        "[decrypt] 汇总: total={}, decrypted={}, skipped={}, failed=0, wal_fast_patched={}, wal_dbs_merged={wal_dbs_merged}, wal_frames_applied={wal_frames_total}",
        summary.total_found, summary.decrypted, summary.skipped, summary.wal_fast_patched
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypt_summary_line_includes_wal_fast_patched_and_preserves_prefix() {
        let summary = DecryptSummary {
            total_found: 5,
            decrypted: 2,
            skipped: 3,
            wal_fast_patched: 1,
            entries: Vec::new(),
        };
        let line = format_decrypt_summary_line(&summary, 1, 4);
        assert!(line.contains("total=5, decrypted=2, skipped=3, failed=0"));
        assert!(line.contains("wal_fast_patched=1"));
        assert!(line.contains("wal_dbs_merged=1, wal_frames_applied=4"));
    }
}
