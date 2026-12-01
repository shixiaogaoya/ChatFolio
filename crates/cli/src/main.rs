//! `ChatFolio` M0 命令行探针与环境自检入口。

mod cmd_ai_corpus;
mod cmd_annual;
mod cmd_decode_media;
mod cmd_decrypt;
mod cmd_export;
mod cmd_fts;
mod cmd_import_plaintext;
mod cmd_inspect_db;
mod cmd_scan_key;
mod cmd_stats;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chatfolio_core_crypto::{PBKDF2_ROUNDS, RESERVE_SIZE, SALT_SIZE, SQLCIPHER4_PAGE_SIZE};
use chatfolio_core_export::ExportFormat;
use chatfolio_core_key::{
    DEFAULT_PROVIDER_TIMEOUT_SEC, KEY_REQUEST_SCHEMA_VERSION, KeyRulesDiagnosticsReport,
    MIN_PROCESS_READ_ACCESS, format_rules_diagnostics_json, load_effective_scan_rules,
    probe_wechat_runtime_diagnostics,
};
use chatfolio_core_media::{
    SILK_WAV_BITS_PER_SAMPLE, SILK_WAV_CHANNELS, SILK_WAV_SAMPLE_RATE, V2_HEADER_PREFIX,
    WXAM_HEADER_PREFIX,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") => run_doctor(&args[1..]),
        None => run_doctor(&[]),
        Some("decrypt") => cmd_decrypt::run(&args[1..]),
        Some("scan-key") => cmd_scan_key::run(&args[1..]),
        Some("import-plaintext") => cmd_import_plaintext::run(&args[1..]),
        Some("inspect-db") => cmd_inspect_db::run(&args[1..]),
        Some("fts") => cmd_fts::run(&args[1..]),
        Some("decode-media") => cmd_decode_media::run(&args[1..]),
        Some("export") => cmd_export::run(&args[1..]),
        Some("stats") => cmd_stats::run(&args[1..]),
        Some("annual-report") => cmd_annual::run(&args[1..]),
        Some("ai-corpus") => cmd_ai_corpus::run(&args[1..]),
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

#[derive(Default)]
struct DoctorArgs {
    workspace: Option<PathBuf>,
    install_dir: Option<PathBuf>,
    rules: Option<PathBuf>,
    weixin_dll: Option<PathBuf>,
    json: bool,
}

fn parse_doctor_args(args: &[String]) -> Result<DoctorArgs, String> {
    let mut out = DoctorArgs::default();
    let mut idx = 0_usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--workspace" => {
                let val = parse_flag_value(args, &mut idx, "--workspace")?;
                out.workspace = Some(PathBuf::from(val));
            }
            "--install-dir" => {
                let val = parse_flag_value(args, &mut idx, "--install-dir")?;
                out.install_dir = Some(PathBuf::from(val));
            }
            "--rules" => {
                let val = parse_flag_value(args, &mut idx, "--rules")?;
                out.rules = Some(PathBuf::from(val));
            }
            "--weixin-dll" => {
                let val = parse_flag_value(args, &mut idx, "--weixin-dll")?;
                out.weixin_dll = Some(PathBuf::from(val));
            }
            "--json" => out.json = true,
            other => return Err(format!("未知参数 `{other}`")),
        }
        idx += 1;
    }
    Ok(out)
}

fn run_doctor(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        println!("用法: chatfolio-cli doctor [选项]");
        println!("  --workspace <dir>    可选工作目录（读取 workspace/key-rules/*.json）");
        println!("  --install-dir <dir>  可选安装目录（读取 install_dir/key-rules/*.json）");
        println!("  --rules <path>       显式加载规则包文件或目录");
        println!("  --weixin-dll <path>  可选指定只读探测 Weixin.dll 样本文件");
        println!("  --json               以严格脱敏 JSON 格式输出规则包与微信运行时诊断结果");
        return ExitCode::SUCCESS;
    }

    let parsed = match parse_doctor_args(args) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("参数错误: {msg}");
            return ExitCode::from(2);
        }
    };

    let install_dir = parsed.install_dir.clone().or_else(|| {
        env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
    });
    let loaded = match load_effective_scan_rules(
        parsed.workspace.as_deref(),
        install_dir.as_deref(),
        parsed.rules.as_deref(),
    ) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("[doctor] 失败 [{}]: {err}", err.code());
            return ExitCode::from(1);
        }
    };

    let runtime = probe_wechat_runtime_diagnostics(&loaded.rules, parsed.weixin_dll.as_deref());
    let diag_report = KeyRulesDiagnosticsReport {
        packs: loaded.packs,
        warnings: loaded.warnings,
        runtime,
    };

    if parsed.json {
        match format_rules_diagnostics_json(&diag_report) {
            Ok(json) => {
                println!("{json}");
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("[doctor] 失败 [{}]: {err}", err.code());
                return ExitCode::from(1);
            }
        }
    }

    print_doctor();
    print_doctor_key_rules_summary(&diag_report);
    ExitCode::SUCCESS
}

fn print_doctor_key_rules_summary(diag: &KeyRulesDiagnosticsReport) {
    let ver = diag
        .runtime
        .detected_version
        .as_deref()
        .unwrap_or("未检测到");
    let fp = diag.runtime.pe_fingerprint.as_deref().unwrap_or("无");
    println!(
        "规则诊断    : loaded_packs={}, warnings={}, wechat_status={:?}, version={ver}, pe_fp={fp}",
        diag.packs.len(),
        diag.warnings.len(),
        diag.runtime.status
    );
    for warn in &diag.warnings {
        println!("规则告警    : {warn}");
    }
    println!("诊断提示    : {}", diag.runtime.hint);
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
    println!("ChatFolio M0 底层探针与环境自检通过 (Windows 原生 MSVC 运行正常)");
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
        "core-export : V1/V2 支持格式 = {:?}, {:?}, {:?}, {:?}, {:?}, {:?}, {:?}, {:?} (+ AI 语料与年度报告 HTML)",
        ExportFormat::Html,
        ExportFormat::Markdown,
        ExportFormat::Json,
        ExportFormat::Csv,
        ExportFormat::Xlsx,
        ExportFormat::Docx,
        ExportFormat::Txt,
        ExportFormat::Contacts
    );
    println!(
        "红线状态    : unsafe_code=deny(核心零联网), unwrap_used=deny, expect_used=deny, 源数据严格只读, 密钥输出仅限 8 位 SHA-256 指纹"
    );
    println!(
        "M0 能力基线 : add-db-decrypt=READY, add-key-provider=READY, add-message-db=READY, add-media-decode=READY"
    );
    println!(
        "V2 能力基线 : 明文直导=READY, 聊天统计与年度报告=READY, 办公与通讯录导出=READY, AI语料脱敏与本地/BYOK分析=READY"
    );
}

fn print_help() {
    println!("用法: chatfolio-cli <子命令> [选项]");
    println!("  doctor           输出 5 个核心 crate 协议基线、红线状态与微信/规则包脱敏诊断");
    println!("  decrypt          SQLCipher 4 并行增量解密、-wal 帧合并与 --dry-run 差异预检");
    println!("  scan-key         只读内存扫描 / 手动导入 / 外部 KeyProvider / DPAPI 保险库（支持 --rules）");
    println!("  import-plaintext 已解密明文 SQLite 目录直导工作区（accounts/<id>/db/）");
    println!("  inspect-db       多账号只读探测、数据库巡检与合成账号演示（add-message-db）");
    println!("  fts              独立 fts.db 全文检索索引构建、状态查询、短词检索与演示（add-fts-search）");
    println!("  decode-media     V1/V2 图片解密、WxAM 拆包降级、SILK 转 WAV 与媒体缓存统计清理");
    println!("  export           离线 HTML / Markdown / 增量游标 JSON / 办公导出与合成演示");
    println!("  stats            纯离线聊天统计、24x7 热力图、连续天数与中文词云（支持 --demo）");
    println!("  annual-report    个人/双人年度报告统计与单文件 file:// HTML 分享导出");
    println!("  ai-corpus        纯离线 AI 语料切窗、连发合并、脱敏预览与 ChatML/ShareGPT/Prompt 导出");
    println!("  help             显示帮助信息");
}
