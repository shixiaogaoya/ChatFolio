//! `goblin` PE 静态特征规则扫描与最小权限只读进程内存密钥提取器。

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use goblin::pe::PE;
use memotrace_core_crypto::{
    KeyHex, KeySet, KeyVerifyStatus, MASTER_KEY_BYTES, SALT_SIZE, SQLCIPHER4_PAGE_SIZE,
    normalize_rel_path, verify_first_page,
};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::KeyError;
use crate::model::{KeyProvider, KeyRequest};
use crate::verify::{discover_db_files, find_anchor_db, verify_keyset_against_db_storage};
use crate::win32_ffi::{
    ProcessMemoryReader, enumerate_processes_by_name, find_module_in_process,
};

const DEFAULT_MAX_REGION_BYTES: usize = 256 * 1024 * 1024;
const DEFAULT_SCAN_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_PBKDF2_CANDIDATES: usize = 128;
const DEFAULT_CONFIG_CIPHER_MISMATCH_PBKDF2_CAP: usize = 32;
const DEFAULT_MIN_UNIQUE_BYTES: usize = 12;
const WINDOWS_MIN_USER_ADDR: usize = 0x10000;
const WINDOWS_MAX_USER_ADDR: usize = 0x0000_8000_0000_0000;
const CONFIG_ANCHOR_PE_RULE_NAME: &str = "wcdb_config_cipher_anchor";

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

/// 微信 `4.1.10+` / `4.2` `WCDB Config.Cipher` 对象链只读提取规则。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCipherRule {
    /// 规则名称。
    pub name: String,
    /// 适用最低客户端版本提示（可选元数据）。
    pub min_version: Option<String>,
    /// 适用最高客户端版本提示（可选元数据）。
    pub max_version: Option<String>,
    /// `WCDB` 配置名锚点字符串（默认 `"com.Tencent.WCDB.Config.Cipher"`）。
    pub anchor_string: Vec<u8>,
    /// 从 `(addr, len)` 串视图字段起始处向前回退到节点基址的偏移（默认 `0x10`）。
    pub node_back_offset: usize,
    /// 节点内保存 `Config` 对象指针的偏移（默认 `0x28`）。
    pub config_ptr_offset: usize,
    /// `Config` 对象内保存数据缓冲描述结构的偏移（默认 `0x88`）。
    pub blob_object_offset: usize,
    /// 数据缓冲描述结构内 `data_ptr` 字段偏移（默认 `0x08`）。
    pub blob_ptr_offset: usize,
    /// 数据缓冲描述结构内 `data_len` 字段偏移（默认 `0x10`）。
    pub blob_len_offset: usize,
    /// 允许读取的密文缓冲最大字节数（默认 `1024`）。
    pub max_blob_len: usize,
    /// 依次尝试的循环 `XOR` 掩码列表；空切片表示无混淆明文兜底。
    pub xor_masks: Vec<Vec<u8>>,
}

impl ConfigCipherRule {
    /// 构建微信 PC `4.1.10+` / `4.2` 默认 `Config.Cipher` 对象链规则。
    #[must_use]
    pub fn default_wechat42() -> Self {
        Self {
            name: "wcdb-config-cipher-4.1.10+".to_owned(),
            min_version: Some("4.1.10".to_owned()),
            max_version: Some("4.2.x".to_owned()),
            anchor_string: b"com.Tencent.WCDB.Config.Cipher".to_vec(),
            node_back_offset: 0x10,
            config_ptr_offset: 0x28,
            blob_object_offset: 0x88,
            blob_ptr_offset: 0x08,
            blob_len_offset: 0x10,
            max_blob_len: 1024,
            xor_masks: vec![
                vec![
                    0xd2, 0xc7, 0x44, 0x24, 0x58, 0x02, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24,
                    0x50, 0x48, 0x8b, 0x45, 0x00, 0x48, 0x84, 0x4c, 0x24, 0x48, 0x48, 0x89, 0x44,
                    0x25, 0x40, 0x48, 0x58, 0x4c, 0x24,
                ],
                Vec::new(),
            ],
        }
    }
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
    /// 微信 `4.1.10+` / `4.2` `Config.Cipher` 对象链规则表。
    pub config_cipher_rules: Vec<ConfigCipherRule>,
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
    /// 构建微信 PC 4.x 默认特征规则集（优先 `Config.Cipher` 对象链，未命中回退传统扫描）。
    #[must_use]
    pub fn default_wechat4() -> Self {
        Self {
            process_names: vec!["Weixin.exe".to_owned()],
            module_names: vec!["Weixin.dll".to_owned()],
            pe_rules: vec![
                PeFeatureRule {
                    name: "sqlcipher_pragma_key_literal".to_owned(),
                    section_name: Some(".rdata".to_owned()),
                    pattern: b"PRAGMA key".iter().copied().map(Some).collect(),
                },
                PeFeatureRule {
                    name: CONFIG_ANCHOR_PE_RULE_NAME.to_owned(),
                    section_name: Some(".rdata".to_owned()),
                    pattern: b"com.Tencent.WCDB.Config.Cipher"
                        .iter()
                        .copied()
                        .map(Some)
                        .collect(),
                },
            ],
            config_cipher_rules: vec![ConfigCipherRule::default_wechat42()],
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

    /// 返回关联模块在目标进程中的加载基址（可选，用于 `RVA` 快速定位）。
    fn module_base_addr(&self) -> Option<usize> {
        None
    }

    /// 按绝对地址只读读取精确字节长度（用于 `Config.Cipher` 对象链指针解引用）。
    fn read_at(&self, _addr: usize, _len: usize) -> Option<Zeroizing<Vec<u8>>> {
        None
    }

    /// 读取全部可读候选内存区域。
    fn read_regions(&self) -> Result<Vec<MemoryRegionSlice>, KeyError>;

    /// 流式分块遍历可读内存区域；当 `visitor(chunk_base_addr, chunk_bytes)` 返回 `false` 时提前终止。
    fn visit_region_chunks(
        &self,
        max_region_bytes: usize,
        chunk_size: usize,
        overlap: usize,
        visitor: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<(), KeyError> {
        let regions = self.read_regions()?;
        visit_slices_in_chunks(&regions, max_region_bytes, chunk_size, overlap, visitor);
        Ok(())
    }
}

fn visit_slices_in_chunks(
    regions: &[MemoryRegionSlice],
    max_region_bytes: usize,
    chunk_size: usize,
    overlap: usize,
    visitor: &mut dyn FnMut(usize, &[u8]) -> bool,
) {
    let step = chunk_size.max(1);
    for region in regions {
        let bytes = region.bytes.as_slice();
        if bytes.is_empty() || bytes.len() > max_region_bytes {
            continue;
        }
        let mut offset = 0_usize;
        while offset < bytes.len() {
            let start = if offset == 0 {
                0
            } else {
                offset.saturating_sub(overlap)
            };
            let end = offset.saturating_add(step).min(bytes.len());
            if !visitor(region.base_addr.saturating_add(start), &bytes[start..end]) {
                return;
            }
            offset = end;
        }
    }
}

/// 可注入测试用 `PE` 字节与合成内存切片的内存扫描源。
#[derive(Debug, Default, Clone)]
pub struct InMemoryScanSource {
    pe_bytes: Option<Vec<u8>>,
    module_base_addr: Option<usize>,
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

    /// 设置主模块基址（用于验证 `PE RVA` 快速定位）。
    #[must_use]
    pub const fn with_module_base_addr(mut self, base_addr: usize) -> Self {
        self.module_base_addr = Some(base_addr);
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

    fn module_base_addr(&self) -> Option<usize> {
        self.module_base_addr
    }

    fn read_at(&self, addr: usize, len: usize) -> Option<Zeroizing<Vec<u8>>> {
        if len == 0 {
            return Some(Zeroizing::new(Vec::new()));
        }
        for region in &self.regions {
            if addr < region.base_addr {
                continue;
            }
            let offset = addr - region.base_addr;
            if let Some(end) = offset.checked_add(len)
                && end <= region.bytes.len()
            {
                return Some(Zeroizing::new(region.bytes[offset..end].to_vec()));
            }
        }
        None
    }

    fn read_regions(&self) -> Result<Vec<MemoryRegionSlice>, KeyError> {
        Ok(self.regions.clone())
    }

    fn visit_region_chunks(
        &self,
        max_region_bytes: usize,
        chunk_size: usize,
        overlap: usize,
        visitor: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<(), KeyError> {
        visit_slices_in_chunks(&self.regions, max_region_bytes, chunk_size, overlap, visitor);
        Ok(())
    }
}

/// 基于真实 Windows 只读进程句柄（`0x0410`）的内存扫描源。
struct LiveWin32ScanSource {
    reader: ProcessMemoryReader,
    module_base_addr: usize,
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
                module_base_addr: region.base_addr,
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

    fn module_base_addr(&self) -> Option<usize> {
        Some(self.module_base_addr)
    }

    fn read_at(&self, addr: usize, len: usize) -> Option<Zeroizing<Vec<u8>>> {
        if len == 0 {
            return Some(Zeroizing::new(Vec::new()));
        }
        let bytes = Zeroizing::new(self.reader.read_memory(addr, len).ok()?);
        if bytes.len() == len {
            Some(bytes)
        } else {
            None
        }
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

    fn visit_region_chunks(
        &self,
        max_region_bytes: usize,
        chunk_size: usize,
        overlap: usize,
        visitor: &mut dyn FnMut(usize, &[u8]) -> bool,
    ) -> Result<(), KeyError> {
        let meta_regions = self.reader.query_readable_regions();
        let effective_max = self.max_region_bytes.min(max_region_bytes);
        let step = chunk_size.max(1);

        for info in meta_regions {
            if info.region_size == 0 || info.region_size > effective_max {
                continue;
            }
            let mut offset = 0_usize;
            let mut tail = Zeroizing::new(Vec::new());
            let mut tail_base = info.base_addr;

            while offset < info.region_size {
                let current_size = (info.region_size - offset).min(step);
                let chunk_addr = info.base_addr.saturating_add(offset);
                let Ok(chunk) = self
                    .reader
                    .read_memory(chunk_addr, current_size)
                    .map(Zeroizing::new)
                else {
                    tail.clear();
                    offset = offset.saturating_add(current_size);
                    tail_base = info.base_addr.saturating_add(offset);
                    continue;
                };
                if chunk.is_empty() {
                    tail.clear();
                    offset = offset.saturating_add(current_size);
                    tail_base = info.base_addr.saturating_add(offset);
                    continue;
                }

                let data_base = if tail.is_empty() {
                    chunk_addr
                } else {
                    tail_base
                };
                let mut combined = Zeroizing::new(Vec::with_capacity(tail.len() + chunk.len()));
                combined.extend_from_slice(&tail);
                combined.extend_from_slice(&chunk);
                drop(chunk);

                if !visitor(data_base, &combined) {
                    return Ok(());
                }

                if overlap > 0 {
                    let keep = overlap.min(combined.len());
                    let keep_start = combined.len() - keep;
                    tail = Zeroizing::new(combined[keep_start..].to_vec());
                    tail_base = data_base.saturating_add(keep_start);
                } else {
                    tail.clear();
                    tail_base = info.base_addr.saturating_add(offset + current_size);
                }
                offset = offset.saturating_add(current_size);
            }
        }
        Ok(())
    }
}

/// 只读内存扫描运行阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanPhase {
    /// 加载目标数据库首页与规则预处理。
    Preparing,
    /// `Config.Cipher` 对象链扫描（`raw_enc_key` 直解）。
    ConfigCipher,
    /// 传统候选零 `PBKDF2` 快速校验路径。
    LegacyRawFastPath,
    /// 传统候选 `PBKDF2-HMAC-SHA512` 回退路径。
    LegacyPbkdf2Fallback,
    /// 最终逐库 `HMAC-SHA512` 验真闸门。
    FinalVerify,
}

impl ScanPhase {
    /// 返回稳定机器可读阶段标识。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::ConfigCipher => "config_cipher",
            Self::LegacyRawFastPath => "legacy_raw_fast",
            Self::LegacyPbkdf2Fallback => "legacy_pbkdf2",
            Self::FinalVerify => "final_verify",
        }
    }
}

/// 内存只读扫描实时阶段进度快照（不包含任何明文密钥或个人路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    /// 当前阶段。
    pub phase: ScanPhase,
    /// 累计已检测候选验证次数。
    pub candidates_tested: usize,
    /// 当前或 `PBKDF2` 阶段预算上限（可选）。
    pub candidates_budget: Option<usize>,
    /// 当前已匹配的必选数据库数。
    pub matched_dbs: usize,
    /// 必选数据库总数。
    pub total_dbs: usize,
    /// 面向 UI 展示的阶段说明。
    pub message: String,
}

/// 只读扫描协作式取消与进度回调控制句柄。
#[derive(Default)]
pub struct ScanControl<'a> {
    /// 协作式取消标志；一旦置为 `true`，扫描器立即短路并返回 `SCAN_CANCELLED`。
    pub cancel_flag: Option<&'a AtomicBool>,
    /// 可选阶段进度回调。
    pub on_progress: Option<&'a dyn Fn(ScanProgress)>,
}

impl<'a> ScanControl<'a> {
    /// 创建无取消标志、无回调的默认控制句柄。
    #[must_use]
    pub const fn noop() -> Self {
        Self {
            cancel_flag: None,
            on_progress: None,
        }
    }

    /// 绑定取消标志与进度回调创建控制句柄。
    #[must_use]
    pub const fn with_cancel_and_progress(
        cancel_flag: Option<&'a AtomicBool>,
        on_progress: Option<&'a dyn Fn(ScanProgress)>,
    ) -> Self {
        Self {
            cancel_flag,
            on_progress,
        }
    }

    /// 检查是否收到协作式取消请求。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// 上报当前扫描进度（若已绑定回调）。
    pub fn report(&self, progress: ScanProgress) {
        if let Some(cb) = self.on_progress {
            cb(progress);
        }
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

struct DbProbeTarget {
    rel_path: String,
    salt: [u8; SALT_SIZE],
    page0: [u8; SQLCIPHER4_PAGE_SIZE],
    required: bool,
    matched: Option<KeyHex>,
    covered_by_master: bool,
}

impl DbProbeTarget {
    const fn is_covered(&self) -> bool {
        self.matched.is_some() || self.covered_by_master
    }
}

fn count_matched_required_dbs(targets: &[DbProbeTarget]) -> (usize, usize) {
    let mut matched = 0_usize;
    let mut total = 0_usize;
    for target in targets {
        if target.required {
            total += 1;
            if target.is_covered() {
                matched += 1;
            }
        }
    }
    (matched, total)
}

fn emit_phase_progress(
    control: &ScanControl<'_>,
    phase: ScanPhase,
    tested: usize,
    budget: Option<usize>,
    targets: &[DbProbeTarget],
    message: impl Into<String>,
) {
    let (matched_dbs, total_dbs) = count_matched_required_dbs(targets);
    control.report(ScanProgress {
        phase,
        candidates_tested: tested,
        candidates_budget: budget,
        matched_dbs,
        total_dbs,
        message: message.into(),
    });
}

fn check_cancelled(control: &ScanControl<'_>, tested: usize) -> Result<(), KeyError> {
    if control.is_cancelled() {
        return Err(KeyError::ScanCancelled { tested });
    }
    Ok(())
}

/// 执行内存候选提取、首页 `PBKDF2`/`HMAC-SHA512` 筛选与强制逐库文件验真闸门。
pub fn scan_with_source(
    source: &dyn MemoryScanSource,
    rules: &ScanRuleSet,
    db_storage_dir: &Path,
    preferred_sample_db: Option<&str>,
    target_dbs: &[String],
) -> Result<MemoryScanOutcome, KeyError> {
    scan_with_source_controlled(
        source,
        rules,
        db_storage_dir,
        preferred_sample_db,
        target_dbs,
        &ScanControl::noop(),
    )
}

/// 带协作式中止与阶段进度回调的内存只读扫描入口。
pub fn scan_with_source_controlled(
    source: &dyn MemoryScanSource,
    rules: &ScanRuleSet,
    db_storage_dir: &Path,
    preferred_sample_db: Option<&str>,
    target_dbs: &[String],
    control: &ScanControl<'_>,
) -> Result<MemoryScanOutcome, KeyError> {
    check_cancelled(control, 0)?;

    let pe_summary = source
        .pe_bytes()
        .map(|bytes| inspect_pe_bytes(bytes, rules))
        .transpose()?;

    let (anchor_rel, anchor_path) = find_anchor_db(db_storage_dir, preferred_sample_db)?;
    let anchor_page0 = read_first_page(&anchor_path)?;
    let has_explicit_sample = preferred_sample_db.is_some_and(|s| !s.trim().is_empty());
    let mut targets =
        build_db_probe_targets(db_storage_dir, &anchor_rel, has_explicit_sample, target_dbs)?;

    let mut tested = 0_usize;
    emit_phase_progress(
        control,
        ScanPhase::Preparing,
        tested,
        None,
        &targets,
        format!(
            "已加载 {} 个目标数据库首页（锚点库 {anchor_rel}），准备启动只读扫描...",
            count_matched_required_dbs(&targets).1
        ),
    );
    check_cancelled(control, tested)?;

    // 阶段 1：优先走微信 4.1.10+ / 4.2 Config.Cipher 对象链只读扫描（raw_enc_key）。
    let mut config_blobs_found = 0_usize;
    if !rules.config_cipher_rules.is_empty() {
        emit_phase_progress(
            control,
            ScanPhase::ConfigCipher,
            tested,
            None,
            &targets,
            "正在扫描微信 4.1.10+/4.2 Config.Cipher 对象链（零 PBKDF2）...",
        );
        config_blobs_found = scan_config_cipher_rules(
            source,
            pe_summary.as_ref(),
            rules,
            &mut targets,
            &mut tested,
            control,
        )?;
    }

    let mut key_set = KeySet::new();
    for target in &targets {
        if let Some(key) = target.matched.as_ref() {
            key_set.insert_db_key(&target.rel_path, key.clone());
        }
    }

    let all_required_covered = targets.iter().all(|t| !t.required || t.is_covered());

    // 阶段 2：若阶段 1 未覆盖全部必选库（或为旧版 4.0.x–4.1.9 内存形态），回退传统流式扫描。
    if !all_required_covered {
        let mut legacy_ctx = LegacyFallbackContext {
            source,
            rules,
            anchor_rel: &anchor_rel,
            anchor_page0: &anchor_page0,
            config_blobs_found,
            control,
            targets: &mut targets,
            key_set: &mut key_set,
            tested: &mut tested,
        };
        run_legacy_fallback_scan(&mut legacy_ctx)?;
    }

    if key_set.master_key.is_none() && key_set.db_keys.is_empty() {
        let detail = if config_blobs_found > 0 {
            format!(
                "已从运行中的微信进程解析到 {config_blobs_found} 个 Config.Cipher 密钥对象，但均不匹配当前所选账号（已检测 {tested} 次候选，请确认微信当前登录的正是所选账号）"
            )
        } else {
            format!("已检测 {tested} 个内存候选，但均未通过锚点库 {anchor_rel} 的首页 HMAC-SHA512 校验")
        };
        return Err(KeyError::ScanNotFound { detail });
    }

    ensure_required_targets_covered(&targets, tested)?;
    check_cancelled(control, tested)?;

    emit_phase_progress(
        control,
        ScanPhase::FinalVerify,
        tested,
        None,
        &targets,
        "候选密钥已命中，正在执行最终逐库 HMAC-SHA512 验真...",
    );

    let has_explicit_targets = target_dbs.iter().any(|t| !t.trim().is_empty());
    let gate_targets: Vec<String> = if has_explicit_targets {
        target_dbs.to_vec()
    } else {
        targets
            .iter()
            .filter(|t| t.required)
            .map(|t| t.rel_path.clone())
            .collect()
    };
    verify_keyset_against_db_storage(&key_set, db_storage_dir, preferred_sample_db, &gate_targets)?;

    Ok(MemoryScanOutcome {
        key_set,
        pe_summary,
        candidates_tested: tested,
    })
}

struct LegacyFallbackContext<'a> {
    source: &'a dyn MemoryScanSource,
    rules: &'a ScanRuleSet,
    anchor_rel: &'a str,
    anchor_page0: &'a [u8; SQLCIPHER4_PAGE_SIZE],
    config_blobs_found: usize,
    control: &'a ScanControl<'a>,
    targets: &'a mut [DbProbeTarget],
    key_set: &'a mut KeySet,
    tested: &'a mut usize,
}

fn run_legacy_fallback_scan(ctx: &mut LegacyFallbackContext<'_>) -> Result<(), KeyError> {
    check_cancelled(ctx.control, *ctx.tested)?;
    emit_phase_progress(
        ctx.control,
        ScanPhase::LegacyRawFastPath,
        *ctx.tested,
        None,
        ctx.targets,
        "正在提取传统内存候选并执行零 PBKDF2 快速校验...",
    );

    let fallback = extract_legacy_candidates_streaming(ctx.source, ctx.rules, ctx.control, *ctx.tested)?;
    if fallback.is_empty() {
        if ctx.key_set.db_keys.is_empty() {
            return Err(KeyError::ScanNotFound {
                detail: format!("未从可读内存区域提取到任何候选密钥（锚点库 {}）", ctx.anchor_rel),
            });
        }
        return Ok(());
    }

    // 阶段 2a：先使用 RawEncKey 对未覆盖目标执行零 PBKDF2 极速验证。
    run_legacy_raw_fast_path(
        fallback.as_slice(),
        ctx.targets,
        ctx.key_set,
        ctx.tested,
        ctx.control,
    )?;

    if ctx.targets.iter().all(|t| !t.required || t.is_covered()) {
        return Ok(());
    }

    // 阶段 2b：传统 PBKDF2 回退（全库共享单次预算；已检测到 Config.Cipher 对象时进一步收敛上限）。
    let pbkdf2_budget = if ctx.config_blobs_found > 0 {
        ctx.rules
            .max_pbkdf2_candidates
            .min(DEFAULT_CONFIG_CIPHER_MISMATCH_PBKDF2_CAP)
    } else {
        ctx.rules.max_pbkdf2_candidates
    };
    let mut pbkdf2_remaining = pbkdf2_budget;

    emit_phase_progress(
        ctx.control,
        ScanPhase::LegacyPbkdf2Fallback,
        *ctx.tested,
        Some(pbkdf2_budget),
        ctx.targets,
        format!(
            "快速路径未完全命中，开始对锚点库 {} 执行 PBKDF2 回退校验（上限 {pbkdf2_budget} 次）...",
            ctx.anchor_rel
        ),
    );

    let anchor_already_matched = ctx
        .targets
        .iter()
        .any(|t| t.rel_path == ctx.anchor_rel && t.matched.is_some());

    if !anchor_already_matched {
        probe_anchor_with_pbkdf2(
            fallback.as_slice(),
            ctx,
            pbkdf2_budget,
            &mut pbkdf2_remaining,
        )?;
    }

    // 若全库仍零命中（锚点库在独立预算下均未通过），直接返回避免对其余 20+ 个分片重复跑 PBKDF2。
    if ctx.key_set.master_key.is_none() && ctx.key_set.db_keys.is_empty() {
        return Ok(());
    }

    populate_unmatched_targets_from_legacy(
        ctx.key_set,
        ctx.targets,
        fallback.as_slice(),
        &mut pbkdf2_remaining,
        pbkdf2_budget,
        ctx.tested,
        ctx.control,
    )
}

fn run_legacy_raw_fast_path(
    candidates: &[DecodedCandidate],
    targets: &mut [DbProbeTarget],
    key_set: &mut KeySet,
    tested: &mut usize,
    control: &ScanControl<'_>,
) -> Result<(), KeyError> {
    for (idx, cand) in candidates.iter().enumerate() {
        if idx.is_multiple_of(64) {
            check_cancelled(control, *tested)?;
        }
        if targets.iter().all(|t| !t.required || t.is_covered()) {
            break;
        }
        let raw_key = KeyHex::from_raw_enc_bytes(cand.raw_key);
        let mut matched_by_salt = false;
        if let Some(emb_salt) = cand.embedded_salt {
            for target in targets.iter_mut() {
                if target.is_covered() || target.salt != emb_salt {
                    continue;
                }
                *tested += 1;
                if verify_first_page(&raw_key, &target.page0)? == KeyVerifyStatus::Verified {
                    key_set.insert_db_key(&target.rel_path, raw_key.clone());
                    target.matched = Some(raw_key.clone());
                    matched_by_salt = true;
                }
            }
            if matched_by_salt {
                continue;
            }
        }
        for target in targets.iter_mut() {
            if target.is_covered() {
                continue;
            }
            *tested += 1;
            if verify_first_page(&raw_key, &target.page0)? == KeyVerifyStatus::Verified {
                key_set.insert_db_key(&target.rel_path, raw_key.clone());
                target.matched = Some(raw_key.clone());
            }
        }
    }
    Ok(())
}

fn probe_anchor_with_pbkdf2(
    candidates: &[DecodedCandidate],
    ctx: &mut LegacyFallbackContext<'_>,
    pbkdf2_budget: usize,
    pbkdf2_remaining: &mut usize,
) -> Result<(), KeyError> {
    let mut probed = 0_usize;
    for candidate_item in candidates {
        if *pbkdf2_remaining == 0 {
            break;
        }
        if candidate_item.embedded_salt.is_some() {
            continue;
        }
        check_cancelled(ctx.control, *ctx.tested)?;
        *pbkdf2_remaining -= 1;
        *ctx.tested += 1;
        probed += 1;
        if probed == 1 || probed.is_multiple_of(4) {
            emit_phase_progress(
                ctx.control,
                ScanPhase::LegacyPbkdf2Fallback,
                *ctx.tested,
                Some(pbkdf2_budget),
                ctx.targets,
                format!(
                    "正在使用 PBKDF2 校验锚点库 {}（{probed}/{pbkdf2_budget}）...",
                    ctx.anchor_rel
                ),
            );
        }
        let pass_candidate = KeyHex::from_passphrase_bytes(candidate_item.raw_key);
        if verify_first_page(&pass_candidate, ctx.anchor_page0)? == KeyVerifyStatus::Verified {
            let stored = KeyHex::from_bytes(candidate_item.raw_key);
            if let Some(anchor_target) = ctx
                .targets
                .iter_mut()
                .find(|t| t.rel_path == ctx.anchor_rel)
            {
                anchor_target.covered_by_master = true;
            }
            ctx.key_set.master_key = Some(stored);
            break;
        }
    }
    Ok(())
}

fn ensure_required_targets_covered(
    targets: &[DbProbeTarget],
    tested: usize,
) -> Result<(), KeyError> {
    let missing: Vec<&str> = targets
        .iter()
        .filter(|t| t.required && !t.is_covered())
        .map(|t| t.rel_path.as_str())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(KeyError::ScanNotFound {
        detail: format!(
            "已检测 {tested} 个内存候选，仍有 {} 个必选数据库未命中可通过首页 HMAC-SHA512 校验的密钥：{}",
            missing.len(),
            missing.join(", ")
        ),
    })
}

fn build_db_probe_targets(
    db_storage_dir: &Path,
    anchor_rel: &str,
    has_explicit_sample: bool,
    target_dbs: &[String],
) -> Result<Vec<DbProbeTarget>, KeyError> {
    let discovered = discover_db_files(db_storage_dir)?;
    let normalized_targets: Vec<String> = target_dbs
        .iter()
        .map(|t| normalize_rel_path(t))
        .filter(|t| !t.is_empty())
        .collect();

    for target in &normalized_targets {
        let exists = discovered.iter().any(|(rel, _)| {
            *rel == *target
                || (!target.contains('/') && rel.rsplit('/').next() == Some(target.as_str()))
        });
        if !exists {
            return Err(KeyError::TargetDbNotFound {
                rel_path: target.clone(),
            });
        }
    }

    let mut targets = Vec::with_capacity(discovered.len());
    for (rel, path) in discovered {
        let is_explicit = normalized_targets.iter().any(|target| {
            rel == *target
                || (!target.contains('/') && rel.rsplit('/').next() == Some(target.as_str()))
        });
        let required = if normalized_targets.is_empty() {
            true
        } else {
            is_explicit || (has_explicit_sample && rel == anchor_rel)
        };

        let page0 = match read_first_page(&path) {
            Ok(p) => p,
            Err(err) => {
                if required {
                    return Err(err);
                }
                continue;
            }
        };
        let mut salt = [0_u8; SALT_SIZE];
        salt.copy_from_slice(&page0[..SALT_SIZE]);
        targets.push(DbProbeTarget {
            rel_path: rel,
            salt,
            page0,
            required,
            matched: None,
            covered_by_master: false,
        });
    }
    Ok(targets)
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct DecodedCandidate {
    raw_key: [u8; MASTER_KEY_BYTES],
    embedded_salt: Option<[u8; SALT_SIZE]>,
}

impl DecodedCandidate {
    fn from_slice(slice: &[u8], embedded_salt: Option<[u8; SALT_SIZE]>) -> Option<Self> {
        if slice.len() != MASTER_KEY_BYTES {
            return None;
        }
        let mut raw_key = [0_u8; MASTER_KEY_BYTES];
        raw_key.copy_from_slice(slice);
        Some(Self {
            raw_key,
            embedded_salt,
        })
    }

    fn dedup_digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.raw_key);
        if let Some(salt) = self.embedded_salt.as_ref() {
            hasher.update([1_u8]);
            hasher.update(salt);
        } else {
            hasher.update([0_u8]);
        }
        hasher.finalize().into()
    }
}

fn scan_config_cipher_rules(
    source: &dyn MemoryScanSource,
    pe_summary: Option<&PeScanSummary>,
    rules: &ScanRuleSet,
    targets: &mut [DbProbeTarget],
    tested: &mut usize,
    control: &ScanControl<'_>,
) -> Result<usize, KeyError> {
    if targets.is_empty() {
        return Ok(0);
    }
    let mut seen_digests: HashSet<[u8; 32]> = HashSet::new();
    let mut blobs_found = 0_usize;

    for rule in &rules.config_cipher_rules {
        check_cancelled(control, *tested)?;
        if targets.iter().all(|t| !t.required || t.is_covered())
            && targets.iter().all(|t| t.matched.is_some())
        {
            break;
        }
        blobs_found += scan_single_config_cipher_rule(
            source,
            pe_summary,
            rules,
            rule,
            targets,
            tested,
            control,
            &mut seen_digests,
        )?;
    }

    Ok(blobs_found)
}

#[allow(clippy::too_many_arguments)]
fn scan_single_config_cipher_rule(
    source: &dyn MemoryScanSource,
    pe_summary: Option<&PeScanSummary>,
    rules: &ScanRuleSet,
    rule: &ConfigCipherRule,
    targets: &mut [DbProbeTarget],
    tested: &mut usize,
    control: &ScanControl<'_>,
    seen_digests: &mut HashSet<[u8; 32]>,
) -> Result<usize, KeyError> {
    if rule.anchor_string.is_empty() {
        return Ok(0);
    }
    let anchor_addrs = locate_rule_anchor_addrs(source, pe_summary, rules, rule, control, *tested)?;
    if anchor_addrs.is_empty() {
        return Ok(0);
    }
    let pair_patterns = build_anchor_pair_patterns(&anchor_addrs, rule.anchor_string.len());
    if pair_patterns.is_empty() {
        return Ok(0);
    }

    let mut seen_config_ptrs: HashSet<usize> = HashSet::new();
    let mut scan_err: Option<KeyError> = None;
    let mut blobs_found = 0_usize;

    source.visit_region_chunks(
        rules.max_region_bytes,
        DEFAULT_SCAN_CHUNK_BYTES,
        0x80,
        &mut |chunk_base, chunk_bytes| {
            if control.is_cancelled() {
                scan_err = Some(KeyError::ScanCancelled { tested: *tested });
                return false;
            }
            if targets.iter().all(|t| t.matched.is_some()) {
                return false;
            }
            for qaddr in find_16byte_patterns(chunk_base, chunk_bytes, &pair_patterns) {
                if control.is_cancelled() {
                    scan_err = Some(KeyError::ScanCancelled { tested: *tested });
                    return false;
                }
                let Some(blob) = read_config_cipher_blob(
                    source,
                    rule,
                    qaddr,
                    &anchor_addrs,
                    &mut seen_config_ptrs,
                ) else {
                    continue;
                };
                blobs_found += 1;

                let mut should_continue = true;
                visit_config_blob_candidates(&blob, rule, rules.min_unique_bytes, &mut |cand| {
                    if control.is_cancelled() {
                        scan_err = Some(KeyError::ScanCancelled { tested: *tested });
                        should_continue = false;
                        return false;
                    }
                    if !seen_digests.insert(cand.dedup_digest()) {
                        return true;
                    }
                    if let Err(err) = verify_raw_candidate_against_targets(&cand, targets, tested) {
                        scan_err = Some(err);
                        should_continue = false;
                        return false;
                    }
                    if targets.iter().all(|t| t.matched.is_some()) {
                        should_continue = false;
                        return false;
                    }
                    true
                });
                if !should_continue {
                    return false;
                }
            }
            true
        },
    )?;

    if let Some(err) = scan_err {
        return Err(err);
    }
    Ok(blobs_found)
}

fn build_anchor_pair_patterns(anchor_addrs: &HashSet<usize>, anchor_len: usize) -> Vec<[u8; 16]> {
    let Some(anchor_len_u64) = u64::try_from(anchor_len).ok() else {
        return Vec::new();
    };
    let mut pair_patterns = Vec::with_capacity(anchor_addrs.len());
    for &addr in anchor_addrs {
        if let Ok(addr_u64) = u64::try_from(addr) {
            let mut pat = [0_u8; 16];
            pat[..8].copy_from_slice(&addr_u64.to_le_bytes());
            pat[8..16].copy_from_slice(&anchor_len_u64.to_le_bytes());
            pair_patterns.push(pat);
        }
    }
    pair_patterns
}

fn locate_rule_anchor_addrs(
    source: &dyn MemoryScanSource,
    pe_summary: Option<&PeScanSummary>,
    rules: &ScanRuleSet,
    rule: &ConfigCipherRule,
    control: &ScanControl<'_>,
    tested: usize,
) -> Result<HashSet<usize>, KeyError> {
    let mut addrs = HashSet::new();

    if let (Some(summary), Some(base_addr)) = (pe_summary, source.module_base_addr()) {
        for hit in &summary.hits {
            if hit.rule_name == CONFIG_ANCHOR_PE_RULE_NAME
                && let Some(va) = base_addr.checked_add(usize::try_from(hit.rva).unwrap_or(usize::MAX))
                && let Some(read_back) = source.read_at(va, rule.anchor_string.len())
                && read_back.as_slice() == rule.anchor_string.as_slice()
            {
                addrs.insert(va);
            }
        }
    }

    if !addrs.is_empty() {
        return Ok(addrs);
    }

    let overlap = rule.anchor_string.len().saturating_sub(1);
    let mut cancelled = false;
    source.visit_region_chunks(
        rules.max_region_bytes,
        DEFAULT_SCAN_CHUNK_BYTES,
        overlap,
        &mut |chunk_base, chunk_bytes| {
            if control.is_cancelled() {
                cancelled = true;
                return false;
            }
            for rel_off in find_subslice_offsets(chunk_bytes, &rule.anchor_string) {
                addrs.insert(chunk_base.saturating_add(rel_off));
            }
            true
        },
    )?;

    if cancelled {
        return Err(KeyError::ScanCancelled { tested });
    }

    Ok(addrs)
}

fn read_config_cipher_blob(
    source: &dyn MemoryScanSource,
    rule: &ConfigCipherRule,
    qaddr: usize,
    anchor_addrs: &HashSet<usize>,
    seen_config_ptrs: &mut HashSet<usize>,
) -> Option<Zeroizing<Vec<u8>>> {
    let node_base = qaddr.checked_sub(rule.node_back_offset)?;
    let node_read_len = rule
        .node_back_offset
        .checked_add(16)?
        .max(rule.config_ptr_offset.checked_add(8)?);
    let node = source.read_at(node_base, node_read_len)?;

    let str_ptr = read_usize_le(&node, rule.node_back_offset)?;
    let str_len = read_usize_le(&node, rule.node_back_offset.checked_add(8)?)?;
    if !anchor_addrs.contains(&str_ptr) || str_len != rule.anchor_string.len() {
        return None;
    }

    let config_ptr = read_usize_le(&node, rule.config_ptr_offset)?;
    if !is_valid_user_addr(config_ptr) || !seen_config_ptrs.insert(config_ptr) {
        return None;
    }

    let obj_addr = config_ptr.checked_add(rule.blob_object_offset)?;
    let obj_read_len = rule
        .blob_ptr_offset
        .checked_add(8)?
        .max(rule.blob_len_offset.checked_add(8)?);
    let obj = source.read_at(obj_addr, obj_read_len)?;

    let data_ptr = read_usize_le(&obj, rule.blob_ptr_offset)?;
    let data_len = read_usize_le(&obj, rule.blob_len_offset)?;
    if data_len == 0 || data_len > rule.max_blob_len || !is_valid_user_addr(data_ptr) {
        return None;
    }

    source.read_at(data_ptr, data_len)
}

fn visit_config_blob_candidates(
    blob: &[u8],
    rule: &ConfigCipherRule,
    min_unique_bytes: usize,
    on_candidate: &mut dyn FnMut(DecodedCandidate) -> bool,
) -> bool {
    let mut seen_digests = HashSet::new();
    let masks: &[Vec<u8>] = if rule.xor_masks.is_empty() {
        &[Vec::new()]
    } else {
        &rule.xor_masks
    };

    for mask in masks {
        let decoded: Zeroizing<Vec<u8>> = if mask.is_empty() {
            Zeroizing::new(blob.to_vec())
        } else {
            let mut buf = Zeroizing::new(Vec::with_capacity(blob.len()));
            for (idx, &b) in blob.iter().enumerate() {
                buf.push(b ^ mask[idx % mask.len()]);
            }
            buf
        };

        let mut keep_going = true;
        visit_x_hex_literals(&decoded, min_unique_bytes, &mut |cand| {
            if seen_digests.insert(cand.dedup_digest()) && !on_candidate(cand) {
                keep_going = false;
                return false;
            }
            true
        });
        if !keep_going {
            return false;
        }
    }
    true
}

fn verify_raw_candidate_against_targets(
    cand: &DecodedCandidate,
    targets: &mut [DbProbeTarget],
    tested: &mut usize,
) -> Result<(), KeyError> {
    let key = KeyHex::from_raw_enc_bytes(cand.raw_key);
    let mut matched_any = false;

    if let Some(emb_salt) = cand.embedded_salt {
        for target in targets.iter_mut() {
            if target.matched.is_some() || target.salt != emb_salt {
                continue;
            }
            *tested += 1;
            if verify_first_page(&key, &target.page0)? == KeyVerifyStatus::Verified {
                target.matched = Some(key.clone());
                matched_any = true;
            }
        }
        if matched_any {
            return Ok(());
        }
    }

    for target in targets.iter_mut() {
        if target.matched.is_some() {
            continue;
        }
        *tested += 1;
        if verify_first_page(&key, &target.page0)? == KeyVerifyStatus::Verified {
            target.matched = Some(key.clone());
        }
    }
    Ok(())
}

fn populate_unmatched_targets_from_legacy(
    key_set: &mut KeySet,
    targets: &mut [DbProbeTarget],
    candidates: &[DecodedCandidate],
    pbkdf2_remaining: &mut usize,
    pbkdf2_budget: usize,
    tested: &mut usize,
    control: &ScanControl<'_>,
) -> Result<(), KeyError> {
    for target in targets.iter_mut() {
        if !target.required || target.is_covered() {
            continue;
        }
        check_cancelled(control, *tested)?;
        if let Some(master) = key_set.master_key.as_ref()
            && verify_first_page(master, &target.page0)? == KeyVerifyStatus::Verified
        {
            target.covered_by_master = true;
            continue;
        }
        for cand in candidates {
            if *pbkdf2_remaining == 0 {
                break;
            }
            if cand.embedded_salt.is_some() {
                continue;
            }
            check_cancelled(control, *tested)?;
            *pbkdf2_remaining -= 1;
            *tested += 1;
            let pass_key = KeyHex::from_passphrase_bytes(cand.raw_key);
            if verify_first_page(&pass_key, &target.page0)? == KeyVerifyStatus::Verified {
                let stored = KeyHex::from_bytes(cand.raw_key);
                key_set.insert_db_key(&target.rel_path, stored.clone());
                target.matched = Some(stored);
                break;
            }
        }
        if *pbkdf2_remaining == 0 {
            emit_phase_progress(
                control,
                ScanPhase::LegacyPbkdf2Fallback,
                *tested,
                Some(pbkdf2_budget),
                targets,
                format!("PBKDF2 回退预算（{pbkdf2_budget} 次）已用尽，终止剩余逐库探测。"),
            );
            break;
        }
    }
    Ok(())
}

fn extract_legacy_candidates_streaming(
    source: &dyn MemoryScanSource,
    rules: &ScanRuleSet,
    control: &ScanControl<'_>,
    tested: usize,
) -> Result<Zeroizing<Vec<DecodedCandidate>>, KeyError> {
    let mut seen: HashSet<[u8; 32]> = HashSet::new();
    let mut candidates: Zeroizing<Vec<DecodedCandidate>> = Zeroizing::new(Vec::new());
    let mut cancelled = false;
    let marker_overlap = rules
        .memory_markers
        .iter()
        .map(|m| m.marker.len().saturating_add(196))
        .max()
        .unwrap_or(200)
        .max(200);

    // 1. 优先按显式内存标记规则提取高置信候选密钥（含 x'<64..192hex>' 直解盐值）。
    source.visit_region_chunks(
        rules.max_region_bytes,
        DEFAULT_SCAN_CHUNK_BYTES,
        marker_overlap,
        &mut |_base, bytes| {
            if control.is_cancelled() {
                cancelled = true;
                return false;
            }
            for marker_rule in &rules.memory_markers {
                extract_marker_candidates_decoded(
                    bytes,
                    marker_rule,
                    rules.min_unique_bytes,
                    &mut seen,
                    &mut candidates,
                );
            }
            visit_x_hex_literals(bytes, rules.min_unique_bytes, &mut |cand| {
                if seen.insert(cand.dedup_digest()) {
                    candidates.push(cand);
                }
                true
            });
            true
        },
    )?;
    if cancelled {
        return Err(KeyError::ScanCancelled { tested });
    }

    // 2. 其次提取独立 64 位 ASCII 十六进制密钥串。
    if rules.scan_ascii_hex {
        source.visit_region_chunks(
            rules.max_region_bytes,
            DEFAULT_SCAN_CHUNK_BYTES,
            MASTER_KEY_BYTES * 2 + 2,
            &mut |_base, bytes| {
                if control.is_cancelled() {
                    cancelled = true;
                    return false;
                }
                extract_ascii_hex_candidates(bytes, &mut seen, &mut candidates);
                true
            },
        )?;
        if cancelled {
            return Err(KeyError::ScanCancelled { tested });
        }
    }

    // 3. 最后执行对齐高熵 32 字节原始密钥滑窗扫描。
    if rules.scan_aligned_raw_windows {
        let step = rules.raw_window_step.max(1);
        source.visit_region_chunks(
            rules.max_region_bytes,
            DEFAULT_SCAN_CHUNK_BYTES,
            MASTER_KEY_BYTES,
            &mut |_base, bytes| {
                if control.is_cancelled() {
                    cancelled = true;
                    return false;
                }
                extract_aligned_raw_candidates(
                    bytes,
                    step,
                    rules.min_unique_bytes,
                    &mut seen,
                    &mut candidates,
                );
                true
            },
        )?;
        if cancelled {
            return Err(KeyError::ScanCancelled { tested });
        }
    }

    Ok(candidates)
}

fn read_usize_le(buf: &[u8], offset: usize) -> Option<usize> {
    let end = offset.checked_add(8)?;
    let slice = buf.get(offset..end)?;
    let val = u64::from_le_bytes(slice.try_into().ok()?);
    usize::try_from(val).ok()
}

const fn is_valid_user_addr(addr: usize) -> bool {
    addr >= WINDOWS_MIN_USER_ADDR && addr < WINDOWS_MAX_USER_ADDR
}

fn find_subslice_offsets(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    if needle.is_empty() || haystack.len() < needle.len() {
        return offsets;
    }
    let first = needle[0];
    let mut idx = 0_usize;
    let limit = haystack.len() - needle.len();
    while idx <= limit {
        if haystack[idx] == first && haystack[idx..idx + needle.len()] == *needle {
            offsets.push(idx);
            idx += needle.len();
        } else {
            idx += 1;
        }
    }
    offsets
}

fn find_16byte_patterns(base_addr: usize, haystack: &[u8], patterns: &[[u8; 16]]) -> Vec<usize> {
    let mut hits = Vec::new();
    if patterns.is_empty() || haystack.len() < 16 {
        return hits;
    }
    let len_bytes = &patterns[0][8..16];
    let limit = haystack.len() - 16;
    for idx in 0..=limit {
        if haystack[idx + 8..idx + 16] != *len_bytes {
            continue;
        }
        let candidate = &haystack[idx..idx + 16];
        if patterns.iter().any(|p| p.as_slice() == candidate) {
            hits.push(base_addr.saturating_add(idx));
        }
    }
    hits
}

fn visit_x_hex_literals(
    bytes: &[u8],
    min_unique_bytes: usize,
    on_candidate: &mut dyn FnMut(DecodedCandidate) -> bool,
) -> bool {
    let mut seen_digests: HashSet<[u8; 32]> = HashSet::new();
    let mut idx = 0_usize;

    while idx + 67 <= bytes.len() {
        if (bytes[idx] == b'x' || bytes[idx] == b'X') && bytes[idx + 1] == b'\'' {
            let hex_start = idx + 2;
            let mut hex_end = hex_start;
            while hex_end < bytes.len()
                && hex_end - hex_start <= 192
                && bytes[hex_end].is_ascii_hexdigit()
            {
                hex_end += 1;
            }
            let hex_len = hex_end - hex_start;
            if (64..=192).contains(&hex_len)
                && bytes.get(hex_end) == Some(&b'\'')
                && let Ok(hex_str) = core::str::from_utf8(&bytes[hex_start..hex_end])
            {
                let mut starts = vec![0_usize];
                if hex_len > 96 {
                    let mut pos = 0_usize;
                    while pos + 64 <= hex_len {
                        starts.push(pos);
                        pos += 32;
                    }
                    starts.push(hex_len - 64);
                }
                starts.sort_unstable();
                starts.dedup();

                for start in starts {
                    let Some(key_slice) = hex_str.get(start..start + 64) else {
                        continue;
                    };
                    let Ok(parsed) = KeyHex::from_hex(key_slice) else {
                        continue;
                    };
                    if !has_sufficient_byte_diversity(parsed.as_bytes(), min_unique_bytes) {
                        continue;
                    }
                    let embedded_salt = hex_str
                        .get(start + 64..start + 96)
                        .and_then(decode_16byte_hex);
                    let Some(cand) =
                        DecodedCandidate::from_slice(parsed.as_bytes(), embedded_salt)
                    else {
                        continue;
                    };
                    if seen_digests.insert(cand.dedup_digest()) && !on_candidate(cand) {
                        return false;
                    }
                }
                idx = hex_end + 1;
                continue;
            }
        }
        idx += 1;
    }

    true
}

fn decode_16byte_hex(hex: &str) -> Option<[u8; SALT_SIZE]> {
    if hex.len() != SALT_SIZE * 2 {
        return None;
    }
    let mut out = [0_u8; SALT_SIZE];
    let (chunks, _) = hex.as_bytes().as_chunks::<2>();
    for (idx, chunk) in chunks.iter().enumerate() {
        let hi = char::from(chunk[0]).to_digit(16)?;
        let lo = char::from(chunk[1]).to_digit(16)?;
        out[idx] = u8::try_from((hi << 4) | lo).ok()?;
    }
    Some(out)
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

fn push_candidate_slice(
    raw: &[u8],
    seen: &mut HashSet<[u8; 32]>,
    out: &mut Vec<DecodedCandidate>,
) {
    let Some(cand) = DecodedCandidate::from_slice(raw, None) else {
        return;
    };
    if seen.insert(cand.dedup_digest()) {
        out.push(cand);
    }
}

fn extract_marker_candidates_decoded(
    bytes: &[u8],
    rule: &MemoryMarkerRule,
    min_unique_bytes: usize,
    seen: &mut HashSet<[u8; 32]>,
    out: &mut Vec<DecodedCandidate>,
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
                let raw = &bytes[start..end];
                if has_sufficient_byte_diversity(raw, min_unique_bytes) {
                    push_candidate_slice(raw, seen, out);
                }
            }
            CandidateKeyEncoding::AsciiHex64 => {
                if let Ok(hex_str) = core::str::from_utf8(&bytes[start..end])
                    && let Ok(parsed) = KeyHex::from_hex(hex_str)
                {
                    push_candidate_slice(parsed.as_bytes(), seen, out);
                }
            }
        }
    }
}

fn extract_ascii_hex_candidates(
    bytes: &[u8],
    seen: &mut HashSet<[u8; 32]>,
    out: &mut Vec<DecodedCandidate>,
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
            push_candidate_slice(parsed.as_bytes(), seen, out);
        }
    }

    if let Some(start) = run_start
        && bytes.len() - start == hex_len
        && let Ok(hex_str) = core::str::from_utf8(&bytes[start..])
        && let Ok(parsed) = KeyHex::from_hex(hex_str)
    {
        push_candidate_slice(parsed.as_bytes(), seen, out);
    }
}

fn extract_aligned_raw_candidates(
    bytes: &[u8],
    step: usize,
    min_unique_bytes: usize,
    seen: &mut HashSet<[u8; 32]>,
    out: &mut Vec<DecodedCandidate>,
) {
    if bytes.len() < MASTER_KEY_BYTES {
        return;
    }
    let mut offset = 0_usize;
    while offset + MASTER_KEY_BYTES <= bytes.len() {
        let window = &bytes[offset..offset + MASTER_KEY_BYTES];
        if has_sufficient_byte_diversity(window, min_unique_bytes) {
            push_candidate_slice(window, seen, out);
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

    /// 带协作式取消与进度回调执行只读进程内存扫 Key。
    pub fn acquire_verified_keyset_with_control(
        &self,
        request: &KeyRequest,
        control: &ScanControl<'_>,
    ) -> Result<KeySet, KeyError> {
        check_cancelled(control, 0)?;
        let sources = LiveWin32ScanSource::attach_all(&self.rules)?;
        let mut last_err = None;
        for source in sources {
            check_cancelled(control, 0)?;
            match scan_with_source_controlled(
                &source,
                &self.rules,
                request.effective_db_storage_dir(),
                request.preferred_sample_db(),
                &request.target_dbs,
                control,
            ) {
                Ok(outcome) => return Ok(outcome.key_set),
                Err(err @ KeyError::ScanCancelled { .. }) => return Err(err),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| KeyError::ScanNotFound {
            detail: "未在任何已加载目标模块的进程中定位到可通过首页校验的密钥".to_owned(),
        }))
    }
}

impl KeyProvider for ReadOnlyMemoryScanner {
    fn provider_id(&self) -> &'static str {
        "readonly-memory-scanner"
    }

    fn acquire_verified_keyset(&self, request: &KeyRequest) -> Result<KeySet, KeyError> {
        self.acquire_verified_keyset_with_control(request, &ScanControl::noop())
    }
}

#[cfg(test)]
mod tests {
    use zeroize::ZeroizeOnDrop;

    use super::*;

    fn assert_zeroize_on_drop<T: Zeroize + ZeroizeOnDrop>() {}

    #[test]
    fn decoded_candidate_implements_zeroize_on_drop_and_wipes_key_material() {
        assert_zeroize_on_drop::<DecodedCandidate>();

        let raw_a = [0x5a_u8; MASTER_KEY_BYTES];
        let raw_b = [0x5b_u8; MASTER_KEY_BYTES];
        let salt = [0x11_u8; SALT_SIZE];

        let mut cand_a = DecodedCandidate::from_slice(&raw_a, Some(salt))
            .unwrap_or_else(|| panic!("valid slice must build DecodedCandidate"));
        let cand_b = DecodedCandidate::from_slice(&raw_b, Some(salt))
            .unwrap_or_else(|| panic!("valid slice must build DecodedCandidate"));
        let cand_no_salt = DecodedCandidate::from_slice(&raw_a, None)
            .unwrap_or_else(|| panic!("valid slice must build DecodedCandidate"));

        let digest_a = cand_a.dedup_digest();
        assert_ne!(digest_a, raw_a);
        assert_ne!(digest_a, cand_b.dedup_digest());
        assert_ne!(digest_a, cand_no_salt.dedup_digest());

        cand_a.zeroize();
        assert_eq!(cand_a.raw_key, [0_u8; MASTER_KEY_BYTES]);
        if let Some(wiped_salt) = cand_a.embedded_salt {
            assert_eq!(wiped_salt, [0_u8; SALT_SIZE]);
        }
    }
}
