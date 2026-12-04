//! 纯离线 AI 语料切窗、连发合并、噪声过滤与可配置隐私脱敏管道。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chatfolio_core_db::{AccountDb, ChatSession, SessionKind};
use serde::{Deserialize, Serialize};

use crate::assets::{ExportAssetStore, validate_export_output_dir, write_bytes_atomic};
use crate::common::{
    ExportRunTotals, collect_protected_dirs, collect_target_sessions, current_unix_secs,
    emit_progress, is_cancelled, normalize_session_filter, sanitize_session_key,
    validate_accounts_and_range,
};
use crate::error::ExportError;
use crate::html::sanitize_account_key;
use crate::model::{
    ExportAccountSource, ExportMessageContent, ExportMessageKind, ExportMessageRecord,
    ExportProgress, contains_sensitive_xml_or_key_marker, date_ymd_from_timestamp,
    normalize_unix_secs, sanitize_rich_message,
};

const CORPUS_PAGE_SIZE: usize = 500;
const DEFAULT_SESSION_GAP_SECS: i64 = 1800;
const DEFAULT_BURST_MERGE_SECS: i64 = 120;
const DEFAULT_MAX_TURNS_PER_WINDOW: usize = 40;
const DEFAULT_MIN_TURNS_PER_WINDOW: usize = 2;
const PROMPT_CHUNK_TARGET_TOKENS: u64 = 6000;

/// 离线 AI 语料导出格式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiCorpusFormat {
    #[default]
    #[serde(rename = "chatml_jsonl", alias = "chat_ml_jsonl")]
    ChatMlJsonl,
    #[serde(rename = "sharegpt_jsonl", alias = "share_gpt_jsonl")]
    ShareGptJsonl,
    PromptBundle,
}

impl AiCorpusFormat {
    /// 返回稳定小写格式标识。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatMlJsonl => "chatml_jsonl",
            Self::ShareGptJsonl => "sharegpt_jsonl",
            Self::PromptBundle => "prompt_bundle",
        }
    }
}

/// 可配置本地隐私脱敏开关与自定义敏感词列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
#[serde(default)]
pub struct PrivacyRedactionConfig {
    pub redact_phones: bool,
    pub redact_emails: bool,
    pub redact_id_cards: bool,
    pub redact_bank_cards: bool,
    pub redact_wxids: bool,
    pub redact_urls: bool,
    pub anonymize_names: bool,
    pub custom_keywords: Vec<String>,
}

impl Default for PrivacyRedactionConfig {
    fn default() -> Self {
        Self {
            redact_phones: true,
            redact_emails: true,
            redact_id_cards: true,
            redact_bank_cards: true,
            redact_wxids: true,
            redact_urls: false,
            anonymize_names: true,
            custom_keywords: Vec::new(),
        }
    }
}

/// 隐私脱敏分类命中累计统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyRedactionStats {
    pub phones_redacted: u64,
    pub emails_redacted: u64,
    pub id_cards_redacted: u64,
    pub bank_cards_redacted: u64,
    pub wxids_redacted: u64,
    pub urls_redacted: u64,
    pub names_anonymized: u64,
    pub custom_keywords_redacted: u64,
}

impl PrivacyRedactionStats {
    /// 返回全部脱敏命中总次数。
    #[must_use]
    pub const fn total_redactions(&self) -> u64 {
        self.phones_redacted
            + self.emails_redacted
            + self.id_cards_redacted
            + self.bank_cards_redacted
            + self.wxids_redacted
            + self.urls_redacted
            + self.names_anonymized
            + self.custom_keywords_redacted
    }

    /// 累加另一组脱敏统计。
    pub fn merge_from(&mut self, other: &Self) {
        self.phones_redacted = self.phones_redacted.saturating_add(other.phones_redacted);
        self.emails_redacted = self.emails_redacted.saturating_add(other.emails_redacted);
        self.id_cards_redacted = self.id_cards_redacted.saturating_add(other.id_cards_redacted);
        self.bank_cards_redacted = self
            .bank_cards_redacted
            .saturating_add(other.bank_cards_redacted);
        self.wxids_redacted = self.wxids_redacted.saturating_add(other.wxids_redacted);
        self.urls_redacted = self.urls_redacted.saturating_add(other.urls_redacted);
        self.names_anonymized = self.names_anonymized.saturating_add(other.names_anonymized);
        self.custom_keywords_redacted = self
            .custom_keywords_redacted
            .saturating_add(other.custom_keywords_redacted);
    }
}

const fn default_true() -> bool {
    true
}

/// AI 语料切窗、连发合并、过滤与脱敏选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
#[serde(default)]
pub struct AiCorpusOptions {
    pub format: AiCorpusFormat,
    pub session_gap_secs: i64,
    pub burst_merge_secs: i64,
    pub max_turns_per_window: usize,
    pub min_turns_per_window: usize,
    pub filter_system_noise: bool,
    pub filter_media_only: bool,
    #[serde(default = "default_true")]
    pub filter_non_chat_sessions: bool,
    pub system_prompt: Option<String>,
    pub redaction: PrivacyRedactionConfig,
}

impl Default for AiCorpusOptions {
    fn default() -> Self {
        Self {
            format: AiCorpusFormat::ChatMlJsonl,
            session_gap_secs: DEFAULT_SESSION_GAP_SECS,
            burst_merge_secs: DEFAULT_BURST_MERGE_SECS,
            max_turns_per_window: DEFAULT_MAX_TURNS_PER_WINDOW,
            min_turns_per_window: DEFAULT_MIN_TURNS_PER_WINDOW,
            filter_system_noise: true,
            filter_media_only: true,
            filter_non_chat_sessions: true,
            system_prompt: None,
            redaction: PrivacyRedactionConfig::default(),
        }
    }
}

/// 单轮合并后的对话发言。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCorpusTurn {
    /// `"user"`（对方）或 `"assistant"`（我方）。
    pub role: String,
    pub speaker_label: String,
    pub content: String,
    pub start_timestamp: i64,
    pub end_timestamp: i64,
    pub merged_count: usize,
}

/// 切分出的单个连续对话窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCorpusWindow {
    pub account_id: String,
    pub session_id: String,
    pub session_title: String,
    pub is_group: bool,
    pub start_date: String,
    pub end_date: String,
    pub turns: Vec<AiCorpusTurn>,
    pub estimated_tokens: u64,
}

/// 单条语料窗口及其关联的精准来源消息数与脱敏统计（供桌面端上下文打包精确计量）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiCorpusWindowEntry {
    pub window: AiCorpusWindow,
    pub source_message_count: usize,
    pub redaction_stats: PrivacyRedactionStats,
}

/// 面向 AI 分析上下文装配的无 20 窗口硬截断语料集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiCorpusContextCollection {
    pub windows: Vec<AiCorpusWindowEntry>,
    pub total_windows: usize,
    pub total_turns: usize,
    pub total_source_messages: usize,
    pub filtered_noise_count: usize,
    pub filtered_sessions_count: usize,
    pub merged_burst_count: usize,
    pub cancelled: bool,
}

/// 纯离线脱敏预览与上下文 Token 估算结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCorpusPreview {
    pub windows_preview: Vec<AiCorpusWindow>,
    pub total_windows: usize,
    pub total_turns: usize,
    pub total_source_messages: usize,
    pub filtered_noise_count: usize,
    #[serde(default)]
    pub filtered_sessions_count: usize,
    pub merged_burst_count: usize,
    pub estimated_tokens: u64,
    pub estimated_chars: u64,
    pub redaction_stats: PrivacyRedactionStats,
    pub cancelled: bool,
}

/// 离线 AI 语料导出请求参数。
#[derive(Debug, Clone)]
pub struct AiCorpusExportRequest {
    pub accounts: Vec<ExportAccountSource>,
    pub output_dir: PathBuf,
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub options: AiCorpusOptions,
}

/// 离线 AI 语料导出完成/取消报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCorpusExportReport {
    pub format: AiCorpusFormat,
    pub output_dir: PathBuf,
    pub primary_output_path: PathBuf,
    pub manifest_path: PathBuf,
    pub account_count: usize,
    pub session_count: usize,
    pub window_count: usize,
    pub turn_count: usize,
    pub source_message_count: usize,
    pub filtered_noise_count: usize,
    #[serde(default)]
    pub filtered_sessions_count: usize,
    pub merged_burst_count: usize,
    pub estimated_tokens: u64,
    pub files_written: usize,
    pub redaction_stats: PrivacyRedactionStats,
    pub cancelled: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ChatMlMessageRow<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ChatMlRecord<'a> {
    messages: Vec<ChatMlMessageRow<'a>>,
    metadata: WindowManifestMeta<'a>,
}

#[derive(Debug, Serialize)]
struct ShareGptMessageRow<'a> {
    from: &'a str,
    value: &'a str,
}

#[derive(Debug, Serialize)]
struct ShareGptRecord<'a> {
    conversations: Vec<ShareGptMessageRow<'a>>,
    metadata: WindowManifestMeta<'a>,
}

#[derive(Debug, Serialize)]
struct WindowManifestMeta<'a> {
    account_id: &'a str,
    session_title: &'a str,
    start_date: &'a str,
    end_date: &'a str,
    estimated_tokens: u64,
}

#[derive(Debug, Serialize)]
struct AiCorpusManifest {
    schema_version: u32,
    generated_at_unix: u64,
    format: AiCorpusFormat,
    account_count: usize,
    session_count: usize,
    window_count: usize,
    turn_count: usize,
    source_message_count: usize,
    filtered_noise_count: usize,
    filtered_sessions_count: usize,
    merged_burst_count: usize,
    estimated_tokens: u64,
    redaction_stats: PrivacyRedactionStats,
}

struct CollectedCorpusState {
    windows: Vec<AiCorpusWindowEntry>,
    account_count: usize,
    session_count: usize,
    total_turns: usize,
    source_message_count: usize,
    filtered_noise_count: usize,
    filtered_sessions_count: usize,
    merged_burst_count: usize,
    estimated_tokens: u64,
    estimated_chars: u64,
    redaction_stats: PrivacyRedactionStats,
    cancelled: bool,
}

struct RawSessionMessageItem {
    is_self: bool,
    speaker_label: String,
    raw_text: String,
    timestamp: i64,
    date_ymd: String,
}

struct NormalizedMessageItem {
    is_self: bool,
    speaker_label: String,
    content: String,
    timestamp: i64,
    date_ymd: String,
    redaction_stats: PrivacyRedactionStats,
}

/// 纯整型上下文 Token 估算（CJK 字符按 1.5 Token 向上取整，ASCII 非空白字符按 0.25 Token 向上取整）。
#[must_use]
pub fn estimate_token_count(text: &str) -> u64 {
    let mut cjk_chars = 0_u64;
    let mut other_non_ws = 0_u64;
    for ch in text.chars() {
        if matches!(
            ch as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
        ) {
            cjk_chars += 1;
        } else if !ch.is_whitespace() {
            other_non_ws += 1;
        }
    }
    let cjk_tokens = (cjk_chars.saturating_mul(3)).div_ceil(2);
    let ascii_tokens = other_non_ws.div_ceil(4);
    cjk_tokens.saturating_add(ascii_tokens)
}

fn strip_residual_xml_and_secrets(raw: &str) -> String {
    if !contains_sensitive_xml_or_key_marker(raw) {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0_usize;
    while idx < bytes.len() {
        if bytes[idx] == b'<' {
            let rest = &bytes[idx..];
            let is_sensitive_tag = [
                b"<msg".as_slice(),
                b"</msg>".as_slice(),
                b"<appmsg".as_slice(),
                b"</appmsg>".as_slice(),
                b"<refermsg".as_slice(),
                b"</refermsg>".as_slice(),
                b"<?xml".as_slice(),
            ]
            .iter()
            .any(|pat| {
                rest.len() >= pat.len()
                    && rest[..pat.len()].eq_ignore_ascii_case(pat)
                    && (pat.ends_with(b">")
                        || rest.get(pat.len()).is_some_and(|next| {
                            next.is_ascii_whitespace() || *next == b'>' || *next == b'/'
                        }))
            });
            if is_sensitive_tag && let Some(rel_end) = rest.iter().position(|&b| b == b'>') {
                idx += rel_end + 1;
                continue;
            }
        }
        let boundary_ok = idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        if boundary_ok {
            let rest = &bytes[idx..];
            let key_len = [
                b"cdnthumbaeskey".as_slice(),
                b"aeskey".as_slice(),
                b"aes_key".as_slice(),
                b"encryver".as_slice(),
            ]
            .iter()
            .find_map(|pat| {
                (rest.len() >= pat.len() && rest[..pat.len()].eq_ignore_ascii_case(pat))
                    .then_some(pat.len())
            });
            if let Some(klen) = key_len
                && rest.get(klen).is_some_and(|&c| c == b'=' || c == b':')
            {
                let mut end = idx + klen + 1;
                if end < bytes.len() && (bytes[end] == b'"' || bytes[end] == b'\'') {
                    let quote = bytes[end];
                    end += 1;
                    while end < bytes.len() && bytes[end] != quote {
                        end += 1;
                    }
                    if end < bytes.len() {
                        end += 1;
                    }
                } else {
                    while end < bytes.len()
                        && !bytes[end].is_ascii_whitespace()
                        && !matches!(bytes[end], b'"' | b'\'' | b'<' | b'>' | b')' | b']')
                    {
                        end += 1;
                    }
                }
                out.push_str("[密钥已脱敏]");
                idx = end;
                continue;
            }
        }
        let ch = raw[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

/// 使用可配置本地隐私规则对输入文本执行线性脱敏并返回脱敏文本。
#[must_use]
pub fn redact_text_with_config(
    raw: &str,
    cfg: &PrivacyRedactionConfig,
    peer_real_names: &[(String, String)],
    stats: &mut PrivacyRedactionStats,
) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }

    let mut work = strip_residual_xml_and_secrets(raw);

    if !cfg.custom_keywords.is_empty() {
        let mut sorted_kw: Vec<String> = cfg
            .custom_keywords
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        sorted_kw.sort_by_key(|a| std::cmp::Reverse(a.len()));
        sorted_kw.dedup();
        for kw in sorted_kw {
            let (next, hits) = replace_literal_counted(&work, &kw, "[已脱敏]");
            work = next;
            stats.custom_keywords_redacted += hits;
        }
    }

    if cfg.redact_urls {
        let (next, hits) = redact_http_urls(&work);
        work = next;
        stats.urls_redacted += hits;
    }

    if cfg.redact_wxids {
        let (next, hits) = redact_wxid_tokens(&work);
        work = next;
        stats.wxids_redacted += hits;
    }

    if cfg.redact_emails {
        let (next, hits) = redact_email_tokens(&work);
        work = next;
        stats.emails_redacted += hits;
    }

    if cfg.redact_id_cards {
        let (next, hits) = redact_cn_id_cards(&work);
        work = next;
        stats.id_cards_redacted += hits;
    }

    if cfg.redact_bank_cards {
        let (next, hits) = redact_digit_runs(&work, 16, 19, "[银行卡/账号]");
        work = next;
        stats.bank_cards_redacted += hits;
    }

    if cfg.redact_phones {
        let (next, hits) = redact_cn_mobile_phones(&work);
        work = next;
        stats.phones_redacted += hits;
    }

    if cfg.anonymize_names && !peer_real_names.is_empty() {
        let mut sorted_names: Vec<(&str, &str)> = peer_real_names
            .iter()
            .filter(|(real_name, _)| real_name.chars().count() >= 2)
            .map(|(real_name, anon)| (real_name.as_str(), anon.as_str()))
            .collect();
        sorted_names.sort_by(|(a, _), (b, _)| {
            b.chars()
                .count()
                .cmp(&a.chars().count())
                .then_with(|| a.cmp(b))
        });
        for (real_name, anon_label) in sorted_names {
            let (next, hits) = replace_literal_counted(&work, real_name, anon_label);
            work = next;
            stats.names_anonymized += hits;
        }
    }

    work
}

/// 将 AI 语料预览序列化为格式化 JSON 字符串（供 CLI `--preview --json` 使用）。
pub fn format_ai_corpus_preview_json(preview: &AiCorpusPreview) -> Result<String, ExportError> {
    Ok(serde_json::to_string_pretty(preview)?)
}

/// 将 AI 语料导出报告序列化为格式化 JSON 字符串（供 CLI `--json` 使用）。
pub fn format_ai_corpus_report_json(report: &AiCorpusExportReport) -> Result<String, ExportError> {
    Ok(serde_json::to_string_pretty(report)?)
}

/// 在严格只读条件下预览离线 AI 语料切窗样本、脱敏统计与上下文 Token 估算。
pub fn build_ai_corpus_preview(
    accounts: &[ExportAccountSource],
    session_ids: Option<&[String]>,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    options: &AiCorpusOptions,
    max_preview_windows: usize,
    cancel: Option<&AtomicBool>,
) -> Result<AiCorpusPreview, ExportError> {
    validate_accounts_and_range(accounts, start_timestamp, end_timestamp)?;
    let collected = collect_corpus_windows(
        accounts,
        session_ids,
        start_timestamp,
        end_timestamp,
        options,
        cancel,
        None,
    )?;

    let total_windows = collected.windows.len();
    let preview_cap = max_preview_windows.clamp(1, 20);
    let windows_preview: Vec<AiCorpusWindow> = collected
        .windows
        .into_iter()
        .take(preview_cap)
        .map(|entry| entry.window)
        .collect();

    Ok(AiCorpusPreview {
        windows_preview,
        total_windows,
        total_turns: collected.total_turns,
        total_source_messages: collected.source_message_count,
        filtered_noise_count: collected.filtered_noise_count,
        filtered_sessions_count: collected.filtered_sessions_count,
        merged_burst_count: collected.merged_burst_count,
        estimated_tokens: collected.estimated_tokens,
        estimated_chars: collected.estimated_chars,
        redaction_stats: collected.redaction_stats,
        cancelled: collected.cancelled,
    })
}

/// 面向桌面端 AI 分析的无 20 窗口硬截断语料窗口收集器，保留最近时间窗口与逐窗口脱敏统计。
pub fn collect_ai_corpus_context(
    accounts: &[ExportAccountSource],
    session_ids: Option<&[String]>,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    options: &AiCorpusOptions,
    max_windows: usize,
    cancel: Option<&AtomicBool>,
) -> Result<AiCorpusContextCollection, ExportError> {
    validate_accounts_and_range(accounts, start_timestamp, end_timestamp)?;
    let collected = collect_corpus_windows(
        accounts,
        session_ids,
        start_timestamp,
        end_timestamp,
        options,
        cancel,
        None,
    )?;

    let total_windows = collected.windows.len();
    let cap = max_windows.clamp(1, 2048);
    let mut windows = collected.windows;
    windows.sort_by_key(|entry| {
        let start_ts = entry
            .window
            .turns
            .first()
            .map_or(0, |t| t.start_timestamp);
        let end_ts = entry
            .window
            .turns
            .last()
            .map_or(0, |t| t.end_timestamp);
        (end_ts, start_ts)
    });
    if windows.len() > cap {
        let drop_count = windows.len() - cap;
        windows.drain(..drop_count);
    }

    Ok(AiCorpusContextCollection {
        windows,
        total_windows,
        total_turns: collected.total_turns,
        total_source_messages: collected.source_message_count,
        filtered_noise_count: collected.filtered_noise_count,
        filtered_sessions_count: collected.filtered_sessions_count,
        merged_burst_count: collected.merged_burst_count,
        cancelled: collected.cancelled,
    })
}

/// 执行纯离线 AI 语料导出（支持 `ChatMlJsonl`、`ShareGptJsonl` 与 `PromptBundle`），原子落盘。
pub fn export_accounts_ai_corpus(
    request: &AiCorpusExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<AiCorpusExportReport, ExportError> {
    validate_accounts_and_range(
        &request.accounts,
        request.start_timestamp,
        request.end_timestamp,
    )?;
    let protected_dirs = collect_protected_dirs(&request.accounts);
    validate_export_output_dir(&request.output_dir, &protected_dirs)?;

    let store = ExportAssetStore::new(&request.output_dir);
    let mut totals = ExportRunTotals::new();
    emit_progress(
        on_progress,
        "preparing",
        &request.accounts[0].account_id,
        None,
        &totals,
        &store,
    );

    let collected = collect_corpus_windows(
        &request.accounts,
        request.session_ids.as_deref(),
        request.start_timestamp,
        request.end_timestamp,
        &request.options,
        cancel,
        on_progress,
    )?;

    if collected.cancelled {
        let primary_path = default_primary_path(&request.output_dir, request.options.format);
        let manifest_path = request.output_dir.join("manifest.json");
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(AiCorpusExportReport {
            format: request.options.format,
            output_dir: request.output_dir.clone(),
            primary_output_path: primary_path,
            manifest_path,
            account_count: collected.account_count,
            session_count: collected.session_count,
            window_count: collected.windows.len(),
            turn_count: collected.total_turns,
            source_message_count: collected.source_message_count,
            filtered_noise_count: collected.filtered_noise_count,
            filtered_sessions_count: collected.filtered_sessions_count,
            merged_burst_count: collected.merged_burst_count,
            estimated_tokens: collected.estimated_tokens,
            files_written: 0,
            redaction_stats: collected.redaction_stats,
            cancelled: true,
            warnings: Vec::new(),
        });
    }

    let export_windows: Vec<AiCorpusWindow> = collected
        .windows
        .iter()
        .map(|entry| entry.window.clone())
        .collect();
    let (primary_output_path, mut files_written) = write_corpus_format_files(
        &request.output_dir,
        &request.options,
        &export_windows,
    )?;

    let manifest_path = request.output_dir.join("manifest.json");
    let manifest = AiCorpusManifest {
        schema_version: 1,
        generated_at_unix: current_unix_secs(),
        format: request.options.format,
        account_count: collected.account_count,
        session_count: collected.session_count,
        window_count: collected.windows.len(),
        turn_count: collected.total_turns,
        source_message_count: collected.source_message_count,
        filtered_noise_count: collected.filtered_noise_count,
        filtered_sessions_count: collected.filtered_sessions_count,
        merged_burst_count: collected.merged_burst_count,
        estimated_tokens: collected.estimated_tokens,
        redaction_stats: collected.redaction_stats.clone(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    write_bytes_atomic(&manifest_path, &manifest_bytes)?;
    files_written += 1;

    totals.total_messages = collected.total_turns;
    emit_progress(on_progress, "completed", "", None, &totals, &store);

    Ok(AiCorpusExportReport {
        format: request.options.format,
        output_dir: request.output_dir.clone(),
        primary_output_path,
        manifest_path,
        account_count: collected.account_count,
        session_count: collected.session_count,
        window_count: collected.windows.len(),
        turn_count: collected.total_turns,
        source_message_count: collected.source_message_count,
        filtered_noise_count: collected.filtered_noise_count,
        filtered_sessions_count: collected.filtered_sessions_count,
        merged_burst_count: collected.merged_burst_count,
        estimated_tokens: collected.estimated_tokens,
        files_written,
        redaction_stats: collected.redaction_stats,
        cancelled: false,
        warnings: Vec::new(),
    })
}

fn default_primary_path(out_dir: &Path, format: AiCorpusFormat) -> PathBuf {
    match format {
        AiCorpusFormat::ChatMlJsonl => out_dir.join("chatml.jsonl"),
        AiCorpusFormat::ShareGptJsonl => out_dir.join("sharegpt.jsonl"),
        AiCorpusFormat::PromptBundle => out_dir.join("README.md"),
    }
}

fn collect_corpus_windows(
    accounts: &[ExportAccountSource],
    session_ids: Option<&[String]>,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    options: &AiCorpusOptions,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<CollectedCorpusState, ExportError> {
    let session_filter = normalize_session_filter(session_ids);
    let gap_secs = options.session_gap_secs.max(60);
    let burst_secs = options.burst_merge_secs.max(0);
    let max_turns = options.max_turns_per_window.max(2);
    let min_turns = options.min_turns_per_window.clamp(1, max_turns);

    let mut state = CollectedCorpusState {
        windows: Vec::new(),
        account_count: 0,
        session_count: 0,
        total_turns: 0,
        source_message_count: 0,
        filtered_noise_count: 0,
        filtered_sessions_count: 0,
        merged_burst_count: 0,
        estimated_tokens: 0,
        estimated_chars: 0,
        redaction_stats: PrivacyRedactionStats::default(),
        cancelled: false,
    };

    let auto_filter_sessions = options.filter_non_chat_sessions && session_filter.is_none();
    let dummy_store = ExportAssetStore::new(&PathBuf::from("."));
    let mut totals = ExportRunTotals::new();

    for account in accounts {
        if is_cancelled(cancel) {
            state.cancelled = true;
            return Ok(state);
        }
        state.account_count += 1;
        let sessions = collect_target_sessions(account, session_filter.as_ref())?;
        for sess in sessions {
            if is_cancelled(cancel) {
                state.cancelled = true;
                return Ok(state);
            }
            if !collect_single_session_windows(
                account,
                &sess,
                start_timestamp,
                end_timestamp,
                options,
                auto_filter_sessions,
                (gap_secs, burst_secs, max_turns, min_turns),
                &mut state,
                &mut totals,
                &dummy_store,
                cancel,
                on_progress,
            )? {
                state.cancelled = true;
                return Ok(state);
            }
        }
    }

    Ok(state)
}

#[allow(clippy::too_many_arguments)]
fn collect_single_session_windows(
    account: &ExportAccountSource,
    sess: &ChatSession,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    options: &AiCorpusOptions,
    auto_filter_sessions: bool,
    window_params: (i64, i64, usize, usize),
    state: &mut CollectedCorpusState,
    totals: &mut ExportRunTotals,
    dummy_store: &ExportAssetStore,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<bool, ExportError> {
    if auto_filter_sessions && is_non_chat_session(sess) {
        state.filtered_sessions_count += 1;
        return Ok(true);
    }
    emit_progress(
        on_progress,
        "exporting_messages",
        &account.account_id,
        Some(sess.title.clone()),
        totals,
        dummy_store,
    );
    let Some((mut normalized, peer_names_seen)) = read_and_normalize_session_messages(
        &account.db,
        &sess.session_id,
        &account.display_name,
        start_timestamp,
        end_timestamp,
        options,
        state,
        cancel,
    )?
    else {
        return Ok(false);
    };
    if auto_filter_sessions && sess.is_group && !normalized.iter().any(|m| m.is_self) {
        if !normalized.is_empty() {
            state.filtered_sessions_count += 1;
            state.filtered_noise_count += normalized.len();
        }
        return Ok(true);
    }
    if options.filter_non_chat_sessions && sess.is_group && !normalized.is_empty() {
        normalized = filter_promotional_group_messages(normalized, state);
    }
    if normalized.is_empty() {
        return Ok(true);
    }

    state.session_count += 1;
    let raw_title = if options.redaction.anonymize_names {
        if sess.is_group {
            format!("群聊#{}", state.session_count)
        } else {
            format!("对话#{}", state.session_count)
        }
    } else {
        redact_text_with_config(
            &sess.title,
            &options.redaction,
            &peer_names_seen,
            &mut state.redaction_stats,
        )
    };

    let (gap_secs, burst_secs, max_turns, min_turns) = window_params;
    let built = segment_and_merge_windows(
        &account.account_id,
        &sess.session_id,
        &raw_title,
        sess.is_group,
        &normalized,
        gap_secs,
        burst_secs,
        max_turns,
        min_turns,
        &mut state.merged_burst_count,
    );
    for entry in built {
        state.total_turns += entry.window.turns.len();
        state.estimated_tokens = state
            .estimated_tokens
            .saturating_add(entry.window.estimated_tokens);
        for t in &entry.window.turns {
            state.estimated_chars = state
                .estimated_chars
                .saturating_add(u64::try_from(t.content.chars().count()).unwrap_or(0));
        }
        totals.total_messages = state.total_turns;
        state.windows.push(entry);
    }
    Ok(true)
}

type NormalizedSessionResult = Option<(Vec<NormalizedMessageItem>, Vec<(String, String)>)>;

#[allow(clippy::too_many_arguments)]
fn read_and_normalize_session_messages(
    db: &AccountDb,
    session_id: &str,
    self_display_name: &str,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    options: &AiCorpusOptions,
    state: &mut CollectedCorpusState,
    cancel: Option<&AtomicBool>,
) -> Result<NormalizedSessionResult, ExportError> {
    let mut raw_items = Vec::new();
    let mut after = None;
    let mut speaker_aliases: HashMap<String, String> = HashMap::new();
    let mut peer_names_seen: Vec<(String, String)> = Vec::new();
    let self_trimmed = self_display_name.trim();
    if options.redaction.anonymize_names && self_trimmed.chars().count() >= 2 {
        peer_names_seen.push((self_trimmed.to_owned(), "我方".to_owned()));
    }
    let norm_start = start_timestamp.map(normalize_unix_secs);
    let norm_end = end_timestamp.map(normalize_unix_secs);

    loop {
        if is_cancelled(cancel) {
            return Ok(None);
        }
        let page = db.read_session_messages(session_id, after.clone(), CORPUS_PAGE_SIZE)?;
        if page.messages.is_empty() {
            break;
        }
        for rich in page.messages {
            let ts = normalize_unix_secs(rich.record.timestamp);
            if norm_start.is_some_and(|start| ts < start) {
                continue;
            }
            if norm_end.is_some_and(|end| ts > end) {
                continue;
            }
            state.source_message_count += 1;

            let sanitized = sanitize_rich_message(rich, None, None);
            if should_filter_message(&sanitized, options) {
                state.filtered_noise_count += 1;
                continue;
            }

            let raw_text = extract_corpus_text(&sanitized);
            if raw_text.trim().is_empty() {
                state.filtered_noise_count += 1;
                continue;
            }

            let speaker_label = resolve_speaker_label(
                &sanitized,
                options.redaction.anonymize_names,
                &mut speaker_aliases,
                &mut peer_names_seen,
            );
            raw_items.push(RawSessionMessageItem {
                is_self: sanitized.is_self,
                speaker_label,
                raw_text,
                timestamp: ts,
                date_ymd: date_ymd_from_timestamp(ts),
            });
        }
        if !page.has_more || page.next_cursor.is_none() {
            break;
        }
        after = page.next_cursor;
    }

    peer_names_seen.sort_by(|(a, _), (b, _)| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    peer_names_seen.dedup_by(|a, b| a.0 == b.0);

    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let mut msg_stats = PrivacyRedactionStats::default();
        let redacted = redact_text_with_config(
            &raw.raw_text,
            &options.redaction,
            &peer_names_seen,
            &mut msg_stats,
        );
        state.redaction_stats.merge_from(&msg_stats);
        if redacted.trim().is_empty() {
            state.filtered_noise_count += 1;
            continue;
        }
        items.push(NormalizedMessageItem {
            is_self: raw.is_self,
            speaker_label: raw.speaker_label,
            content: redacted,
            timestamp: raw.timestamp,
            date_ymd: raw.date_ymd,
            redaction_stats: msg_stats,
        });
    }

    Ok(Some((items, peer_names_seen)))
}

fn filter_promotional_group_messages(
    normalized: Vec<NormalizedMessageItem>,
    state: &mut CollectedCorpusState,
) -> Vec<NormalizedMessageItem> {
    let mut kept = Vec::with_capacity(normalized.len());
    let mut seen_long_texts: HashMap<(String, String), usize> = HashMap::new();
    for item in normalized {
        if !item.is_self && is_promotional_broadcast_text(&item.content) {
            state.filtered_noise_count += 1;
            continue;
        }
        let char_len = item.content.chars().count();
        if !item.is_self && char_len >= 25 {
            let key = (item.speaker_label.clone(), item.content.clone());
            let seen = seen_long_texts.entry(key).or_insert(0);
            *seen += 1;
            if *seen >= 2 {
                state.filtered_noise_count += 1;
                continue;
            }
        }
        kept.push(item);
    }
    kept
}

const KNOWN_NON_CHAT_SESSION_IDS: &[&str] = &[
    "filehelper",
    "notifymessage",
    "newsapp",
    "weixin",
    "fmessage",
    "mphelper",
    "qmessage",
    "tmessage",
    "weibo",
    "qqmail",
    "brandsessionholder",
    "brandservicesessionholder",
    "floatbottle",
    "medianote",
    "shakeapp",
    "lbsapp",
    "masssendapp",
    "officialaccounts",
];

const PROMO_BROADCAST_KEYWORDS: &[&str] = &[
    "起配送",
    "点餐截止",
    "品质商家",
    "配送团队",
    "外卖",
    "下单",
    "领券",
    "优惠券",
    "免费领",
    "扫码",
    "加微信",
    "包邮",
    "秒杀",
    "拼团",
    "特价",
    "招生",
    "咨询报名",
    "私信领取",
    "全天不间断配送",
    "宅宿干饭",
    "直达寝室",
    "点餐送",
];

fn is_non_chat_session(sess: &ChatSession) -> bool {
    if sess.is_folded
        || matches!(
            sess.session_kind,
            SessionKind::FoldedGroup
                | SessionKind::ServiceAccount
                | SessionKind::SubscriptionAccount
                | SessionKind::System
        )
    {
        return true;
    }
    let lower = sess.session_id.trim().to_ascii_lowercase();
    lower.starts_with("gh_")
        || lower.starts_with("chatroom_session_box")
        || KNOWN_NON_CHAT_SESSION_IDS.contains(&lower.as_str())
}

fn is_promotional_broadcast_text(text: &str) -> bool {
    let mut hits = 0_usize;
    for kw in PROMO_BROADCAST_KEYWORDS {
        if text.contains(kw) {
            hits += 1;
            if hits >= 2 {
                return true;
            }
        }
    }
    false
}

fn should_filter_message(msg: &ExportMessageRecord, options: &AiCorpusOptions) -> bool {
    if options.filter_system_noise && msg.kind == ExportMessageKind::System {
        return true;
    }
    if options.filter_media_only {
        match &msg.content {
            ExportMessageContent::Image { .. }
            | ExportMessageContent::Video { .. }
            | ExportMessageContent::Emoji { .. } => return true,
            ExportMessageContent::Voice { transcript, .. }
                if transcript.as_deref().is_none_or(|t| t.trim().is_empty()) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn extract_corpus_text(msg: &ExportMessageRecord) -> String {
    match &msg.content {
        ExportMessageContent::Text { text } | ExportMessageContent::System { text } => text.clone(),
        ExportMessageContent::Voice { transcript, .. } => transcript.clone().unwrap_or_default(),
        ExportMessageContent::Quote {
            text,
            quoted_content,
            ..
        } => {
            if quoted_content.trim().is_empty() {
                text.clone()
            } else {
                format!("{text}（回复：{quoted_content}）")
            }
        }
        ExportMessageContent::File { file_name, .. } => format!("[文件] {file_name}"),
        ExportMessageContent::Link {
            title, description, ..
        } => {
            if let Some(desc) = description.as_deref().filter(|s| !s.trim().is_empty()) {
                format!("[分享链接] {title} - {desc}")
            } else {
                format!("[分享链接] {title}")
            }
        }
        ExportMessageContent::MergedForward { title, items, .. } => {
            let preview: Vec<String> = items
                .iter()
                .take(4)
                .map(|i| format!("{}: {}", i.sender_name, i.summary))
                .collect();
            if preview.is_empty() {
                format!("[合并转发] {title}")
            } else {
                format!("[合并转发:{title}] {}", preview.join(" / "))
            }
        }
        ExportMessageContent::RedPacket { card }
        | ExportMessageContent::Transfer { card }
        | ExportMessageContent::Call { card }
        | ExportMessageContent::Location { card }
        | ExportMessageContent::MiniProgram { card } => {
            if let Some(sub) = card.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
                format!("[{}] {sub}", card.title)
            } else {
                format!("[{}]", card.title)
            }
        }
        ExportMessageContent::Unknown { summary, .. } => summary.clone(),
        ExportMessageContent::Image { .. }
        | ExportMessageContent::Video { .. }
        | ExportMessageContent::Emoji { .. } => msg.text.clone(),
    }
}

fn resolve_speaker_label(
    msg: &ExportMessageRecord,
    anonymize: bool,
    aliases: &mut HashMap<String, String>,
    peer_names: &mut Vec<(String, String)>,
) -> String {
    if msg.is_self {
        return if anonymize {
            "我方".to_owned()
        } else if msg.sender_name.trim().is_empty() {
            msg.sender_id.clone()
        } else {
            msg.sender_name.clone()
        };
    }

    let key = if msg.sender_id.trim().is_empty() {
        msg.sender_name.clone()
    } else {
        msg.sender_id.clone()
    };

    if !anonymize {
        return if msg.sender_name.trim().is_empty() {
            key
        } else {
            msg.sender_name.clone()
        };
    }

    if let Some(existing) = aliases.get(&key) {
        return existing.clone();
    }
    let idx = aliases.len();
    let suffix = char::from(b'A' + u8::try_from(idx % 26).unwrap_or(0));
    let label = if idx < 26 {
        format!("[参与者{suffix}]")
    } else {
        format!("[参与者{}]", idx + 1)
    };
    aliases.insert(key, label.clone());
    let real_name = msg.sender_name.trim();
    if !real_name.is_empty() && !peer_names.iter().any(|(n, _)| n == real_name) {
        peer_names.push((real_name.to_owned(), label.clone()));
    }
    label
}

#[allow(clippy::too_many_arguments)]
fn segment_and_merge_windows(
    account_id: &str,
    session_id: &str,
    session_title: &str,
    is_group: bool,
    messages: &[NormalizedMessageItem],
    gap_secs: i64,
    burst_secs: i64,
    max_turns: usize,
    min_turns: usize,
    merged_burst_counter: &mut usize,
) -> Vec<AiCorpusWindowEntry> {
    let mut windows = Vec::new();
    let mut cur_turns: Vec<AiCorpusTurn> = Vec::new();
    let mut cur_start_date = String::new();
    let mut cur_end_date = String::new();
    let mut last_msg_ts: Option<i64> = None;
    let mut cur_stats = PrivacyRedactionStats::default();
    let mut cur_msg_count = 0_usize;

    for msg in messages {
        let gap_exceeded = last_msg_ts.is_some_and(|prev| msg.timestamp - prev > gap_secs);
        let can_merge = !gap_exceeded
            && cur_turns.last().is_some_and(|last| {
                let same_role = (last.role == "assistant") == msg.is_self;
                same_role
                    && last.speaker_label == msg.speaker_label
                    && msg.timestamp - last.end_timestamp <= burst_secs
            });

        if can_merge && let Some(last) = cur_turns.last_mut() {
            last.content.push('\n');
            last.content.push_str(&msg.content);
            last.end_timestamp = msg.timestamp;
            last.merged_count += 1;
            *merged_burst_counter += 1;
            cur_stats.merge_from(&msg.redaction_stats);
            cur_msg_count += 1;
            cur_end_date.clone_from(&msg.date_ymd);
            last_msg_ts = Some(msg.timestamp);
            continue;
        }

        if (gap_exceeded || cur_turns.len() >= max_turns) && !cur_turns.is_empty() {
            if cur_turns.len() >= min_turns {
                windows.push(AiCorpusWindowEntry {
                    window: build_window(
                        account_id,
                        session_id,
                        session_title,
                        is_group,
                        &cur_start_date,
                        &cur_end_date,
                        std::mem::take(&mut cur_turns),
                    ),
                    source_message_count: cur_msg_count,
                    redaction_stats: std::mem::take(&mut cur_stats),
                });
            } else {
                cur_turns.clear();
                cur_stats = PrivacyRedactionStats::default();
            }
            cur_msg_count = 0;
        }

        if cur_turns.is_empty() {
            cur_start_date.clone_from(&msg.date_ymd);
        }
        cur_end_date.clone_from(&msg.date_ymd);
        let role = if msg.is_self { "assistant" } else { "user" }.to_owned();
        cur_turns.push(AiCorpusTurn {
            role,
            speaker_label: msg.speaker_label.clone(),
            content: msg.content.clone(),
            start_timestamp: msg.timestamp,
            end_timestamp: msg.timestamp,
            merged_count: 1,
        });
        cur_stats.merge_from(&msg.redaction_stats);
        cur_msg_count += 1;
        last_msg_ts = Some(msg.timestamp);
    }

    if cur_turns.len() >= min_turns {
        windows.push(AiCorpusWindowEntry {
            window: build_window(
                account_id,
                session_id,
                session_title,
                is_group,
                &cur_start_date,
                &cur_end_date,
                cur_turns,
            ),
            source_message_count: cur_msg_count,
            redaction_stats: cur_stats,
        });
    }

    windows
}

fn build_window(
    account_id: &str,
    session_id: &str,
    session_title: &str,
    is_group: bool,
    start_date: &str,
    end_date: &str,
    turns: Vec<AiCorpusTurn>,
) -> AiCorpusWindow {
    let mut tokens = 0_u64;
    for t in &turns {
        tokens = tokens.saturating_add(estimate_token_count(&t.content)).saturating_add(4);
    }
    AiCorpusWindow {
        account_id: account_id.to_owned(),
        session_id: session_id.to_owned(),
        session_title: session_title.to_owned(),
        is_group,
        start_date: start_date.to_owned(),
        end_date: end_date.to_owned(),
        turns,
        estimated_tokens: tokens,
    }
}

fn metadata_account_label(
    raw_account_id: &str,
    redact_wxids: bool,
    aliases: &mut HashMap<String, String>,
) -> String {
    if !redact_wxids {
        return raw_account_id.to_owned();
    }
    if let Some(existing) = aliases.get(raw_account_id) {
        return existing.clone();
    }
    let idx = aliases.len() + 1;
    let label = format!("account_{idx:02}");
    aliases.insert(raw_account_id.to_owned(), label.clone());
    label
}

fn collect_window_turn_bodies(w: &AiCorpusWindow) -> Vec<String> {
    w.turns
        .iter()
        .map(|t| {
            if w.is_group && t.role == "user" {
                format!("{}: {}", t.speaker_label, t.content)
            } else {
                t.content.clone()
            }
        })
        .collect()
}

fn write_chatml_jsonl(
    output_dir: &Path,
    sys_prompt: &str,
    options: &AiCorpusOptions,
    windows: &[AiCorpusWindow],
) -> Result<(PathBuf, usize), ExportError> {
    let mut acc_aliases: HashMap<String, String> = HashMap::new();
    let mut out = String::new();
    for w in windows {
        let mut rows = Vec::with_capacity(w.turns.len() + 1);
        rows.push(ChatMlMessageRow {
            role: "system",
            content: sys_prompt,
        });
        let owned_contents = collect_window_turn_bodies(w);
        for (turn, body) in w.turns.iter().zip(owned_contents.iter()) {
            rows.push(ChatMlMessageRow {
                role: &turn.role,
                content: body,
            });
        }
        let meta_acc = metadata_account_label(
            &w.account_id,
            options.redaction.redact_wxids,
            &mut acc_aliases,
        );
        let rec = ChatMlRecord {
            messages: rows,
            metadata: WindowManifestMeta {
                account_id: &meta_acc,
                session_title: &w.session_title,
                start_date: &w.start_date,
                end_date: &w.end_date,
                estimated_tokens: w.estimated_tokens,
            },
        };
        out.push_str(&serde_json::to_string(&rec)?);
        out.push('\n');
    }
    let path = output_dir.join("chatml.jsonl");
    write_bytes_atomic(&path, out.as_bytes())?;
    Ok((path, 1))
}

fn write_sharegpt_jsonl(
    output_dir: &Path,
    sys_prompt: &str,
    options: &AiCorpusOptions,
    windows: &[AiCorpusWindow],
) -> Result<(PathBuf, usize), ExportError> {
    let mut acc_aliases: HashMap<String, String> = HashMap::new();
    let mut out = String::new();
    for w in windows {
        let mut rows = Vec::with_capacity(w.turns.len() + 1);
        rows.push(ShareGptMessageRow {
            from: "system",
            value: sys_prompt,
        });
        let owned_contents = collect_window_turn_bodies(w);
        for (turn, body) in w.turns.iter().zip(owned_contents.iter()) {
            let from = if turn.role == "assistant" { "gpt" } else { "human" };
            rows.push(ShareGptMessageRow { from, value: body });
        }
        let meta_acc = metadata_account_label(
            &w.account_id,
            options.redaction.redact_wxids,
            &mut acc_aliases,
        );
        let rec = ShareGptRecord {
            conversations: rows,
            metadata: WindowManifestMeta {
                account_id: &meta_acc,
                session_title: &w.session_title,
                start_date: &w.start_date,
                end_date: &w.end_date,
                estimated_tokens: w.estimated_tokens,
            },
        };
        out.push_str(&serde_json::to_string(&rec)?);
        out.push('\n');
    }
    let path = output_dir.join("sharegpt.jsonl");
    write_bytes_atomic(&path, out.as_bytes())?;
    Ok((path, 1))
}

fn write_corpus_format_files(
    output_dir: &Path,
    options: &AiCorpusOptions,
    windows: &[AiCorpusWindow],
) -> Result<(PathBuf, usize), ExportError> {
    let sys_prompt = options
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("以下是经过离线脱敏和对话切窗处理的微信历史对话记录。");

    match options.format {
        AiCorpusFormat::ChatMlJsonl => write_chatml_jsonl(output_dir, sys_prompt, options, windows),
        AiCorpusFormat::ShareGptJsonl => {
            write_sharegpt_jsonl(output_dir, sys_prompt, options, windows)
        }
        AiCorpusFormat::PromptBundle => write_prompt_bundle(output_dir, sys_prompt, windows),
    }
}

fn write_prompt_bundle(
    output_dir: &Path,
    sys_prompt: &str,
    windows: &[AiCorpusWindow],
) -> Result<(PathBuf, usize), ExportError> {
    let mut by_session: BTreeMap<(&str, &str), Vec<&AiCorpusWindow>> = BTreeMap::new();
    for w in windows {
        by_session
            .entry((w.account_id.as_str(), w.session_id.as_str()))
            .or_default()
            .push(w);
    }

    let mut used_acc = HashSet::new();
    let mut acc_key_cache: HashMap<&str, String> = HashMap::new();
    let mut used_sess = HashSet::new();
    let mut readme = format!("# ChatFolio 离线 AI Prompt 语料包\n\n> 系统提示：{sys_prompt}\n\n");
    let mut files_written = 0_usize;

    for ((acc_id, sess_id), group_windows) in by_session {
        let acc_key = acc_key_cache
            .entry(acc_id)
            .or_insert_with(|| sanitize_account_key(acc_id, &mut used_acc))
            .clone();
        let sess_key = sanitize_session_key(sess_id, &mut used_sess);
        let sess_title = group_windows
            .first()
            .map_or("未知对话", |w| w.session_title.as_str());

        let mut part_idx = 1_usize;
        let mut cur_buf = format!("# {sess_title} (Part {part_idx})\n\n{sys_prompt}\n\n");
        let mut cur_tokens = estimate_token_count(&cur_buf);
        let mut part_has_windows = false;

        for w in group_windows {
            if part_has_windows && cur_tokens.saturating_add(w.estimated_tokens) > PROMPT_CHUNK_TARGET_TOKENS {
                let rel = format!("prompts/{acc_key}/{sess_key}_part{part_idx:02}.md");
                write_bytes_atomic(&output_dir.join(&rel), cur_buf.as_bytes())?;
                files_written += 1;
                let _ = writeln!(readme, "- [{sess_title} Part {part_idx}](./{rel}) (~{cur_tokens} tokens)");

                part_idx += 1;
                cur_buf = format!("# {sess_title} (Part {part_idx})\n\n");
                cur_tokens = estimate_token_count(&cur_buf);
            }

            let _ = write!(
                cur_buf,
                "## 对话窗口 {} ~ {} (~{} tokens)\n\n",
                w.start_date, w.end_date, w.estimated_tokens
            );
            for turn in &w.turns {
                let _ = write!(cur_buf, "**{}**: {}\n\n", turn.speaker_label, turn.content);
            }
            cur_tokens = cur_tokens.saturating_add(w.estimated_tokens);
            part_has_windows = true;
        }

        if part_has_windows {
            let rel = format!("prompts/{acc_key}/{sess_key}_part{part_idx:02}.md");
            write_bytes_atomic(&output_dir.join(&rel), cur_buf.as_bytes())?;
            files_written += 1;
            let _ = writeln!(readme, "- [{sess_title} Part {part_idx}](./{rel}) (~{cur_tokens} tokens)");
        }
    }

    let readme_path = output_dir.join("README.md");
    write_bytes_atomic(&readme_path, readme.as_bytes())?;
    files_written += 1;
    Ok((readme_path, files_written))
}

fn replace_literal_counted(text: &str, needle: &str, replacement: &str) -> (String, u64) {
    if needle.is_empty() || !text.contains(needle) {
        return (text.to_owned(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut count = 0_u64;
    while let Some(pos) = rest.find(needle) {
        out.push_str(&rest[..pos]);
        out.push_str(replacement);
        rest = &rest[pos + needle.len()..];
        count += 1;
    }
    out.push_str(rest);
    (out, count)
}

fn redact_http_urls(text: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        let rest = &bytes[idx..];
        let is_url = (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
            || (rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://"));
        let matched_len = if is_url {
            let mut end = idx;
            while end < bytes.len() {
                let ch = bytes[end];
                if ch.is_ascii_whitespace() || ch > 0x7F || matches!(ch, b'"' | b'\'' | b'<' | b'>' | b')' | b']') {
                    break;
                }
                end += 1;
            }
            Some(end - idx)
        } else {
            None
        };
        if let Some(len) = matched_len
            && len > 7
        {
            out.push_str("[链接]");
            idx += len;
            count += 1;
            continue;
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}

fn redact_wxid_tokens(text: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        let boundary_ok = idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        if boundary_ok
            && bytes.len().saturating_sub(idx) >= 5
            && bytes[idx..idx + 5].eq_ignore_ascii_case(b"wxid_")
        {
            let mut end = idx + 5;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-') {
                end += 1;
            }
            if end - idx >= 6 {
                out.push_str("[微信号]");
                idx = end;
                count += 1;
                continue;
            }
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}

fn redact_email_tokens(text: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        if is_email_char(bytes[idx]) {
            let mut end = idx;
            while end < bytes.len() && is_email_char(bytes[end]) {
                end += 1;
            }
            let slice = &text[idx..end];
            if is_plausible_email(slice) {
                out.push_str("[邮箱]");
                idx = end;
                count += 1;
                continue;
            }
            out.push_str(slice);
            idx = end;
            continue;
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}

fn is_email_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'@')
}

fn is_plausible_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.contains('.')
        && !domain.contains('@')
}

fn redact_cn_id_cards(text: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        if idx + 18 <= bytes.len() && bytes[idx].is_ascii_digit() && bytes[idx] != b'0' {
            let prev_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
            let next_ok = idx + 18 == bytes.len() || !bytes[idx + 18].is_ascii_alphanumeric();
            let first17 = bytes[idx..idx + 17].iter().all(u8::is_ascii_digit);
            let last = bytes[idx + 17];
            let last_ok = last.is_ascii_digit() || last == b'x' || last == b'X';
            if prev_ok && next_ok && first17 && last_ok {
                out.push_str("[身份证号]");
                idx += 18;
                count += 1;
                continue;
            }
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}

fn redact_digit_runs(text: &str, min_len: usize, max_len: usize, placeholder: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_digit() {
            let prev_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
            let mut end = idx;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            let len = end - idx;
            if prev_ok && next_ok && (min_len..=max_len).contains(&len) {
                out.push_str(placeholder);
                idx = end;
                count += 1;
                continue;
            }
            out.push_str(&text[idx..end]);
            idx = end;
            continue;
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}

fn redact_cn_mobile_phones(text: &str) -> (String, u64) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0_usize;
    let mut count = 0_u64;
    while idx < bytes.len() {
        if idx + 11 <= bytes.len() && bytes[idx] == b'1' && (b'3'..=b'9').contains(&bytes[idx + 1]) {
            let prev_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
            let next_ok = idx + 11 == bytes.len() || !bytes[idx + 11].is_ascii_alphanumeric();
            let all_digits = bytes[idx..idx + 11].iter().all(u8::is_ascii_digit);
            if prev_ok && next_ok && all_digits {
                out.push_str("[手机号]");
                idx += 11;
                count += 1;
                continue;
            }
        }
        let ch = text[idx..].chars().next().unwrap_or(' ');
        out.push(ch);
        idx += ch.len_utf8();
    }
    (out, count)
}
