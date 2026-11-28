//! `goblin` PE 静态特征规则扫描与最小权限只读进程内存密钥提取器。

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use goblin::pe::PE;
use memotrace_core_crypto::{
    KeyHex, KeySet, KeyVerifyStatus, MASTER_KEY_BYTES, SQLCIPHER4_PAGE_SIZE, verify_first_page,
};
use zeroize::Zeroizing;

use crate::error::KeyError;
use crate::model::{KeyProvider, KeyRequest};
use crate::verify::{discover_db_files, find_anchor_db, verify_keyset_against_db_storage};
use crate::win32_ffi::{
    ProcessMemoryReader, enumerate_processes_by_name, find_module_in_process,
};

const DEFAULT_MAX_REGION_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_MAX_PBKDF2_CANDIDATES: usize = 4096;
const DEFAULT_MIN_UNIQUE_BYTES: usize = 12;

/// `PE` 节区字节特征规则（支持通配符 `None`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeFeatureRule {
    /// 规则名称。
    pub name: String,
    /// 可选限定节区名（如 `".rdata"`）；为 `None` 时扫描所有节区。
    pub section_name: Option<String>,
    /// 字节模板，`None` 表示单字节通配符。
    pub pattern: Vec<Option<u8>>,
}

/// 内存标记特征规则，用于按定位标记偏移提取 32 字节原始密钥或 64 位十六进制密钥。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKeyEncoding {
    /// 连续 32 字节原始密钥。
    Raw32,
    /// 连续 64 字节 ASCII 十六进制密钥。
    AsciiHex64,
}

/// 基于内存前缀标记的候选密钥提取规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryMarkerRule {
    /// 规则名称。
    pub name: String,
    /// 内存前缀标记字节序列。
    pub marker: Vec<u8>,
    /// 从 `marker` 起始偏移到密钥起始位置的相对字节偏移。
    pub key_offset: isize,
    /// 目标密钥编码形态。
    pub encoding: CandidateKeyEncoding,
}

/// 结构化特征与内存扫描规则集，降低微信小版本更新后的适配成本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRuleSet {
    /// 候选目标进程名列表（默认 `["Weixin.exe"]`）。
    pub process_names: Vec<String>,
    /// 候选核心模块名列表（默认 `["Weixin.dll"]`）。
    pub module_names: Vec<String>,
    /// `PE` 静态字节特征规则表。
    pub pe_rules: Vec<PeFeatureRule>,
    /// 进程内存标记特征规则表。
    pub memory_markers: Vec<MemoryMarkerRule>,
    /// 是否提取独立 64 位十六进制字符串候选。
    pub scan_ascii_hex: bool,
    /// 是否启用高熵对齐 32 字节滑窗扫描。
    pub scan_aligned_raw_windows: bool,
    /// 对齐滑窗步长（字节）。
    pub raw_window_step: usize,
    /// 原始 32 字节窗口至少包含的不同字节数（过滤全零/填充噪声）。
    pub min_unique_bytes: usize,
    /// 单个可读内存区域扫描字节上限。
    pub max_region_bytes: usize,
    /// 单次扫描最多执行的 `PBKDF2` 验真候选次数上限。
    pub max_pbkdf2_candidates: usize,
}

impl ScanRuleSet {
    /// 构建微信 PC 4.x 默认特征规则集。
    #[must_use]
    pub fn default_wechat4() -> Self {
        Self {
            process_names: vec!["Weixin.exe".to_owned()],
            module_names: vec!["Weixin.dll".to_owned()],
            pe_rules: vec![PeFeatureRule {
                name: "sqlcipher_pragma_key_literal".to_owned(),
                section_name: Some(".rdata".to_owned()),
                pattern: b"PRAGMA key".iter().copied().map(Some).collect(),
            }],
            memory_markers: vec![MemoryMarkerRule {
                name: "sqlite_hex_key_prefix".to_owned(),
                marker: b"x'".to_vec(),
                key_offset: 2,
                encoding: CandidateKeyEncoding::AsciiHex64,
            }],
            scan_ascii_hex: true,
            scan_aligned_raw_windows: false,
            raw_window_step: 8,
            min_unique_bytes: DEFAULT_MIN_UNIQUE_BYTES,
            max_region_bytes: DEFAULT_MAX_REGION_BYTES,
            max_pbkdf2_candidates: DEFAULT_MAX_PBKDF2_CANDIDATES,
        }
    }
}

impl Default for ScanRuleSet {
    fn default() -> Self {
        Self::default_wechat4()
    }
}

/// `PE` 节区摘要信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeSectionSummary {
    /// 节区名称。
    pub name: String,
    /// 相对虚拟地址（`RVA`）。
    pub virtual_address: u32,
    /// 虚拟大小。
    pub virtual_size: u32,
    /// 磁盘文件偏移。
    pub pointer_to_raw_data: u32,
    /// 磁盘节区大小。
    pub size_of_raw_data: u32,
}

/// `PE` 静态特征命中记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeFeatureHit {
    /// 命中的规则名。
    pub rule_name: String,
    /// 所属节区名。
    pub section_name: String,
    /// 命中的 `RVA`。
    pub rva: u32,
    /// 命中的文件偏移。
    pub file_offset: usize,
}

/// `goblin` 对目标 `PE`（如 `Weixin.dll`）的解析与特征扫描汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeScanSummary {
    /// 是否为 64 位 `PE32+`。
    pub is_64bit: bool,
    /// 全部节区表元数据。
    pub sections: Vec<PeSectionSummary>,
    /// 命中的静态特征位置清单。
    pub hits: Vec<PeFeatureHit>,
}

/// 使用 `goblin` 解析 `PE` 节区并按 `ScanRuleSet` 匹配静态特征。
pub fn inspect_pe_bytes(pe_bytes: &[u8], rules: &ScanRuleSet) -> Result<PeScanSummary, KeyError> {
    let pe = PE::parse(pe_bytes).map_err(|err| KeyError::PeParseFailed {
        detail: err.to_string(),
    })?;

    let mut sections = Vec::with_capacity(pe.sections.len());
    let mut hits = Vec::new();

    for section in &pe.sections {
        let name = section
            .name()
            .map_or_else(|_| "<invalid>".to_owned(), str::to_owned);
        sections.push(PeSectionSummary {
            name: name.clone(),
            virtual_address: section.virtual_address,
            virtual_size: section.virtual_size,
            pointer_to_raw_data: section.pointer_to_raw_data,
            size_of_raw_data: section.size_of_raw_data,
        });

        let raw_start = usize::try_from(section.pointer_to_raw_data).unwrap_or(0);
        let raw_len = usize::try_from(section.size_of_raw_data).unwrap_or(0);
        let Some(raw_end) = raw_start.checked_add(raw_len) else {
            continue;
        };
        if raw_end > pe_bytes.len() {
            continue;
        }
        let sec_slice = &pe_bytes[raw_start..raw_end];

        for rule in &rules.pe_rules {
            if let Some(target_sec) = rule.section_name.as_deref()
                && !target_sec.eq_ignore_ascii_case(&name)
            {
                continue;
            }
            if rule.pattern.is_empty() || sec_slice.len() < rule.pattern.len() {
                continue;
            }
            for offset in find_masked_pattern_offsets(sec_slice, &rule.pattern) {
                let rva = section
                    .virtual_address
                    .saturating_add(u32::try_from(offset).unwrap_or(u32::MAX));
                hits.push(PeFeatureHit {
                    rule_name: rule.name.clone(),
                    section_name: name.clone(),
                    rva,
                    file_offset: raw_start.saturating_add(offset),
                });
            }
        }
    }

    Ok(PeScanSummary {
        is_64bit: pe.is_64,
        sections,
        hits,
    })
}

fn find_masked_pattern_offsets(haystack: &[u8], pattern: &[Option<u8>]) -> Vec<usize> {
    let mut offsets = Vec::new();
    if pattern.is_empty() || haystack.len() < pattern.len() {
        return offsets;
    }
    for idx in 0..=haystack.len() - pattern.len() {
        let matched = haystack[idx..idx + pattern.len()]
            .iter()
            .zip(pattern.iter())
            .all(|(&byte, expected)| expected.is_none_or(|exp| byte == exp));
        if matched {
            offsets.push(idx);
        }
    }
    offsets
}

/// 内存快照切片，用于真实进程读取或单测内存注入。
#[derive(Debug, Clone)]
pub struct MemoryRegionSlice {
    /// 区域基址。
    pub base_addr: usize,
    /// 区域字节内容（扫描结束后随切片释放）。
    pub bytes: Zeroizing<Vec<u8>>,
}

impl MemoryRegionSlice {
    /// 构造一段带基址的内存快照切片。
    #[must_use]
    pub fn new(base_addr: usize, bytes: Vec<u8>) -> Self {
        Self {
            base_addr,
            bytes: Zeroizing::new(bytes),
        }
    }
}

/// 抽象内存扫描输入源，便于单测在不启动真实微信进程的情况下覆盖扫描与验真逻辑。
pub trait MemoryScanSource {
    /// 返回关联模块（如 `Weixin.dll`）原始字节用于 `goblin` PE 特征分析。
    fn pe_bytes(&self) -> Option<&[u8]>;

    /// 读取全部可读候选内存区域。
    fn read_regions(&self) -> Result<Vec<MemoryRegionSlice>, KeyError>;
}

/// 可注入测试用 `PE` 字节与合成内存切片的内存扫描源。
#[derive(Debug, Default, Clone)]
pub struct InMemoryScanSource {
    pe_bytes: Option<Vec<u8>>,
    regions: Vec<MemoryRegionSlice>,
}

impl InMemoryScanSource {
    /// 创建空内存扫描源。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 注入待分析的 `PE` 文件字节（如合成 `Weixin.dll`）。
    #[must_use]
    pub fn with_pe_bytes(mut self, pe_bytes: Vec<u8>) -> Self {
        self.pe_bytes = Some(pe_bytes);
        self
    }

    /// 注入一段可读内存区域切片。
    #[must_use]
    pub fn with_region(mut self, base_addr: usize, bytes: Vec<u8>) -> Self {
        self.regions.push(MemoryRegionSlice::new(base_addr, bytes));
        self
    }
}

impl MemoryScanSource for InMemoryScanSource {
    fn pe_bytes(&self) -> Option<&[u8]> {
        self.pe_bytes.as_deref()
    }

    fn read_regions(&self) -> Result<Vec<MemoryRegionSlice>, KeyError> {
        Ok(self.regions.clone())
    }
}

/// 基于真实 Windows 只读进程句柄（`0x0410`）的内存扫描源。
struct LiveWin32ScanSource {
    reader: ProcessMemoryReader,
    module_pe_bytes: Option<Vec<u8>>,
    max_region_bytes: usize,
    total_readable_bytes: usize,
}

impl LiveWin32ScanSource {
    fn attach_all(rules: &ScanRuleSet) -> Result<Vec<Self>, KeyError> {
        let mut pids = Vec::new();
        for proc_name in &rules.process_names {
            for entry in enumerate_processes_by_name(proc_name)? {
                if !pids.contains(&entry.pid) {
                    pids.push(entry.pid);
                }
            }
        }
        if pids.is_empty() {
            return Err(KeyError::ProcessNotFound {
                process_name: rules.process_names.join(" / "),
            });
        }

        let mut sources = Vec::new();
        let mut last_err: Option<KeyError> = None;

        for pid in pids {
            let reader = match ProcessMemoryReader::open(pid) {
                Ok(r) => r,
                Err(err) => {
                    last_err = Some(err);
                    continue;
                }
            };
            let mut module_region = None;
            for mod_name in &rules.module_names {
                match find_module_in_process(pid, mod_name) {
                    Ok(Some(found)) => {
                        module_region = Some(found);
                        break;
                    }
                    Ok(None) => {}
                    Err(err) => last_err = Some(err),
                }
            }
            let Some(region) = module_region else {
                continue;
            };
            let total_readable_bytes: usize = reader
                .query_readable_regions()
                .iter()
                .filter(|info| info.region_size > 0 && info.region_size <= rules.max_region_bytes)
                .map(|info| info.region_size)
                .sum();
            let module_pe_bytes = fs::read(&region.module_path).ok();
            sources.push(Self {
                reader,
                module_pe_bytes,
                max_region_bytes: rules.max_region_bytes,
                total_readable_bytes,
            });
        }

        if sources.is_empty() {
            return Err(last_err.unwrap_or_else(|| KeyError::ModuleNotFound {
                pid: 0,
                module_name: rules.module_names.join(" / "),
            }));
        }

        // 优先扫描内存更大的主业务进程（避开小体量辅助/渲染子进程抢占扫描）。
        sources.sort_by_key(|a| std::cmp::Reverse(a.total_readable_bytes));
        Ok(sources)
    }
}

impl MemoryScanSource for LiveWin32ScanSource {
    fn pe_bytes(&self) -> Option<&[u8]> {
        self.module_pe_bytes.as_deref()
    }

    fn read_regions(&self) -> Result<Vec<MemoryRegionSlice>, KeyError> {
        let meta_regions = self.reader.query_readable_regions();
        let mut slices = Vec::new();
        for info in meta_regions {
            if info.region_size == 0 || info.region_size > self.max_region_bytes {
                continue;
            }
            if let Ok(bytes) = self.reader.read_memory(info.base_addr, info.region_size)
                && !bytes.is_empty()
            {
                slices.push(MemoryRegionSlice::new(info.base_addr, bytes));
            }
        }
        Ok(slices)
    }
}

/// 内存只读扫描返回结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryScanOutcome {
    /// 已通过强制逐库 `HMAC-SHA512` 校验的 `KeySet`。
    pub key_set: KeySet,
    /// 可选 `PE` 特征分析摘要（当提供了 `PE` 字节时）。
    pub pe_summary: Option<PeScanSummary>,
    /// 本次扫描提取并去重后的候选密钥数量。
    pub candidates_tested: usize,
}

/// 执行内存候选提取、首页 `PBKDF2`/`HMAC-SHA512` 筛选与强制逐库文件验真闸门。
pub fn scan_with_source(
    source: &dyn MemoryScanSource,
    rules: &ScanRuleSet,
    db_storage_dir: &Path,
    preferred_sample_db: Option<&str>,
    target_dbs: &[String],
) -> Result<MemoryScanOutcome, KeyError> {
    let pe_summary = source
        .pe_bytes()
        .map(|bytes| inspect_pe_bytes(bytes, rules))
        .transpose()?;

    let (anchor_rel, anchor_path) = find_anchor_db(db_storage_dir, preferred_sample_db)?;
    let anchor_page0 = read_first_page(&anchor_path)?;
    let regions = source.read_regions()?;

    let candidates = extract_candidates_from_regions(&regions, rules);
    if candidates.is_empty() {
        return Err(KeyError::ScanNotFound {
            detail: format!("未从可读内存区域提取到任何候选密钥（锚点库 {anchor_rel}）"),
        });
    }

    let mut tested = 0_usize;
    let mut verified_keys = Vec::new();
    for raw_key in candidates {
        if tested >= rules.max_pbkdf2_candidates {
            break;
        }
        tested += 1;
        let candidate = KeyHex::from_bytes(raw_key);
        if verify_first_page(&candidate, &anchor_page0)? == KeyVerifyStatus::Verified {
            verified_keys.push(candidate);
            break;
        }
    }

    let Some(master_key) = verified_keys.into_iter().next() else {
        return Err(KeyError::ScanNotFound {
            detail: format!(
                "已检测 {tested} 个内存候选，但均未通过锚点库 {anchor_rel} 的首页 HMAC-SHA512 校验"
            ),
        });
    };

    let mut key_set = KeySet::with_master_key(master_key);
    populate_per_db_overrides_if_needed(
        &mut key_set,
        &regions,
        rules,
        db_storage_dir,
        target_dbs,
    )?;

    verify_keyset_against_db_storage(&key_set, db_storage_dir, preferred_sample_db, target_dbs)?;

    Ok(MemoryScanOutcome {
        key_set,
        pe_summary,
        candidates_tested: tested,
    })
}

fn populate_per_db_overrides_if_needed(
    key_set: &mut KeySet,
    regions: &[MemoryRegionSlice],
    rules: &ScanRuleSet,
    db_storage_dir: &Path,
    target_dbs: &[String],
) -> Result<(), KeyError> {
    if target_dbs.is_empty() {
        return Ok(());
    }
    let discovered = discover_db_files(db_storage_dir)?;
    let mut missing_targets = Vec::new();

    for target in target_dbs {
        let Some((rel, path)) = discovered.iter().find(|(rel, _)| {
            *rel == memotrace_core_crypto::normalize_rel_path(target)
                || rel.rsplit('/').next()
                    == Some(memotrace_core_crypto::normalize_rel_path(target).as_str())
        }) else {
            continue;
        };
        let page0 = read_first_page(path)?;
        if let Some(master) = key_set.master_key.as_ref()
            && verify_first_page(master, &page0)? == KeyVerifyStatus::Verified
        {
            continue;
        }
        missing_targets.push((rel.clone(), page0));
    }

    if missing_targets.is_empty() {
        return Ok(());
    }

    let candidates = extract_candidates_from_regions(regions, rules);
    for (rel, page0) in missing_targets {
        for raw_key in candidates.iter().take(rules.max_pbkdf2_candidates) {
            let candidate = KeyHex::from_bytes(*raw_key);
            if verify_first_page(&candidate, &page0)? == KeyVerifyStatus::Verified {
                key_set.insert_db_key(&rel, candidate);
                break;
            }
        }
    }
    Ok(())
}

fn read_first_page(db_path: &Path) -> Result<[u8; SQLCIPHER4_PAGE_SIZE], KeyError> {
    use std::io::Read;

    let mut file = fs::File::open(db_path)
        .map_err(|err| KeyError::io(format!("只读打开数据库首页失败: {}", db_path.display()), &err))?;
    let mut buf = [0_u8; SQLCIPHER4_PAGE_SIZE];
    let mut total = 0_usize;
    while total < SQLCIPHER4_PAGE_SIZE {
        let n = file
            .read(&mut buf[total..])
            .map_err(|err| KeyError::io(format!("读取数据库首页失败: {}", db_path.display()), &err))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    memotrace_core_crypto::validate_first_page_len(total)?;
    Ok(buf)
}

fn extract_candidates_from_regions(
    regions: &[MemoryRegionSlice],
    rules: &ScanRuleSet,
) -> Vec<[u8; MASTER_KEY_BYTES]> {
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();

    let valid_regions: Vec<&[u8]> = regions
        .iter()
        .map(|r| r.bytes.as_slice())
        .filter(|b| !b.is_empty() && b.len() <= rules.max_region_bytes)
        .collect();

    // 1. 优先跨全部区域按显式内存标记规则提取高置信候选密钥。
    for bytes in &valid_regions {
        for marker_rule in &rules.memory_markers {
            extract_marker_candidates(bytes, marker_rule, &mut seen, &mut candidates);
        }
    }

    // 2. 其次提取独立 64 位 ASCII 十六进制密钥串。
    if rules.scan_ascii_hex {
        for bytes in &valid_regions {
            extract_ascii_hex_candidates(bytes, &mut seen, &mut candidates);
        }
    }

    // 3. 最后执行对齐高熵 32 字节原始密钥滑窗扫描。
    if rules.scan_aligned_raw_windows {
        let step = rules.raw_window_step.max(1);
        for bytes in &valid_regions {
            extract_aligned_raw_candidates(
                bytes,
                step,
                rules.min_unique_bytes,
                &mut seen,
                &mut candidates,
            );
        }
    }

    candidates
}

fn push_candidate(
    raw: [u8; MASTER_KEY_BYTES],
    seen: &mut HashSet<[u8; MASTER_KEY_BYTES]>,
    out: &mut Vec<[u8; MASTER_KEY_BYTES]>,
) {
    if seen.insert(raw) {
        out.push(raw);
    }
}

fn extract_marker_candidates(
    bytes: &[u8],
    rule: &MemoryMarkerRule,
    seen: &mut HashSet<[u8; MASTER_KEY_BYTES]>,
    out: &mut Vec<[u8; MASTER_KEY_BYTES]>,
) {
    if rule.marker.is_empty() || bytes.len() < rule.marker.len() {
        return;
    }
    let need_len = match rule.encoding {
        CandidateKeyEncoding::Raw32 => MASTER_KEY_BYTES,
        CandidateKeyEncoding::AsciiHex64 => MASTER_KEY_BYTES * 2,
    };

    for idx in 0..=bytes.len() - rule.marker.len() {
        if &bytes[idx..idx + rule.marker.len()] != rule.marker.as_slice() {
            continue;
        }
        let Ok(target_isize) = isize::try_from(idx).map(|base| base + rule.key_offset) else {
            continue;
        };
        let Ok(start) = usize::try_from(target_isize) else {
            continue;
        };
        let Some(end) = start.checked_add(need_len) else {
            continue;
        };
        if end > bytes.len() {
            continue;
        }

        match rule.encoding {
            CandidateKeyEncoding::Raw32 => {
                if let Ok(raw) = <[u8; MASTER_KEY_BYTES]>::try_from(&bytes[start..end]) {
                    push_candidate(raw, seen, out);
                }
            }
            CandidateKeyEncoding::AsciiHex64 => {
                if let Ok(hex_str) = core::str::from_utf8(&bytes[start..end])
                    && let Ok(parsed) = KeyHex::from_hex(hex_str)
                {
                    push_candidate(*parsed.as_bytes(), seen, out);
                }
            }
        }
    }
}

fn extract_ascii_hex_candidates(
    bytes: &[u8],
    seen: &mut HashSet<[u8; MASTER_KEY_BYTES]>,
    out: &mut Vec<[u8; MASTER_KEY_BYTES]>,
) {
    let hex_len = MASTER_KEY_BYTES * 2;
    let mut run_start: Option<usize> = None;

    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_hexdigit() {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take()
            && idx - start == hex_len
            && let Ok(hex_str) = core::str::from_utf8(&bytes[start..idx])
            && let Ok(parsed) = KeyHex::from_hex(hex_str)
        {
            push_candidate(*parsed.as_bytes(), seen, out);
        }
    }

    if let Some(start) = run_start
        && bytes.len() - start == hex_len
        && let Ok(hex_str) = core::str::from_utf8(&bytes[start..])
        && let Ok(parsed) = KeyHex::from_hex(hex_str)
    {
        push_candidate(*parsed.as_bytes(), seen, out);
    }
}

fn extract_aligned_raw_candidates(
    bytes: &[u8],
    step: usize,
    min_unique_bytes: usize,
    seen: &mut HashSet<[u8; MASTER_KEY_BYTES]>,
    out: &mut Vec<[u8; MASTER_KEY_BYTES]>,
) {
    if bytes.len() < MASTER_KEY_BYTES {
        return;
    }
    let mut offset = 0_usize;
    while offset + MASTER_KEY_BYTES <= bytes.len() {
        let window = &bytes[offset..offset + MASTER_KEY_BYTES];
        if has_sufficient_byte_diversity(window, min_unique_bytes)
            && let Ok(raw) = <[u8; MASTER_KEY_BYTES]>::try_from(window)
        {
            push_candidate(raw, seen, out);
        }
        offset = offset.saturating_add(step);
    }
}

fn has_sufficient_byte_diversity(window: &[u8], min_unique_bytes: usize) -> bool {
    let mut seen = [0_u64; 4];
    let mut unique = 0_usize;
    for &b in window {
        let bucket = usize::from(b >> 6);
        let bit = 1_u64 << (b & 63);
        if (seen[bucket] & bit) == 0 {
            seen[bucket] |= bit;
            unique += 1;
            if unique >= min_unique_bytes {
                return true;
            }
        }
    }
    false
}

/// 基于 Windows 最小只读权限（`0x0410`）的微信进程内存密钥扫描提供器。
#[derive(Debug, Clone, Default)]
pub struct ReadOnlyMemoryScanner {
    rules: ScanRuleSet,
}

impl ReadOnlyMemoryScanner {
    /// 使用默认微信 4.x 特征规则构建只读内存扫描器。
    #[must_use]
    pub fn new() -> Self {
        Self {
            rules: ScanRuleSet::default_wechat4(),
        }
    }

    /// 使用自定义特征规则集构建只读内存扫描器。
    #[must_use]
    pub const fn with_rules(rules: ScanRuleSet) -> Self {
        Self { rules }
    }

    /// 返回当前特征规则集引用。
    #[must_use]
    pub const fn rules(&self) -> &ScanRuleSet {
        &self.rules
    }
}

impl KeyProvider for ReadOnlyMemoryScanner {
    fn provider_id(&self) -> &'static str {
        "readonly-memory-scanner"
    }

    fn acquire_verified_keyset(&self, request: &KeyRequest) -> Result<KeySet, KeyError> {
        let sources = LiveWin32ScanSource::attach_all(&self.rules)?;
        let mut last_err = None;
        for source in sources {
            match scan_with_source(
                &source,
                &self.rules,
                request.effective_db_storage_dir(),
                request.preferred_sample_db(),
                &request.target_dbs,
            ) {
                Ok(outcome) => return Ok(outcome.key_set),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| KeyError::ScanNotFound {
            detail: "未在任何已加载目标模块的进程中定位到可通过首页校验的密钥".to_owned(),
        }))
    }
}
