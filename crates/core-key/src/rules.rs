//! 外置 JSON 扫 `Key` 规则包解析、优先级合并与只读脱敏微信 `4.x+` 版本/`PE` 特征诊断。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use goblin::pe::PE;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::KeyError;
use crate::scanner::{
    CandidateKeyEncoding, ConfigCipherRule, MemoryMarkerRule, PeFeatureRule, ScanRuleSet,
    inspect_pe_bytes,
};
use crate::win32_ffi::{
    ProcessMemoryReader, enumerate_processes_by_name, find_module_in_process,
};

/// 外置规则包 JSON 格式版本号。
pub const KEY_RULES_SCHEMA_VERSION: u32 = 1;

/// 工作区/安装目录下外置规则包目录名。
pub const KEY_RULES_DIR_NAME: &str = "key-rules";

/// 单个外置规则 JSON 文件最大允许体积（`256 KiB`）。
pub const MAX_RULE_FILE_BYTES: u64 = 256 * 1024;

const MAX_RULE_OFFSET_BYTES: usize = 0x1_0000;
const MAX_BLOB_LEN_LIMIT: usize = 65_536;
const MAX_XOR_MASK_BYTES: usize = 1024;
const MAX_PE_PROBE_BYTES: u64 = 128 * 1024 * 1024;
const VS_FIXEDFILEINFO_SIGNATURE: [u8; 4] = [0xBD, 0x04, 0xEF, 0xFE];

/// 规则包来源层级（优先级从低到高：`BuiltIn < InstallDir < Workspace < Explicit`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RulePackSource {
    BuiltIn,
    InstallDir,
    Workspace,
    Explicit,
}

/// 外置 JSON 规则包顶层结构（`schema_version = 1`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalKeyRulePack {
    pub schema_version: u32,
    pub pack_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub process_names: Vec<String>,
    #[serde(default)]
    pub module_names: Vec<String>,
    #[serde(default)]
    pub config_cipher_rules: Vec<ExternalConfigCipherRule>,
    #[serde(default)]
    pub pe_rules: Vec<ExternalPeFeatureRule>,
    #[serde(default)]
    pub memory_markers: Vec<ExternalMemoryMarkerRule>,
}

/// 外置 `WCDB Config.Cipher` 对象链提取规则定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalConfigCipherRule {
    pub name: String,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub max_version: Option<String>,
    #[serde(default)]
    pub anchor_string: Option<String>,
    #[serde(default)]
    pub anchor_hex: Option<String>,
    pub node_back_offset: usize,
    pub config_ptr_offset: usize,
    pub blob_object_offset: usize,
    pub blob_ptr_offset: usize,
    pub blob_len_offset: usize,
    #[serde(default)]
    pub max_blob_len: Option<usize>,
    #[serde(default)]
    pub xor_masks_hex: Vec<String>,
}

/// 外置 `PE` 字节特征规则定义（支持 `pattern_hex` 含 `??` 通配符或 `pattern_ascii`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalPeFeatureRule {
    pub name: String,
    #[serde(default)]
    pub section_name: Option<String>,
    #[serde(default)]
    pub pattern_hex: Option<String>,
    #[serde(default)]
    pub pattern_ascii: Option<String>,
}

/// 外置内存标记候选规则定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMemoryMarkerRule {
    pub name: String,
    #[serde(default)]
    pub marker_ascii: Option<String>,
    #[serde(default)]
    pub marker_hex: Option<String>,
    pub key_offset: isize,
    pub encoding: String,
}

/// 单个已加载规则包脱敏摘要（绝不暴露磁盘绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoadedRulePackSummary {
    pub pack_id: String,
    pub description: Option<String>,
    pub source: RulePackSource,
    pub config_cipher_count: usize,
    pub pe_rule_count: usize,
    pub memory_marker_count: usize,
}

/// 规则加载与合并结果汇总。
#[derive(Debug, Clone)]
pub struct LoadedRuleSetReport {
    pub rules: ScanRuleSet,
    pub packs: Vec<LoadedRulePackSummary>,
    pub warnings: Vec<String>,
}

/// 微信运行时版本与 `PE` 特征只读探测状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WechatProbeStatus {
    Ready,
    PeFileProbed,
    ProcessNotRunning,
    AccessDenied,
    ModuleNotFound,
    UnsupportedPlatform,
}

/// 严格脱敏后的微信 `4.x+` 运行时与规则适配诊断结论（不含路径、用户名、PID 或密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WechatRuntimeDiagnostics {
    pub status: WechatProbeStatus,
    pub process_count: usize,
    pub is_64bit: Option<bool>,
    pub pe_fingerprint: Option<String>,
    pub detected_version: Option<String>,
    pub matched_pe_rules: Vec<String>,
    pub compatible_config_cipher_rules: Vec<String>,
    pub hint: String,
}

/// 规则包清单与微信运行时脱敏联合诊断报告（用于 `CLI --json` 与宿主面板输出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyRulesDiagnosticsReport {
    pub packs: Vec<LoadedRulePackSummary>,
    pub warnings: Vec<String>,
    pub runtime: WechatRuntimeDiagnostics,
}

/// 将脱敏诊断报告格式化为可读 `JSON` 文本。
pub fn format_rules_diagnostics_json(
    report: &KeyRulesDiagnosticsReport,
) -> Result<String, KeyError> {
    serde_json::to_string_pretty(report).map_err(|err| KeyError::InvalidRulePack {
        path: "<diagnostics-json>".to_owned(),
        detail: format!("诊断报告序列化失败: {err}"),
    })
}

/// 从单个外置 JSON 文件只读加载并严格校验规则包，返回规则集片段与脱敏摘要。
pub fn load_rule_pack_from_file(
    path: &Path,
    source: RulePackSource,
) -> Result<(ScanRuleSet, LoadedRulePackSummary), KeyError> {
    let display_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("<rule-pack>")
        .to_owned();

    let sym_meta = fs::symlink_metadata(path)
        .map_err(|err| KeyError::InvalidRulePack {
            path: display_name.clone(),
            detail: format!("无法读取规则文件元信息: {err}"),
        })?;
    if sym_meta.file_type().is_symlink() {
        return Err(KeyError::InvalidRulePack {
            path: display_name,
            detail: "安全拦截：拒绝加载符号链接规则文件".to_owned(),
        });
    }
    if !sym_meta.is_file() {
        return Err(KeyError::InvalidRulePack {
            path: display_name,
            detail: "目标不是普通文件".to_owned(),
        });
    }
    if sym_meta.len() > MAX_RULE_FILE_BYTES {
        return Err(KeyError::InvalidRulePack {
            path: display_name,
            detail: format!("规则文件体积 {} 超过上限 {MAX_RULE_FILE_BYTES} 字节", sym_meta.len()),
        });
    }

    let raw = fs::read_to_string(path).map_err(|err| KeyError::InvalidRulePack {
        path: display_name.clone(),
        detail: format!("读取 UTF-8 规则文本失败: {err}"),
    })?;
    let pack: ExternalKeyRulePack =
        serde_json::from_str(&raw).map_err(|err| KeyError::InvalidRulePack {
            path: display_name.clone(),
            detail: format!("JSON 解析失败: {err}"),
        })?;

    convert_rule_pack(&pack, &display_name, source)
}

/// 按 `Explicit > Workspace/key-rules > InstallDir/key-rules > BuiltIn` 优先级加载并合并有效扫描规则。
pub fn load_effective_scan_rules(
    workspace_dir: Option<&Path>,
    install_dir: Option<&Path>,
    explicit_path: Option<&Path>,
) -> Result<LoadedRuleSetReport, KeyError> {
    let mut warnings = Vec::new();
    let mut packs = Vec::new();

    let builtin = ScanRuleSet::default_wechat4();
    packs.push(LoadedRulePackSummary {
        pack_id: "built-in-wechat4".to_owned(),
        description: Some("内置微信 PC 4.1.10+/4.2+ 默认规则集".to_owned()),
        source: RulePackSource::BuiltIn,
        config_cipher_count: builtin.config_cipher_rules.len(),
        pe_rule_count: builtin.pe_rules.len(),
        memory_marker_count: builtin.memory_markers.len(),
    });

    // 从低优先级到高优先级收集外部包片段
    let mut layered: Vec<ScanRuleSet> = Vec::new();

    if let Some(inst_root) = install_dir {
        let dir = inst_root.join(KEY_RULES_DIR_NAME);
        collect_dir_rule_packs(
            &dir,
            RulePackSource::InstallDir,
            true,
            &mut layered,
            &mut packs,
            &mut warnings,
        )?;
    }

    if let Some(ws_root) = workspace_dir {
        let dir = ws_root.join(KEY_RULES_DIR_NAME);
        collect_dir_rule_packs(
            &dir,
            RulePackSource::Workspace,
            true,
            &mut layered,
            &mut packs,
            &mut warnings,
        )?;
    }

    if let Some(explicit) = explicit_path {
        let sym = fs::symlink_metadata(explicit).map_err(|err| KeyError::InvalidRulePack {
            path: sanitized_path_leaf(explicit),
            detail: format!("无法访问显式规则路径: {err}"),
        })?;
        if sym.file_type().is_symlink() {
            return Err(KeyError::InvalidRulePack {
                path: sanitized_path_leaf(explicit),
                detail: "安全拦截：拒绝加载符号链接规则路径".to_owned(),
            });
        }
        if sym.is_dir() {
            collect_dir_rule_packs(
                explicit,
                RulePackSource::Explicit,
                false,
                &mut layered,
                &mut packs,
                &mut warnings,
            )?;
        } else {
            let (partial, summary) = load_rule_pack_from_file(explicit, RulePackSource::Explicit)?;
            layered.push(partial);
            packs.push(summary);
        }
    }

    let mut effective = builtin;
    for partial in layered {
        merge_rule_layer_into(&mut effective, partial);
    }

    Ok(LoadedRuleSetReport {
        rules: effective,
        packs,
        warnings,
    })
}

/// 纯 Rust（零 `unsafe`）从 `PE` `.rsrc` 节区提取 `VS_FIXEDFILEINFO` 版本号。
#[must_use]
pub fn extract_pe_file_version(pe_bytes: &[u8]) -> Option<String> {
    let pe = PE::parse(pe_bytes).ok()?;
    for section in &pe.sections {
        if !section
            .name()
            .is_ok_and(|name| name.eq_ignore_ascii_case(".rsrc"))
        {
            continue;
        }
        let start = usize::try_from(section.pointer_to_raw_data).ok()?;
        let size = usize::try_from(section.size_of_raw_data).ok()?;
        let end = start.checked_add(size)?;
        if end > pe_bytes.len() {
            continue;
        }
        if let Some(ver) = scan_vs_fixed_file_info_version(&pe_bytes[start..end]) {
            return Some(ver);
        }
    }
    None
}

/// 判断探测版本号 `detected` 是否落入 `[min_version, max_version]`（兼容 `"4.2.x"` 通配上限）。
#[must_use]
pub fn version_matches_range(
    detected: &str,
    min_version: Option<&str>,
    max_version: Option<&str>,
) -> bool {
    let Some(det) = parse_version_tuple(detected, false) else {
        return min_version.is_none() && max_version.is_none();
    };
    if let Some(min_str) = min_version.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(min_t) = parse_version_tuple(min_str, false) else {
            return false;
        };
        if det < min_t {
            return false;
        }
    }
    if let Some(max_str) = max_version.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(max_t) = parse_version_tuple(max_str, true) else {
            return false;
        };
        if det > max_t {
            return false;
        }
    }
    true
}

/// 对给定 `PE` 字节镜像执行脱敏特征扫描、版本号提取与规则适配评估。
pub fn diagnose_pe_bytes(
    pe_bytes: &[u8],
    rules: &ScanRuleSet,
) -> Result<WechatRuntimeDiagnostics, KeyError> {
    let summary = inspect_pe_bytes(pe_bytes, rules)?;
    let detected_version = extract_pe_file_version(pe_bytes);
    let pe_fingerprint = Some(short_sha256_hex(pe_bytes));

    let mut matched_pe_rules = Vec::new();
    for hit in &summary.hits {
        if !matched_pe_rules.contains(&hit.rule_name) {
            matched_pe_rules.push(hit.rule_name.clone());
        }
    }

    let compatible_config_cipher_rules: Vec<String> = rules
        .config_cipher_rules
        .iter()
        .filter(|rule| match detected_version.as_deref() {
            Some(ver) => version_matches_range(
                ver,
                rule.min_version.as_deref(),
                rule.max_version.as_deref(),
            ),
            None => true,
        })
        .map(|rule| rule.name.clone())
        .collect();

    let hint = build_pe_diagnostics_hint(
        detected_version.as_deref(),
        &matched_pe_rules,
        &compatible_config_cipher_rules,
    );

    Ok(WechatRuntimeDiagnostics {
        status: WechatProbeStatus::PeFileProbed,
        process_count: 0,
        is_64bit: Some(summary.is_64bit),
        pe_fingerprint,
        detected_version,
        matched_pe_rules,
        compatible_config_cipher_rules,
        hint,
    })
}

fn empty_diagnostics(
    status: WechatProbeStatus,
    process_count: usize,
    hint: String,
) -> WechatRuntimeDiagnostics {
    WechatRuntimeDiagnostics {
        status,
        process_count,
        is_64bit: None,
        pe_fingerprint: None,
        detected_version: None,
        matched_pe_rules: Vec::new(),
        compatible_config_cipher_rules: Vec::new(),
        hint,
    }
}

/// 仅以 `0x0410` 只读权限探测本机微信进程或指定 `PE` 文件（绝不暴露磁盘绝对路径或敏感信息）。
#[must_use]
pub fn probe_wechat_runtime_diagnostics(
    rules: &ScanRuleSet,
    pe_path_override: Option<&Path>,
) -> WechatRuntimeDiagnostics {
    if let Some(pe_path) = pe_path_override {
        return probe_explicit_pe_file(rules, pe_path);
    }

    let mut pids = Vec::new();
    for proc_name in &rules.process_names {
        match enumerate_processes_by_name(proc_name) {
            Ok(entries) => {
                for entry in entries {
                    if !pids.contains(&entry.pid) {
                        pids.push(entry.pid);
                    }
                }
            }
            Err(KeyError::UnsupportedPlatform { .. }) => {
                return empty_diagnostics(
                    WechatProbeStatus::UnsupportedPlatform,
                    0,
                    "当前运行平台不支持 Win32 只读进程诊断。".to_owned(),
                );
            }
            Err(err) => {
                return empty_diagnostics(
                    WechatProbeStatus::AccessDenied,
                    0,
                    format!("只读枚举目标微信进程失败：{err}"),
                );
            }
        }
    }

    if pids.is_empty() {
        return empty_diagnostics(
            WechatProbeStatus::ProcessNotRunning,
            0,
            "未检测到运行中的微信进程；如需扫描密钥请先启动并登录微信 PC 版，或改为导入明文库/手填密钥。".to_owned(),
        );
    }

    probe_pids_for_module_diagnostics(rules, &pids)
}

fn probe_pids_for_module_diagnostics(
    rules: &ScanRuleSet,
    pids: &[u32],
) -> WechatRuntimeDiagnostics {
    let process_count = pids.len();
    let mut saw_access_denied = false;
    let mut saw_module_missing = false;

    for &pid in pids {
        if ProcessMemoryReader::open(pid).is_err() {
            saw_access_denied = true;
            continue;
        }
        let mut module_region = None;
        for mod_name in &rules.module_names {
            match find_module_in_process(pid, mod_name) {
                Ok(Some(found)) => {
                    module_region = Some(found);
                    break;
                }
                Ok(None) => {}
                Err(_) => saw_access_denied = true,
            }
        }
        let Some(region) = module_region else {
            saw_module_missing = true;
            continue;
        };

        if let Some(pe_bytes) = read_bounded_pe_file(&region.module_path)
            && let Ok(mut diag) = diagnose_pe_bytes(&pe_bytes, rules)
        {
            diag.status = WechatProbeStatus::Ready;
            diag.process_count = process_count;
            return diag;
        }
    }

    if saw_access_denied && !saw_module_missing {
        empty_diagnostics(
            WechatProbeStatus::AccessDenied,
            process_count,
            "以 0x0410 最小只读权限访问微信进程受限（可能是权限等级差异或安全软件拦截）。".to_owned(),
        )
    } else {
        empty_diagnostics(
            WechatProbeStatus::ModuleNotFound,
            process_count,
            "已发现微信进程，但未能只读定位 Weixin.dll 模块或其正在初始化。".to_owned(),
        )
    }
}

fn probe_explicit_pe_file(rules: &ScanRuleSet, pe_path: &Path) -> WechatRuntimeDiagnostics {
    let Some(bytes) = read_bounded_pe_file(pe_path) else {
        return empty_diagnostics(
            WechatProbeStatus::ModuleNotFound,
            0,
            "无法读取指定的 PE 模块样本（不存在、为符号链接或体积超过上限）。".to_owned(),
        );
    };
    match diagnose_pe_bytes(&bytes, rules) {
        Ok(diag) => diag,
        Err(err) => WechatRuntimeDiagnostics {
            status: WechatProbeStatus::ModuleNotFound,
            process_count: 0,
            is_64bit: None,
            pe_fingerprint: Some(short_sha256_hex(&bytes)),
            detected_version: None,
            matched_pe_rules: Vec::new(),
            compatible_config_cipher_rules: Vec::new(),
            hint: format!("PE 模块解析失败：{err}"),
        },
    }
}

fn read_bounded_pe_file(path: &Path) -> Option<Vec<u8>> {
    let sym = fs::symlink_metadata(path).ok()?;
    if sym.file_type().is_symlink() || !sym.is_file() || sym.len() == 0 || sym.len() > MAX_PE_PROBE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

fn short_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn scan_vs_fixed_file_info_version(bytes: &[u8]) -> Option<String> {
    const MIN_FIXED_INFO_LEN: usize = 52;
    if bytes.len() < MIN_FIXED_INFO_LEN {
        return None;
    }
    for idx in 0..=bytes.len() - MIN_FIXED_INFO_LEN {
        if bytes[idx..idx + 4] != VS_FIXEDFILEINFO_SIGNATURE {
            continue;
        }
        let struc_ver = u32::from_le_bytes([
            bytes[idx + 4],
            bytes[idx + 5],
            bytes[idx + 6],
            bytes[idx + 7],
        ]);
        if struc_ver != 0x0001_0000 {
            continue;
        }
        let ms = u32::from_le_bytes([
            bytes[idx + 8],
            bytes[idx + 9],
            bytes[idx + 10],
            bytes[idx + 11],
        ]);
        let ls = u32::from_le_bytes([
            bytes[idx + 12],
            bytes[idx + 13],
            bytes[idx + 14],
            bytes[idx + 15],
        ]);
        let major = (ms >> 16) & 0xFFFF;
        let minor = ms & 0xFFFF;
        let build = (ls >> 16) & 0xFFFF;
        let rev = ls & 0xFFFF;
        if major == 0 || major > 99 {
            continue;
        }
        return Some(format!("{major}.{minor}.{build}.{rev}"));
    }
    None
}

fn parse_version_tuple(raw: &str, fill_wildcard_max: bool) -> Option<[u32; 4]> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut out = if fill_wildcard_max {
        [u32::MAX; 4]
    } else {
        [0_u32; 4]
    };
    for (idx, part) in parts.iter().enumerate() {
        let p = part.trim();
        if p == "x" || p == "*" {
            if !fill_wildcard_max {
                return None;
            }
            for slot in &mut out[idx..] {
                *slot = u32::MAX;
            }
            return Some(out);
        }
        let val = p.parse::<u32>().ok()?;
        out[idx] = val;
    }
    Some(out)
}

fn build_pe_diagnostics_hint(
    detected_version: Option<&str>,
    matched_pe_rules: &[String],
    compatible_rules: &[String],
) -> String {
    let ver_desc = detected_version.unwrap_or("未识别");
    if matched_pe_rules.is_empty() {
        return format!(
            "检测到 PE（版本 {ver_desc}），但未命中任何 PRAGMA/Config.Cipher PE 锚点；若扫码失败，可在工作区 key-rules/ 目录补充新版本 JSON 规则。"
        );
    }
    if compatible_rules.is_empty() {
        return format!(
            "检测到 PE（版本 {ver_desc}）并命中 PE 锚点，但无匹配该版本的 ConfigCipherRule；建议通过工作区 key-rules/ 扩展规则。"
        );
    }
    format!(
        "检测到 PE（版本 {ver_desc}），命中 {} 项 PE 特征且匹配 {} 条 ConfigCipherRule，只读扫 Key 就绪。",
        matched_pe_rules.len(),
        compatible_rules.len()
    )
}

fn collect_dir_rule_packs(
    dir: &Path,
    source: RulePackSource,
    tolerate_bad_files: bool,
    layered: &mut Vec<ScanRuleSet>,
    packs: &mut Vec<LoadedRulePackSummary>,
    warnings: &mut Vec<String>,
) -> Result<(), KeyError> {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        let msg = format!("安全拦截：跳过符号链接规则目录 {}", sanitized_path_leaf(dir));
        if tolerate_bad_files {
            warnings.push(msg);
            return Ok(());
        }
        return Err(KeyError::InvalidRulePack {
            path: sanitized_path_leaf(dir),
            detail: msg,
        });
    }
    if !meta.is_dir() {
        return Ok(());
    }

    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|err| KeyError::io(format!("读取规则目录 {}", sanitized_path_leaf(dir)), &err))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();

    for file in files {
        match load_rule_pack_from_file(&file, source) {
            Ok((partial, summary)) => {
                layered.push(partial);
                packs.push(summary);
            }
            Err(err) if tolerate_bad_files => {
                warnings.push(format!("{err}"));
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn sanitized_path_leaf(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("<rule-pack>")
        .to_owned()
}

fn validate_rule_identifier(raw: &str, field_name: &str, path_tag: &str) -> Result<String, KeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("{field_name} 长度必须在 1..=64 之间"),
        });
    }
    if trimmed.chars().any(char::is_control) || trimmed.contains(['/', '\\']) {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("{field_name} 包含非法控制字符或路径分隔符"),
        });
    }
    Ok(trimmed.to_owned())
}

fn convert_rule_pack(
    pack: &ExternalKeyRulePack,
    path_tag: &str,
    source: RulePackSource,
) -> Result<(ScanRuleSet, LoadedRulePackSummary), KeyError> {
    if pack.schema_version != KEY_RULES_SCHEMA_VERSION {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!(
                "不支持的 schema_version={}（仅支持 {KEY_RULES_SCHEMA_VERSION}）",
                pack.schema_version
            ),
        });
    }
    let pack_id = validate_rule_identifier(&pack.pack_id, "pack_id", path_tag)?;

    let mut out = ScanRuleSet {
        process_names: Vec::new(),
        module_names: Vec::new(),
        pe_rules: Vec::with_capacity(pack.pe_rules.len()),
        config_cipher_rules: Vec::with_capacity(pack.config_cipher_rules.len()),
        memory_markers: Vec::with_capacity(pack.memory_markers.len()),
        scan_ascii_hex: true,
        scan_aligned_raw_windows: false,
        raw_window_step: 8,
        min_unique_bytes: 12,
        max_region_bytes: 256 * 1024 * 1024,
        max_pbkdf2_candidates: 128,
    };

    for proc_name in &pack.process_names {
        out.process_names
            .push(validate_rule_identifier(proc_name, "process_names[]", path_tag)?);
    }
    for mod_name in &pack.module_names {
        out.module_names
            .push(validate_rule_identifier(mod_name, "module_names[]", path_tag)?);
    }
    for ext_rule in &pack.config_cipher_rules {
        out.config_cipher_rules
            .push(convert_config_cipher_rule(ext_rule, path_tag)?);
    }
    for ext_pe in &pack.pe_rules {
        out.pe_rules.push(convert_pe_rule(ext_pe, path_tag)?);
    }
    for ext_marker in &pack.memory_markers {
        out.memory_markers
            .push(convert_memory_marker_rule(ext_marker, path_tag)?);
    }

    let summary = LoadedRulePackSummary {
        pack_id,
        description: pack
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        source,
        config_cipher_count: out.config_cipher_rules.len(),
        pe_rule_count: out.pe_rules.len(),
        memory_marker_count: out.memory_markers.len(),
    };
    Ok((out, summary))
}

fn convert_config_cipher_rule(
    ext: &ExternalConfigCipherRule,
    path_tag: &str,
) -> Result<ConfigCipherRule, KeyError> {
    let name = validate_rule_identifier(&ext.name, "config_cipher_rules[].name", path_tag)?;
    let anchor_string = decode_ascii_or_hex_pair(
        ext.anchor_string.as_deref(),
        ext.anchor_hex.as_deref(),
        "anchor_string/anchor_hex",
        path_tag,
    )?;
    if anchor_string.len() > 512 {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("规则 `{name}` 锚点长度超过 512 字节上限"),
        });
    }

    for (label, off) in [
        ("node_back_offset", ext.node_back_offset),
        ("config_ptr_offset", ext.config_ptr_offset),
        ("blob_object_offset", ext.blob_object_offset),
        ("blob_ptr_offset", ext.blob_ptr_offset),
        ("blob_len_offset", ext.blob_len_offset),
    ] {
        if off > MAX_RULE_OFFSET_BYTES {
            return Err(KeyError::InvalidRulePack {
                path: path_tag.to_owned(),
                detail: format!("规则 `{name}` 字段 {label}={off} 超出上限 {MAX_RULE_OFFSET_BYTES}"),
            });
        }
    }

    let max_blob_len = ext.max_blob_len.unwrap_or(1024);
    if max_blob_len == 0 || max_blob_len > MAX_BLOB_LEN_LIMIT {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("规则 `{name}` 的 max_blob_len={max_blob_len} 必须在 1..={MAX_BLOB_LEN_LIMIT} 之间"),
        });
    }

    let xor_masks = if ext.xor_masks_hex.is_empty() {
        vec![Vec::new()]
    } else {
        let mut parsed_masks = Vec::with_capacity(ext.xor_masks_hex.len());
        for raw_mask in &ext.xor_masks_hex {
            let trimmed = raw_mask.trim();
            if trimmed.is_empty() {
                parsed_masks.push(Vec::new());
            } else {
                let bytes = decode_strict_hex_bytes(trimmed).ok_or_else(|| KeyError::InvalidRulePack {
                    path: path_tag.to_owned(),
                    detail: format!("规则 `{name}` 包含非法十六进制 xor_masks_hex"),
                })?;
                if bytes.len() > MAX_XOR_MASK_BYTES {
                    return Err(KeyError::InvalidRulePack {
                        path: path_tag.to_owned(),
                        detail: format!("规则 `{name}` 单条 XOR 掩码超过 {MAX_XOR_MASK_BYTES} 字节"),
                    });
                }
                parsed_masks.push(bytes);
            }
        }
        parsed_masks
    };

    let (min_version, max_version) = parse_rule_version_bounds(
        &name,
        ext.min_version.as_deref(),
        ext.max_version.as_deref(),
        path_tag,
    )?;

    Ok(ConfigCipherRule {
        name,
        min_version,
        max_version,
        anchor_string,
        node_back_offset: ext.node_back_offset,
        config_ptr_offset: ext.config_ptr_offset,
        blob_object_offset: ext.blob_object_offset,
        blob_ptr_offset: ext.blob_ptr_offset,
        blob_len_offset: ext.blob_len_offset,
        max_blob_len,
        xor_masks,
    })
}

fn parse_rule_version_bounds(
    rule_name: &str,
    raw_min: Option<&str>,
    raw_max: Option<&str>,
    path_tag: &str,
) -> Result<(Option<String>, Option<String>), KeyError> {
    let min_version = raw_min
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let max_version = raw_max
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let min_tuple = match min_version.as_deref() {
        Some(raw) => Some(parse_version_tuple(raw, false).ok_or_else(|| KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("规则 `{rule_name}` min_version `{raw}` 版本格式非法"),
        })?),
        None => None,
    };
    let max_tuple = match max_version.as_deref() {
        Some(raw) => Some(parse_version_tuple(raw, true).ok_or_else(|| KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("规则 `{rule_name}` max_version `{raw}` 版本格式非法"),
        })?),
        None => None,
    };
    if let (Some(min_t), Some(max_t)) = (min_tuple, max_tuple)
        && min_t > max_t
    {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!(
                "规则 `{rule_name}` min_version ({}) 不能高于 max_version ({})",
                min_version.as_deref().unwrap_or(""),
                max_version.as_deref().unwrap_or("")
            ),
        });
    }

    Ok((min_version, max_version))
}

fn convert_pe_rule(
    ext: &ExternalPeFeatureRule,
    path_tag: &str,
) -> Result<PeFeatureRule, KeyError> {
    let name = validate_rule_identifier(&ext.name, "pe_rules[].name", path_tag)?;
    let pattern = match (
        ext.pattern_hex.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ext.pattern_ascii.as_deref().filter(|s| !s.is_empty()),
    ) {
        (Some(hex_str), None) => parse_masked_hex_pattern(hex_str).ok_or_else(|| KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("PE 规则 `{name}` pattern_hex 格式非法"),
        })?,
        (None, Some(ascii)) => ascii.as_bytes().iter().copied().map(Some).collect(),
        _ => {
            return Err(KeyError::InvalidRulePack {
                path: path_tag.to_owned(),
                detail: format!("PE 规则 `{name}` 必须且仅能指定 pattern_hex 或 pattern_ascii"),
            });
        }
    };
    Ok(PeFeatureRule {
        name,
        section_name: ext
            .section_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        pattern,
    })
}

fn convert_memory_marker_rule(
    ext: &ExternalMemoryMarkerRule,
    path_tag: &str,
) -> Result<MemoryMarkerRule, KeyError> {
    let name = validate_rule_identifier(&ext.name, "memory_markers[].name", path_tag)?;
    if !(-4096..=4096).contains(&ext.key_offset) {
        return Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("标记规则 `{name}` 的 key_offset 超出 [-4096, 4096]"),
        });
    }
    let encoding = match ext.encoding.trim().to_ascii_lowercase().as_str() {
        "raw32" => CandidateKeyEncoding::Raw32,
        "ascii_hex64" => CandidateKeyEncoding::AsciiHex64,
        other => {
            return Err(KeyError::InvalidRulePack {
                path: path_tag.to_owned(),
                detail: format!("标记规则 `{name}` 不支持的 encoding=`{other}`"),
            });
        }
    };
    let marker = decode_ascii_or_hex_pair(
        ext.marker_ascii.as_deref(),
        ext.marker_hex.as_deref(),
        "marker_ascii/marker_hex",
        path_tag,
    )?;
    Ok(MemoryMarkerRule {
        name,
        marker,
        key_offset: ext.key_offset,
        encoding,
    })
}

fn decode_ascii_or_hex_pair(
    ascii: Option<&str>,
    hex: Option<&str>,
    field_label: &str,
    path_tag: &str,
) -> Result<Vec<u8>, KeyError> {
    match (
        ascii.filter(|s| !s.is_empty()),
        hex.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(text), None) => Ok(text.as_bytes().to_vec()),
        (None, Some(hex_str)) => {
            decode_strict_hex_bytes(hex_str).ok_or_else(|| KeyError::InvalidRulePack {
                path: path_tag.to_owned(),
                detail: format!("{field_label} 十六进制解码失败"),
            })
        }
        _ => Err(KeyError::InvalidRulePack {
            path: path_tag.to_owned(),
            detail: format!("{field_label} 必须且仅能指定一项非空值"),
        }),
    }
}

fn decode_strict_hex_bytes(raw: &str) -> Option<Vec<u8>> {
    let clean: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let (chunks, _) = clean.as_bytes().as_chunks::<2>();
    for chunk in chunks {
        let hi = char::from(chunk[0]).to_digit(16)?;
        let lo = char::from(chunk[1]).to_digit(16)?;
        out.push(u8::try_from((hi << 4) | lo).ok()?);
    }
    Some(out)
}

fn parse_masked_hex_pattern(raw: &str) -> Option<Vec<Option<u8>>> {
    let clean: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let (chunks, _) = clean.as_bytes().as_chunks::<2>();
    for chunk in chunks {
        if chunk == b"??" {
            out.push(None);
        } else {
            let hi = char::from(chunk[0]).to_digit(16)?;
            let lo = char::from(chunk[1]).to_digit(16)?;
            out.push(Some(u8::try_from((hi << 4) | lo).ok()?));
        }
    }
    Some(out)
}

fn merge_rule_layer_into(base: &mut ScanRuleSet, high: ScanRuleSet) {
    if !high.process_names.is_empty() {
        base.process_names = prepend_unique_strings(high.process_names, &base.process_names);
    }
    if !high.module_names.is_empty() {
        base.module_names = prepend_unique_strings(high.module_names, &base.module_names);
    }
    if !high.config_cipher_rules.is_empty() {
        base.config_cipher_rules = prepend_named_rules(
            high.config_cipher_rules,
            &base.config_cipher_rules,
            |r| r.name.as_str(),
        );
    }
    if !high.pe_rules.is_empty() {
        base.pe_rules =
            prepend_named_rules(high.pe_rules, &base.pe_rules, |r| r.name.as_str());
    }
    if !high.memory_markers.is_empty() {
        base.memory_markers = prepend_named_rules(
            high.memory_markers,
            &base.memory_markers,
            |r| r.name.as_str(),
        );
    }
}

fn prepend_unique_strings(high: Vec<String>, low: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(high.len() + low.len());
    for item in high {
        if seen.insert(item.to_ascii_lowercase()) {
            out.push(item);
        }
    }
    for item in low {
        if seen.insert(item.to_ascii_lowercase()) {
            out.push(item.clone());
        }
    }
    out
}

fn prepend_named_rules<T: Clone>(
    high: Vec<T>,
    low: &[T],
    name_of: impl Fn(&T) -> &str,
) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(high.len() + low.len());
    for rule in high {
        let name = name_of(&rule).to_owned();
        if seen.insert(name) {
            out.push(rule);
        }
    }
    for rule in low {
        if !seen.contains(name_of(rule)) {
            out.push(rule.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_rule_validates_min_and_max_versions() {
        let base_rule = || ExternalConfigCipherRule {
            name: "r1".to_owned(),
            min_version: None,
            max_version: None,
            anchor_string: Some("Config.Cipher".to_owned()),
            anchor_hex: None,
            node_back_offset: 64,
            config_ptr_offset: 0,
            blob_object_offset: 0,
            blob_ptr_offset: 0,
            blob_len_offset: 0,
            max_blob_len: Some(128),
            xor_masks_hex: Vec::new(),
        };

        let mut bad_fmt = base_rule();
        bad_fmt.min_version = Some("not-a-version".to_owned());
        assert!(matches!(
            convert_config_cipher_rule(&bad_fmt, "rules.json"),
            Err(KeyError::InvalidRulePack { .. })
        ));

        let mut inverted = base_rule();
        inverted.min_version = Some("4.2.0".to_owned());
        inverted.max_version = Some("4.1.0".to_owned());
        assert!(matches!(
            convert_config_cipher_rule(&inverted, "rules.json"),
            Err(KeyError::InvalidRulePack { .. })
        ));

        let mut ok_rule = base_rule();
        ok_rule.min_version = Some("4.1.0".to_owned());
        ok_rule.max_version = Some("4.2".to_owned());
        assert!(convert_config_cipher_rule(&ok_rule, "rules.json").is_ok());
    }
}
