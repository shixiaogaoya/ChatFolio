//! `MemoTrace` M0 命令行探针与骨架自检入口。

use std::env;
use std::process::ExitCode;

use memotrace_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use memotrace_core_export::ExportFormat;
use memotrace_core_key::MIN_PROCESS_READ_ACCESS;
use memotrace_core_media::{V2_HEADER_PREFIX, WXAM_HEADER_PREFIX};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("doctor") | None => {
            print_doctor();
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("未知子命令: {other}");
            print_help();
            ExitCode::from(2)
        }
    }
}

fn print_doctor() {
    println!("MemoTrace M0 骨架自检通过 (Windows 原生 MSVC 编译运行正常)");
    println!(
        "core-crypto : page={SQLCIPHER4_PAGE_SIZE}B, salt={SALT_SIZE}B, pbkdf2={PBKDF2_ROUNDS}, reserve={RESERVE_SIZE}B"
    );
    println!("core-key    : min_process_access=0x{MIN_PROCESS_READ_ACCESS:04x} (仅只读查询)");
    println!(
        "core-media  : v2_prefix={V2_HEADER_PREFIX:02x?}, wxam_prefix={WXAM_HEADER_PREFIX:02x?}",
    );
    println!(
        "core-export : V1 支持格式 = {:?}, {:?}, {:?}",
        ExportFormat::Html,
        ExportFormat::Markdown,
        ExportFormat::Json
    );
    println!("core-db     : 已就绪（M0 阶段待接入 wx 4.x 分片读取与 Zstd 解压）");
}

fn print_help() {
    println!("用法: memotrace-cli <子命令>");
    println!("  doctor    输出各核心 crate 协议基线与红线参数自检");
    println!("  help      显示帮助信息");
}
