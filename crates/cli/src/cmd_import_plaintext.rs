//! `import-plaintext` 子命令：将外部已解密微信 `SQLite` 目录以只读校验后流式导入工作区。

use std::path::PathBuf;
use std::process::ExitCode;

use chatfolio_core_db::{PlaintextImportOptions, import_plaintext_db_dir};

use crate::parse_flag_value;

#[derive(Default)]
struct ImportPlaintextArgs {
    source: Option<PathBuf>,
    workspace: Option<PathBuf>,
    account: Option<String>,
    wxid: Option<String>,
    source_account_dir: Option<PathBuf>,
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

    let Some(source_db_dir) = parsed.source.as_deref() else {
        eprintln!("参数错误: 缺少 --source <dir>");
        print_help();
        return ExitCode::from(2);
    };
    let Some(workspace_dir) = parsed.workspace.as_deref() else {
        eprintln!("参数错误: 缺少 --workspace <dir>");
        print_help();
        return ExitCode::from(2);
    };
    let Some(account_id) = parsed.account.as_deref() else {
        eprintln!("参数错误: 缺少 --account <account_id>");
        print_help();
        return ExitCode::from(2);
    };
    let wxid = parsed.wxid.as_deref().unwrap_or(account_id);

    let opts = PlaintextImportOptions {
        workspace_dir,
        account_id,
        wxid,
        source_db_dir,
        source_account_dir: parsed.source_account_dir.as_deref(),
        force_overwrite: parsed.force,
    };

    match import_plaintext_db_dir(&opts) {
        Ok(report) => {
            println!(
                "[import-plaintext] 成功导入账号 {}（wxid={}），共 {} 个明文库：{}",
                report.account_id,
                report.wxid,
                report.imported_db_count,
                report.imported_files.join(", ")
            );
            println!(
                "[import-plaintext] 目标目录: {}",
                report.target_db_dir.display()
            );
            println!(
                "[import-plaintext] 元数据: {}",
                report.metadata_path.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("[import-plaintext] 失败: {err}");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<ImportPlaintextArgs, String> {
    let mut out = ImportPlaintextArgs::default();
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
            "--wxid" => {
                let val = parse_flag_value(args, &mut idx, "--wxid")?;
                out.wxid = Some(val);
            }
            "--source-account-dir" => {
                let val = parse_flag_value(args, &mut idx, "--source-account-dir")?;
                out.source_account_dir = Some(PathBuf::from(val));
            }
            "--force" => out.force = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }

    Ok(out)
}

pub fn print_help() {
    println!("用法: chatfolio-cli import-plaintext [选项]");
    println!("  --source <dir>               已解密明文 SQLite 数据库目录（只读校验，绝不修改源目录）");
    println!("  --workspace <dir>            工作目录根路径");
    println!("  --account <account_id>       目标账号隔离标识");
    println!("  --wxid <wxid>                可选指定真实 wxid（默认同 --account）");
    println!("  --source-account-dir <dir>   可选关联原始微信账号目录（仅用于媒体只读回源）");
    println!("  --force                      允许覆盖目标 accounts/<account_id>/db/ 已有数据库");
}
