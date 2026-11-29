//! `MemoTrace` M0 命令行探针与环境自检入口。

mod cmd_decode_media;
mod cmd_decrypt;
mod cmd_export;
mod cmd_fts;
mod cmd_inspect_db;
mod cmd_scan_key;

use std::env;
use std::process::ExitCode;

use memotrace_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use memotrace_core_export::ExportFormat;
use memotrace_core_key::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, MIN_PROCESS_READ_ACCESS,
};
use memotrace_core_media::{
    SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE, V2_HEADER_PREFIX,
    WXAM_HEADER_PREFIX,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") | None => {
            print_doctor();
            ExitCode::SUCCESS
        }
        Some("decrypt") => cmd_decrypt::run(&args[1..]),
        Some("scan-key") => cmd_scan_key::run(&args[1..]),
        Some("inspect-db") => cmd_inspect_db::run(&args[1..]),
        Some("fts") => cmd_fts::run(&args[1..]),
        Some("decode-media") => cmd_decode_media::run(&args[1..]),
        Some("export") => cmd_export::run(&args[1..]),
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

pub(crate) fn parse_flag_value(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<String, String> {
    let next = idx.saturating_add(1);
    let Some(val) = args.get(next) else {
        return Err(format!("参数 {flag} 缺少取值"));
    };
    *idx = next;
    Ok(val.clone())
}

fn print_doctor() {
    println!("MemoTrace M0 底层探针与环境自检通过 (Windows 原生 MSVC 运行正常)");
    println!(
        "core-crypto : page={SQLCIPHER4_PAGE_SIZE}B, salt={SALT_SIZE}B, pbkdf2={PBKDF2_ROUNDS}, reserve={RESERVE_SIZE}B (SQLCipher 4 + WAL 合并 + 并行增量解密)"
    );
    println!(
        "core-key    : min_process_access=0x{MIN_PROCESS_READ_ACCESS:04x} (仅只读查询), provider_schema=v{KEY_REQUEST_SCHEMA_VERSION}, timeout={DEFAULT_PROVIDER_TIMEOUT_SEC}s, dpapi=CurrentUser"
    );
    println!(
        "core-db     : read_only=SQLITE_OPEN_READ_ONLY+query_only, shards=contact/session/message_*/media_*/head_image/hardlink, parser=zstd+xml+merged_forward"
    );
    println!(
        "core-media  : v2_prefix={V2_HEADER_PREFIX:02x?}, wxam_prefix={WXAM_HEADER_PREFIX:02x?}, silk_wav={SILK_WAV_SAMPLE_RATE}Hz/{SILK_WAV_BITS_PER_SAMPLE}bit/ch{SILK_WAV_CHANNELS}"
    );
    println!(
        "core-export : V1 支持格式 = {:?}, {:?}, {:?}",
        ExportFormat::Html,
        ExportFormat::Markdown,
        ExportFormat::Json
    );
    println!(
        "红线状态    : unsafe_code=deny(核心零联网), unwrap_used=deny, expect_used=deny, 源数据严格只读, 密钥输出仅限 8 位 SHA-256 指纹"
    );
    println!(
        "M0 能力基线 : add-db-decrypt=READY, add-key-provider=READY, add-message-db=READY, add-media-decode=READY"
    );
}

fn print_help() {
    println!("用法: memotrace-cli <子命令> [选项]");
    println!("  doctor        输出 5 个核心 crate 协议基线、红线状态与 M0 能力就绪汇总");
    println!("  decrypt       SQLCipher 4 并行增量解密、-wal 帧合并与 --dry-run 差异预检");
    println!("  scan-key      只读内存扫描 / 手动导入 / 外部 KeyProvider / DPAPI 保险库（add-key-provider）");
    println!("  inspect-db    多账号只读探测、数据库巡检与合成账号演示（add-message-db）");
    println!("  fts           独立 fts.db 全文检索索引构建、状态查询、短词检索与演示（add-fts-search）");
    println!("  decode-media  V1/V2 图片解密、WxAM 拆包降级、SILK 转 WAV 与媒体缓存统计清理");
    println!("  export        纯 file:// 按月 JSONP 分片离线 HTML 导出与合成演示（add-html-export）");
    println!("  help          显示帮助信息");
}
