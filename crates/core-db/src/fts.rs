//! 独立 `fts.db` 全文检索索引、轻量 `CJK` 预分词、防注入查询与原子重建引擎。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::error::DbError;
use crate::md5::md5_hex;
use crate::model::{
    ForwardedItem, MessageCursor, MessageKind, ParsedContent, RichMessageRecord,
};
use crate::reader::AccountDb;

/// `fts.db` 模式版本号。
pub const FTS_SCHEMA_VERSION: &str = "1";

/// 预分词器版本号（变更后应触发索引重建）。
pub const FTS_TOKENIZER_VERSION: &str = "cjk_char_alnum_v1";

/// 增量同步默认单批拉取消息条数。
pub const DEFAULT_FTS_BATCH_SIZE: usize = 500;

/// 全文检索默认返回条数。
pub const DEFAULT_FTS_SEARCH_LIMIT: usize = 50;

/// `MergedForward` 递归抽取文本字节上限（`16 KiB`）。
pub const MAX_MERGED_FORWARD_TEXT_BYTES: usize = 16 * 1024;

const MAX_SNIPPET_CHARS: usize = 160;
const SNIPPET_LEAD_CHARS: usize = 40;
const FTS_BUSY_TIMEOUT_MS: i64 = 5_000;

const META_SCHEMA_VERSION: &str = "schema_version";
const META_TOKENIZER_VERSION: &str = "tokenizer_version";
const META_ACCOUNT_ID: &str = "account_id";
const META_CURSOR_JSON: &str = "cursor_json";
const META_LAST_INDEXED_UNIX: &str = "last_indexed_unix";
const META_SCANNED_MESSAGE_COUNT: &str = "scanned_message_count";
const META_SOURCE_DB_FINGERPRINT: &str = "source_db_fingerprint";

static TMP_DB_SEQ: AtomicU64 = AtomicU64::new(0);

/// `fts.db` 只读状态摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsStatus {
    pub account_id: String,
    pub exists: bool,
    pub schema_version: Option<String>,
    pub tokenizer_version: Option<String>,
    pub indexed_messages: usize,
    pub scanned_messages: usize,
    pub table_watermarks_count: usize,
    pub db_byte_len: u64,
    pub last_indexed_unix: Option<i64>,
    pub source_db_fingerprint: Option<String>,
    pub current_source_fingerprint: Option<String>,
    pub needs_update: bool,
}

/// 索引同步 / 重建选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsSyncOptions {
    pub batch_size: usize,
    pub rebuild: bool,
}

impl Default for FtsSyncOptions {
    fn default() -> Self {
        Self {
            batch_size: DEFAULT_FTS_BATCH_SIZE,
            rebuild: false,
        }
    }
}

/// 索引同步执行阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtsSyncPhase {
    Preparing,
    Indexing,
    Validating,
    Finalizing,
    Completed,
    Cancelled,
}

/// 索引同步实时进度快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsSyncProgress {
    pub phase: FtsSyncPhase,
    pub scanned_messages: usize,
    pub indexed_messages: usize,
    pub batch_count: usize,
}

/// 索引同步 / 重建汇总报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsSyncReport {
    pub account_id: String,
    pub rebuilt: bool,
    pub cancelled: bool,
    pub batches_processed: usize,
    pub scanned_messages: usize,
    pub newly_indexed_messages: usize,
    pub total_indexed_messages: usize,
    pub last_indexed_unix: Option<i64>,
}

/// 全文检索结果排序方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtsSortOrder {
    #[default]
    TimestampDesc,
    Relevance,
}

/// 全文检索查询参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsQuery {
    pub query: String,
    pub session_id: Option<String>,
    pub sender_query: Option<String>,
    pub kind: Option<String>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub sort_by: FtsSortOrder,
    pub limit: usize,
    pub offset: usize,
}

impl Default for FtsQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            session_id: None,
            sender_query: None,
            kind: None,
            start_timestamp: None,
            end_timestamp: None,
            sort_by: FtsSortOrder::TimestampDesc,
            limit: DEFAULT_FTS_SEARCH_LIMIT,
            offset: 0,
        }
    }
}

/// 结构体安全高亮片段（严禁向前端输出裸 HTML）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtsSnippetSegment {
    pub text: String,
    pub highlighted: bool,
}

/// 单条全文检索命中记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FtsSearchHit {
    pub shard: String,
    pub local_id: i64,
    pub server_id: i64,
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub timestamp: i64,
    pub kind: String,
    pub snippet_segments: Vec<FtsSnippetSegment>,
    pub rank: f64,
}

/// 全文检索分页响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FtsSearchResult {
    pub total_hits: usize,
    pub has_more: bool,
    pub hits: Vec<FtsSearchHit>,
}

/// 独立 `fts.db` 全文检索索引管理器。
#[derive(Debug, Clone, Copy, Default)]
pub struct FtsIndex;

/// 校验 `account_id` 合法性，防止路径穿越污染工作区目录。
pub fn validate_account_id(account_id: &str) -> Result<(), DbError> {
    let trimmed = account_id.trim();
    if trimmed.is_empty()
        || trimmed != account_id
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return Err(DbError::InvalidArgument(format!(
            "非法 account_id `{account_id}`：不能包含空白边界、路径分隔符、冒号或控制字符"
        )));
    }
    Ok(())
}

/// 解析账号隔离 `fts.db` 路径：`<workspace_dir>/accounts/<account_id>/fts.db`。
pub fn fts_db_path(workspace_dir: &Path, account_id: &str) -> Result<PathBuf, DbError> {
    validate_account_id(account_id)?;
    Ok(workspace_dir
        .join("accounts")
        .join(account_id)
        .join("fts.db"))
}

/// 将 [`MessageKind`] 映射为稳定的小写蛇形类型标识（与前端/Tauri DTO 对齐）。
#[must_use]
pub const fn message_kind_key(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Text => "text",
        MessageKind::Image => "image",
        MessageKind::Voice => "voice",
        MessageKind::Video => "video",
        MessageKind::File => "file",
        MessageKind::Link => "link",
        MessageKind::Quote => "quote",
        MessageKind::MergedForward => "merged_forward",
        MessageKind::System => "system",
        MessageKind::Emoji => "emoji",
        MessageKind::RedPacket => "red_packet",
        MessageKind::Transfer => "transfer",
        MessageKind::Call => "call",
        MessageKind::Location => "location",
        MessageKind::MiniProgram => "mini_program",
        MessageKind::Unknown(_) => "unknown",
    }
}

/// 判断字符是否属于需要逐字拆分的 `CJK` / 假名 / 谚文区块。
#[must_use]
pub const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// 轻量 `CJK` 单字与连续字母数字预分词器（单空格拼接）。
#[must_use]
pub fn tokenize_for_fts(input: &str) -> String {
    tokenize_into_vec(input).join(" ")
}

fn tokenize_into_vec(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut alnum_buf = String::new();

    for ch in input.chars() {
        if is_cjk_char(ch) {
            if !alnum_buf.is_empty() {
                tokens.push(std::mem::take(&mut alnum_buf));
            }
            tokens.push(ch.to_string());
        } else if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                alnum_buf.push(lc);
            }
        } else if !alnum_buf.is_empty() {
            tokens.push(std::mem::take(&mut alnum_buf));
        }
    }

    if !alnum_buf.is_empty() {
        tokens.push(alnum_buf);
    }

    tokens
}

/// 构造防语法注入的 `SQLite FTS5 MATCH` 查询表达式；无有效 token 时返回 `None`。
#[must_use]
pub fn build_fts_match_query(raw_query: &str) -> Option<String> {
    let mut clauses = Vec::new();
    for fragment in raw_query.split_whitespace() {
        let tokens = tokenize_into_vec(fragment);
        if tokens.is_empty() {
            continue;
        }
        if tokens.len() == 1 {
            let clean = tokens[0].replace('"', "");
            if clean.is_empty() {
                continue;
            }
            let is_ascii_prefix =
                clean.chars().all(|c| c.is_ascii_alphanumeric()) && clean.chars().count() >= 2;
            if is_ascii_prefix {
                clauses.push(format!("\"{clean}\"*"));
            } else {
                clauses.push(format!("\"{clean}\""));
            }
        } else {
            let clean_tokens: Vec<String> = tokens
                .into_iter()
                .map(|t| t.replace('"', ""))
                .filter(|t| !t.is_empty())
                .collect();
            if clean_tokens.is_empty() {
                continue;
            }
            if clean_tokens.len() == 1 {
                let clean = &clean_tokens[0];
                let is_ascii_prefix =
                    clean.chars().all(|c| c.is_ascii_alphanumeric()) && clean.chars().count() >= 2;
                if is_ascii_prefix {
                    clauses.push(format!("\"{clean}\"*"));
                } else {
                    clauses.push(format!("\"{clean}\""));
                }
            } else {
                clauses.push(format!("\"{}\"", clean_tokens.join(" ")));
            }
        }
    }

    if clauses.is_empty() {
        None
    } else {
        Some(clauses.join(" "))
    }
}

/// 从富消息中抽取严格脱敏的可检索正文；严禁纳入 `ParsedContent::Image.aes_key` 或原始 `XML` 敏感属性。
#[must_use]
pub fn extract_searchable_text(msg: &RichMessageRecord) -> String {
    let mut parts: Vec<String> = Vec::new();
    match &msg.content {
        ParsedContent::Text { text } => {
            push_clean_fragment(&mut parts, text);
        }
        ParsedContent::Image { .. }
        | ParsedContent::Video { .. }
        | ParsedContent::Emoji { .. } => {}
        ParsedContent::Voice { transcript, .. } => {
            if let Some(text) = transcript {
                push_sanitized_fragment(&mut parts, text);
            }
        }
        ParsedContent::File { file_name, .. } => {
            push_clean_fragment(&mut parts, file_name);
        }
        ParsedContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            ..
        } => {
            push_sanitized_fragment(&mut parts, text);
            if let Some(sender) = quoted_sender {
                push_sanitized_fragment(&mut parts, sender);
            }
            push_sanitized_fragment(&mut parts, quoted_content);
        }
        ParsedContent::Link {
            title,
            description,
            source_name,
            ..
        } => {
            push_sanitized_fragment(&mut parts, title);
            if let Some(desc) = description {
                push_sanitized_fragment(&mut parts, desc);
            }
            if let Some(src) = source_name {
                push_sanitized_fragment(&mut parts, src);
            }
        }
        ParsedContent::MergedForward { title, items, .. } => {
            let mut merged = String::new();
            append_capped_fragment(&mut merged, title, MAX_MERGED_FORWARD_TEXT_BYTES);
            collect_forwarded_text(&mut merged, items, MAX_MERGED_FORWARD_TEXT_BYTES);
            if !merged.trim().is_empty() {
                parts.push(merged);
            }
        }
        ParsedContent::Card(card) => {
            push_sanitized_fragment(&mut parts, &card.title);
            if let Some(sub) = &card.subtitle {
                push_sanitized_fragment(&mut parts, sub);
            }
            for (k, v) in &card.details {
                if is_sensitive_detail_key(k) {
                    continue;
                }
                if contains_sensitive_xml_or_key_marker(k) || contains_sensitive_xml_or_key_marker(v) {
                    continue;
                }
                let kt = k.trim();
                let vt = v.trim();
                if !kt.is_empty() && !vt.is_empty() {
                    parts.push(format!("{kt}: {vt}"));
                } else if !vt.is_empty() {
                    parts.push(vt.to_owned());
                }
            }
        }
        ParsedContent::System { text } => {
            push_sanitized_fragment(&mut parts, text);
        }
        ParsedContent::Unknown { summary, .. } => {
            push_sanitized_fragment(&mut parts, summary);
        }
    }

    parts.join(" ")
}

fn push_clean_fragment(parts: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
}

fn push_sanitized_fragment(parts: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_sensitive_xml_or_key_marker(trimmed) {
        return;
    }
    parts.push(trimmed.to_owned());
}

fn is_sensitive_detail_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    lower.contains("aeskey")
        || lower.contains("aes_key")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("token")
        || lower.contains("cookie")
}

fn contains_sensitive_xml_or_key_marker(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("<msg")
        || lower.contains("</msg>")
        || lower.contains("<?xml")
        || lower.contains("<appmsg")
        || lower.contains("<recorditem")
        || lower.contains("<refermsg")
        || lower.contains("aeskey")
        || lower.contains("cdnthumbaeskey")
        || lower.contains("aes_key")
        || (lower.contains('<') && lower.contains('>') && lower.contains("md5="))
}

fn collect_forwarded_text(out: &mut String, items: &[ForwardedItem], cap_bytes: usize) {
    for item in items {
        if out.len() >= cap_bytes {
            return;
        }
        append_capped_fragment(out, &item.sender_name, cap_bytes);
        if out.len() >= cap_bytes {
            return;
        }
        append_capped_fragment(out, &item.summary, cap_bytes);
        if !item.children.is_empty() && out.len() < cap_bytes {
            collect_forwarded_text(out, &item.children, cap_bytes);
        }
    }
}

fn append_capped_fragment(out: &mut String, raw: &str, cap_bytes: usize) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_sensitive_xml_or_key_marker(trimmed) {
        return;
    }
    if out.len() >= cap_bytes {
        return;
    }
    let sep = if out.is_empty() { "" } else { " " };
    let remaining = cap_bytes.saturating_sub(out.len());
    if remaining <= sep.len() {
        return;
    }
    out.push_str(sep);
    let max_body = cap_bytes.saturating_sub(out.len());
    if trimmed.len() <= max_body {
        out.push_str(trimmed);
    } else {
        let mut end = max_body;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(slice) = trimmed.get(..end) {
            out.push_str(slice);
        }
    }
}

/// 基于 `raw_text` 与检索词构造安全的分段高亮列表（含有限上下文裁剪窗口）。
#[must_use]
pub fn build_snippet_segments(raw_text: &str, raw_query: &str) -> Vec<FtsSnippetSegment> {
    if raw_text.is_empty() {
        return Vec::new();
    }

    let units: Vec<(usize, usize, char)> = build_lower_units(raw_text);
    let mut intervals = collect_highlight_intervals(&units, raw_query);
    merge_intervals(&mut intervals);

    let char_bounds: Vec<usize> = raw_text.char_indices().map(|(idx, _)| idx).collect();
    let total_chars = char_bounds.len();

    let (win_start_char, win_end_char) = if total_chars <= MAX_SNIPPET_CHARS {
        (0, total_chars)
    } else if let Some(&(first_byte, _)) = intervals.first() {
        let first_char = char_bounds
            .partition_point(|&b| b < first_byte)
            .min(total_chars.saturating_sub(1));
        let start = first_char.saturating_sub(SNIPPET_LEAD_CHARS);
        let end = start.saturating_add(MAX_SNIPPET_CHARS).min(total_chars);
        (start, end)
    } else {
        (0, MAX_SNIPPET_CHARS.min(total_chars))
    };

    let win_start_byte = char_bounds.get(win_start_char).copied().unwrap_or(0);
    let win_end_byte = if win_end_char >= total_chars {
        raw_text.len()
    } else {
        char_bounds.get(win_end_char).copied().unwrap_or(raw_text.len())
    };

    let mut segments = Vec::new();
    if win_start_char > 0 {
        push_merged_segment(&mut segments, "...", false);
    }

    let mut cursor = win_start_byte;
    for (hl_start, hl_end) in intervals {
        if hl_end <= win_start_byte || hl_start >= win_end_byte {
            continue;
        }
        let clipped_start = hl_start.max(win_start_byte);
        let clipped_end = hl_end.min(win_end_byte);
        if clipped_start > cursor
            && let Some(plain) = raw_text.get(cursor..clipped_start)
        {
            push_merged_segment(&mut segments, plain, false);
        }
        if clipped_end > clipped_start
            && let Some(hl) = raw_text.get(clipped_start..clipped_end)
        {
            push_merged_segment(&mut segments, hl, true);
        }
        cursor = cursor.max(clipped_end);
    }

    if cursor < win_end_byte
        && let Some(tail) = raw_text.get(cursor..win_end_byte)
    {
        push_merged_segment(&mut segments, tail, false);
    }

    if win_end_char < total_chars {
        push_merged_segment(&mut segments, "...", false);
    }

    segments
}

fn build_lower_units(raw_text: &str) -> Vec<(usize, usize, char)> {
    let mut units = Vec::with_capacity(raw_text.len());
    for (byte_idx, ch) in raw_text.char_indices() {
        let byte_end = byte_idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            units.push((byte_idx, byte_end, lc));
        }
    }
    units
}

fn collect_highlight_intervals(
    units: &[(usize, usize, char)],
    raw_query: &str,
) -> Vec<(usize, usize)> {
    let mut intervals = Vec::new();
    for fragment in raw_query.split_whitespace() {
        let tokens = tokenize_into_vec(fragment);
        if tokens.is_empty() {
            continue;
        }
        let token_chars: Vec<Vec<char>> = tokens
            .iter()
            .map(|t| t.chars().collect())
            .filter(|chars: &Vec<char>| !chars.is_empty())
            .collect();
        if token_chars.is_empty() {
            continue;
        }

        if token_chars.len() == 1 {
            let tok = &token_chars[0];
            let require_word_start = tok.len() >= 2 && tok.iter().all(char::is_ascii_alphanumeric);
            let mut idx = 0_usize;
            while idx + tok.len() <= units.len() {
                if require_word_start && idx > 0 && is_same_alnum_word_char(units[idx - 1].2) {
                    idx += 1;
                    continue;
                }
                if units_match_chars(units, idx, tok) {
                    let start_byte = units[idx].0;
                    let end_byte = units[idx + tok.len() - 1].1;
                    intervals.push((start_byte, end_byte));
                    idx += tok.len();
                } else {
                    idx += 1;
                }
            }
        } else {
            let mut idx = 0_usize;
            while idx < units.len() {
                if let Some((start_byte, end_byte, next_idx)) =
                    match_phrase_at(units, idx, &token_chars)
                {
                    intervals.push((start_byte, end_byte));
                    idx = next_idx.max(idx + 1);
                } else {
                    idx += 1;
                }
            }
        }
    }
    intervals
}

fn is_same_alnum_word_char(ch: char) -> bool {
    !is_cjk_char(ch) && ch.is_alphanumeric()
}

fn units_match_chars(units: &[(usize, usize, char)], start: usize, target: &[char]) -> bool {
    if start + target.len() > units.len() {
        return false;
    }
    for (offset, &want) in target.iter().enumerate() {
        if units[start + offset].2 != want {
            return false;
        }
    }
    true
}

fn match_phrase_at(
    units: &[(usize, usize, char)],
    start: usize,
    tokens: &[Vec<char>],
) -> Option<(usize, usize, usize)> {
    let first = tokens.first()?;
    if first.iter().all(|c| !is_cjk_char(*c) && c.is_alphanumeric())
        && start > 0
        && is_same_alnum_word_char(units[start - 1].2)
    {
        return None;
    }
    if !units_match_chars(units, start, first) {
        return None;
    }

    let start_byte = units[start].0;
    let mut pos = start + first.len();
    let mut last_end_byte = units[pos - 1].1;

    for tok in &tokens[1..] {
        while pos < units.len() {
            let ch = units[pos].2;
            if is_cjk_char(ch) || ch.is_alphanumeric() {
                break;
            }
            pos += 1;
        }
        if !units_match_chars(units, pos, tok) {
            return None;
        }
        pos += tok.len();
        last_end_byte = units[pos - 1].1;
    }

    if let Some(last_tok) = tokens.last()
        && last_tok
            .iter()
            .all(|c| !is_cjk_char(*c) && c.is_alphanumeric())
        && pos < units.len()
        && is_same_alnum_word_char(units[pos].2)
    {
        return None;
    }

    Some((start_byte, last_end_byte, pos))
}

fn merge_intervals(intervals: &mut Vec<(usize, usize)>) {
    if intervals.len() <= 1 {
        return;
    }
    intervals.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut write_idx = 0_usize;
    for read_idx in 1..intervals.len() {
        let next = intervals[read_idx];
        if next.0 <= intervals[write_idx].1 {
            intervals[write_idx].1 = intervals[write_idx].1.max(next.1);
        } else {
            write_idx += 1;
            intervals[write_idx] = next;
        }
    }
    intervals.truncate(write_idx + 1);
}

fn push_merged_segment(segments: &mut Vec<FtsSnippetSegment>, text: &str, highlighted: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = segments.last_mut()
        && last.highlighted == highlighted
    {
        last.text.push_str(text);
        return;
    }
    segments.push(FtsSnippetSegment {
        text: text.to_owned(),
        highlighted,
    });
}

/// 根据明文库 `message_*.db` 与 `contact.db` 文件元信息计算只读源库指纹。
pub fn compute_source_db_fingerprint(db: &AccountDb) -> Result<String, DbError> {
    let inv = db.inventory();
    let mut entries: Vec<(String, &Path)> = inv
        .message_shards
        .iter()
        .map(|(name, path)| (name.clone(), path.as_path()))
        .collect();
    if let Some(contact) = inv.contact_db.as_deref() {
        entries.push(("contact.db".to_owned(), contact));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut summary = String::new();
    for (name, path) in entries {
        let meta = fs::metadata(path)?;
        let len = meta.len();
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0_u128, |d| d.as_nanos());
        let _ = writeln!(summary, "{name}:{len}:{mtime_nanos}");
    }
    Ok(md5_hex(summary.as_bytes()))
}

impl FtsIndex {
    /// 解析账号隔离 `fts.db` 文件路径。
    pub fn db_path(workspace_dir: &Path, account_id: &str) -> Result<PathBuf, DbError> {
        fts_db_path(workspace_dir, account_id)
    }

    /// 以严格只读方式探测 `fts.db` 状态（不主动创建空库文件）。
    pub fn status_readonly(
        workspace_dir: &Path,
        account_id: &str,
        db: Option<&AccountDb>,
    ) -> Result<FtsStatus, DbError> {
        let fts_path = fts_db_path(workspace_dir, account_id)?;
        let current_source_fingerprint = db.map(compute_source_db_fingerprint).transpose()?;

        if !fts_path.is_file() {
            return Ok(FtsStatus {
                account_id: account_id.to_owned(),
                exists: false,
                schema_version: None,
                tokenizer_version: None,
                indexed_messages: 0,
                scanned_messages: 0,
                table_watermarks_count: 0,
                db_byte_len: 0,
                last_indexed_unix: None,
                source_db_fingerprint: None,
                current_source_fingerprint,
                needs_update: true,
            });
        }

        let db_byte_len = fs::metadata(&fts_path).map_or(0, |m| m.len());
        let conn = open_fts_readonly(&fts_path)?;
        let meta = read_fts_meta_map(&conn)?;
        let schema_version = meta.get(META_SCHEMA_VERSION).cloned();
        let tokenizer_version = meta.get(META_TOKENIZER_VERSION).cloned();
        let scanned_messages = meta
            .get(META_SCANNED_MESSAGE_COUNT)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let last_indexed_unix = meta
            .get(META_LAST_INDEXED_UNIX)
            .and_then(|s| s.parse::<i64>().ok());
        let source_db_fingerprint = meta
            .get(META_SOURCE_DB_FINGERPRINT)
            .filter(|s| !s.is_empty())
            .cloned();
        let table_watermarks_count = meta
            .get(META_CURSOR_JSON)
            .and_then(|raw| serde_json::from_str::<Option<MessageCursor>>(raw).ok())
            .flatten()
            .map_or(0, |c| c.table_watermarks.len());

        let indexed_count_i64: i64 = conn
            .query_row("SELECT COUNT(*) FROM fts_docs", [], |row| row.get(0))
            .unwrap_or(0);
        let indexed_messages = usize::try_from(indexed_count_i64).unwrap_or(0);

        let version_mismatch = schema_version.as_deref() != Some(FTS_SCHEMA_VERSION)
            || tokenizer_version.as_deref() != Some(FTS_TOKENIZER_VERSION);
        let fp_mismatch = match (&current_source_fingerprint, &source_db_fingerprint) {
            (Some(curr), Some(saved)) => curr != saved,
            (Some(_), None) => true,
            (None, _) => false,
        };

        Ok(FtsStatus {
            account_id: account_id.to_owned(),
            exists: true,
            schema_version,
            tokenizer_version,
            indexed_messages,
            scanned_messages,
            table_watermarks_count,
            db_byte_len,
            last_indexed_unix,
            source_db_fingerprint,
            current_source_fingerprint,
            needs_update: version_mismatch || fp_mismatch,
        })
    }

    /// 以严格只读方式执行全文检索（`fts.db` 不存在或无有效 token 时直接返回空结果，不建空库）。
    pub fn search_readonly(
        workspace_dir: &Path,
        account_id: &str,
        query: &FtsQuery,
    ) -> Result<FtsSearchResult, DbError> {
        let fts_path = fts_db_path(workspace_dir, account_id)?;
        if !fts_path.is_file() {
            return Ok(empty_search_result());
        }

        let body_trimmed = query.query.trim();
        let Some(match_expr) = build_combined_match_expr(body_trimmed, query.sender_query.as_deref())
        else {
            return Ok(empty_search_result());
        };

        let conn = open_fts_readonly(&fts_path)?;
        let (conditions, mut params) = build_search_filters(match_expr, query);
        let where_sql = conditions.join(" AND ");
        let count_sql = format!(
            "SELECT COUNT(*) FROM fts_messages JOIN fts_docs AS d ON d.doc_id = fts_messages.rowid WHERE {where_sql}"
        );
        let total_hits_i64: i64 =
            conn.query_row(&count_sql, params_from_iter(params.iter()), |row| row.get(0))?;
        let total_hits = usize::try_from(total_hits_i64).unwrap_or(0);

        if query.limit == 0 || query.offset >= total_hits {
            return Ok(FtsSearchResult {
                total_hits,
                has_more: query.offset < total_hits,
                hits: Vec::new(),
            });
        }

        let hits = fetch_search_hits(
            &conn,
            &where_sql,
            query.sort_by,
            query.limit,
            query.offset,
            body_trimmed,
            &mut params,
        )?;
        let has_more = query.offset.saturating_add(hits.len()) < total_hits;

        Ok(FtsSearchResult {
            total_hits,
            has_more,
            hits,
        })
    }

    /// 消费 `AccountDb::read_messages_after_cursor` 增量追加索引并支持协作式取消与断点续建。
    pub fn sync_incremental(
        workspace_dir: &Path,
        account_id: &str,
        db: &AccountDb,
        options: &FtsSyncOptions,
        cancel: Option<&AtomicBool>,
        progress: Option<&dyn Fn(FtsSyncProgress)>,
    ) -> Result<FtsSyncReport, DbError> {
        let fts_path = fts_db_path(workspace_dir, account_id)?;
        if let Some(parent) = fts_path.parent() {
            fs::create_dir_all(parent)?;
        }

        if needs_version_rebuild(&fts_path, account_id)? {
            return Self::rebuild_atomic(workspace_dir, account_id, db, options, cancel, progress);
        }

        let current_fp = compute_source_db_fingerprint(db)?;
        let mut conn = open_fts_readwrite(&fts_path)?;
        init_fts_schema(&conn)?;

        let (initial_cursor, initial_scanned, initial_indexed) = load_resume_state(&conn)?;
        let batch_size = options.batch_size.max(1);
        let outcome = run_cursor_indexing_loop(
            &mut conn,
            account_id,
            db,
            batch_size,
            &current_fp,
            initial_cursor,
            initial_scanned,
            initial_indexed,
            cancel,
            progress,
        )?;

        finalize_incremental_sync(
            &mut conn,
            account_id,
            &current_fp,
            &outcome,
            progress,
        )
    }

    /// 使用同目录排他临时库 + `PRAGMA quick_check` + 清理旧 `-wal/-shm` + 原子 `rename` 重建 `fts.db`。
    pub fn rebuild_atomic(
        workspace_dir: &Path,
        account_id: &str,
        db: &AccountDb,
        options: &FtsSyncOptions,
        cancel: Option<&AtomicBool>,
        progress: Option<&dyn Fn(FtsSyncProgress)>,
    ) -> Result<FtsSyncReport, DbError> {
        let fts_path = fts_db_path(workspace_dir, account_id)?;
        let Some(parent) = fts_path.parent() else {
            return Err(DbError::InvalidArgument("无效 fts.db 父目录".to_owned()));
        };
        fs::create_dir_all(parent)?;

        let tmp_path = create_exclusive_temp_db(parent)?;
        let mut cleanup = TempDbCleanupGuard::new(tmp_path.clone());

        let current_fp = compute_source_db_fingerprint(db)?;
        let mut conn = open_fts_readwrite(&tmp_path)?;
        init_fts_schema(&conn)?;

        let batch_size = options.batch_size.max(1);
        let outcome = run_cursor_indexing_loop(
            &mut conn,
            account_id,
            db,
            batch_size,
            &current_fp,
            None,
            0,
            0,
            cancel,
            progress,
        )?;

        if outcome.cancelled {
            drop(conn);
            cleanup.cleanup_now();
            emit_progress(
                progress,
                FtsSyncPhase::Cancelled,
                outcome.scanned_messages,
                outcome.total_indexed_messages,
                outcome.batches_processed,
            );
            return Ok(FtsSyncReport {
                account_id: account_id.to_owned(),
                rebuilt: false,
                cancelled: true,
                batches_processed: outcome.batches_processed,
                scanned_messages: outcome.scanned_messages,
                newly_indexed_messages: 0,
                total_indexed_messages: 0,
                last_indexed_unix: outcome.last_indexed_unix,
            });
        }

        let now_unix = ensure_empty_meta_initialized(&mut conn, account_id, &current_fp, &outcome)?;
        emit_progress(
            progress,
            FtsSyncPhase::Validating,
            outcome.scanned_messages,
            outcome.total_indexed_messages,
            outcome.batches_processed,
        );
        verify_quick_check(&conn)?;

        emit_progress(
            progress,
            FtsSyncPhase::Finalizing,
            outcome.scanned_messages,
            outcome.total_indexed_messages,
            outcome.batches_processed,
        );
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        drop(conn);

        remove_sqlite_sidecars(&tmp_path);
        remove_sqlite_sidecars(&fts_path);
        fs::rename(&tmp_path, &fts_path)?;
        cleanup.disarm();

        emit_progress(
            progress,
            FtsSyncPhase::Completed,
            outcome.scanned_messages,
            outcome.total_indexed_messages,
            outcome.batches_processed,
        );

        Ok(FtsSyncReport {
            account_id: account_id.to_owned(),
            rebuilt: true,
            cancelled: false,
            batches_processed: outcome.batches_processed,
            scanned_messages: outcome.scanned_messages,
            newly_indexed_messages: outcome.newly_indexed_messages,
            total_indexed_messages: outcome.total_indexed_messages,
            last_indexed_unix: now_unix,
        })
    }

    /// 按 `options.rebuild` 自动分派增量追加或原子全量重建。
    pub fn sync(
        workspace_dir: &Path,
        account_id: &str,
        db: &AccountDb,
        options: &FtsSyncOptions,
        cancel: Option<&AtomicBool>,
        progress: Option<&dyn Fn(FtsSyncProgress)>,
    ) -> Result<FtsSyncReport, DbError> {
        if options.rebuild {
            Self::rebuild_atomic(workspace_dir, account_id, db, options, cancel, progress)
        } else {
            Self::sync_incremental(workspace_dir, account_id, db, options, cancel, progress)
        }
    }
}

fn build_combined_match_expr(body_trimmed: &str, sender_query: Option<&str>) -> Option<String> {
    let body_match = if body_trimmed.is_empty() {
        None
    } else {
        Some(build_fts_match_query(body_trimmed)?)
    };
    let sender_trimmed = sender_query.map(str::trim).filter(|s| !s.is_empty());
    let sender_match = match sender_trimmed {
        Some(sq) => Some(build_fts_match_query(sq)?),
        None => None,
    };

    match (body_match, sender_match) {
        (Some(bm), Some(sm)) => Some(format!("tokens : ({bm}) AND sender_tokens : ({sm})")),
        (Some(bm), None) => Some(format!("tokens : ({bm})")),
        (None, Some(sm)) => Some(format!("sender_tokens : ({sm})")),
        (None, None) => None,
    }
}

fn build_search_filters(match_expr: String, query: &FtsQuery) -> (Vec<String>, Vec<Value>) {
    let mut params: Vec<Value> = vec![Value::Text(match_expr)];
    let mut conditions: Vec<String> = vec!["fts_messages MATCH ?1".to_owned()];

    if let Some(session_id) = query
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(Value::Text(session_id.to_owned()));
        conditions.push(format!("d.session_id = ?{}", params.len()));
    }
    if let Some(kind) = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(Value::Text(kind.to_ascii_lowercase()));
        conditions.push(format!("d.kind = ?{}", params.len()));
    }
    if let Some(start_ts) = query.start_timestamp {
        params.push(Value::Integer(start_ts));
        conditions.push(format!("d.timestamp >= ?{}", params.len()));
    }
    if let Some(end_ts) = query.end_timestamp {
        params.push(Value::Integer(end_ts));
        conditions.push(format!("d.timestamp <= ?{}", params.len()));
    }
    (conditions, params)
}

fn fetch_search_hits(
    conn: &Connection,
    where_sql: &str,
    sort_by: FtsSortOrder,
    limit: usize,
    offset: usize,
    body_trimmed: &str,
    params: &mut Vec<Value>,
) -> Result<Vec<FtsSearchHit>, DbError> {
    let order_sql = match sort_by {
        FtsSortOrder::TimestampDesc => "d.timestamp DESC, d.local_id DESC, d.shard ASC",
        FtsSortOrder::Relevance => "bm25(fts_messages) ASC, d.timestamp DESC, d.local_id DESC",
    };

    let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
    let offset_i64 = i64::try_from(offset).unwrap_or(i64::MAX);
    params.push(Value::Integer(limit_i64));
    let p_limit = params.len();
    params.push(Value::Integer(offset_i64));
    let p_offset = params.len();

    let select_sql = format!(
        "SELECT d.shard, d.local_id, d.server_id, d.session_id, d.sender_id, d.sender_name, d.timestamp, d.kind, d.raw_text, bm25(fts_messages) \
         FROM fts_messages JOIN fts_docs AS d ON d.doc_id = fts_messages.rowid \
         WHERE {where_sql} ORDER BY {order_sql} LIMIT ?{p_limit} OFFSET ?{p_offset}"
    );

    let mut stmt = conn.prepare(&select_sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        let raw_text: String = row.get(8)?;
        Ok(FtsSearchHit {
            shard: row.get(0)?,
            local_id: row.get(1)?,
            server_id: row.get(2)?,
            session_id: row.get(3)?,
            sender_id: row.get(4)?,
            sender_name: row.get(5)?,
            timestamp: row.get(6)?,
            kind: row.get(7)?,
            snippet_segments: build_snippet_segments(&raw_text, body_trimmed),
            rank: row.get(9)?,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

fn needs_version_rebuild(fts_path: &Path, account_id: &str) -> Result<bool, DbError> {
    if !fts_path.is_file() {
        return Ok(false);
    }
    let ro_conn = open_fts_readonly(fts_path)?;
    let meta = read_fts_meta_map(&ro_conn)?;
    if let Some(existing_account) = meta.get(META_ACCOUNT_ID)
        && existing_account != account_id
    {
        return Err(DbError::SchemaMismatch {
            db: "fts.db".to_owned(),
            detail: format!(
                "fts.db account_id `{existing_account}` 与目标账号 `{account_id}` 不一致"
            ),
        });
    }
    let version_ok = meta.get(META_SCHEMA_VERSION).map(String::as_str) == Some(FTS_SCHEMA_VERSION)
        && meta.get(META_TOKENIZER_VERSION).map(String::as_str) == Some(FTS_TOKENIZER_VERSION);
    Ok(!meta.is_empty() && !version_ok)
}

fn load_resume_state(conn: &Connection) -> Result<(Option<MessageCursor>, usize, usize), DbError> {
    let meta = read_fts_meta_map(conn)?;
    let initial_cursor = meta
        .get(META_CURSOR_JSON)
        .and_then(|raw| serde_json::from_str::<Option<MessageCursor>>(raw).ok())
        .flatten();
    let initial_scanned = meta
        .get(META_SCANNED_MESSAGE_COUNT)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let initial_indexed_i64: i64 =
        conn.query_row("SELECT COUNT(*) FROM fts_docs", [], |row| row.get(0))?;
    let initial_indexed = usize::try_from(initial_indexed_i64).unwrap_or(0);
    Ok((initial_cursor, initial_scanned, initial_indexed))
}

fn finalize_incremental_sync(
    conn: &mut Connection,
    account_id: &str,
    current_fp: &str,
    outcome: &CursorLoopOutcome,
    progress: Option<&dyn Fn(FtsSyncProgress)>,
) -> Result<FtsSyncReport, DbError> {
    if outcome.batches_processed == 0 && !outcome.cancelled {
        let now_unix = current_unix_timestamp();
        let tx = conn.transaction()?;
        upsert_fts_meta(
            &tx,
            account_id,
            outcome.cursor.as_ref(),
            outcome.scanned_messages,
            current_fp,
            now_unix,
        )?;
        tx.commit()?;
        emit_progress(
            progress,
            FtsSyncPhase::Completed,
            outcome.scanned_messages,
            outcome.total_indexed_messages,
            0,
        );
        return Ok(FtsSyncReport {
            account_id: account_id.to_owned(),
            rebuilt: false,
            cancelled: false,
            batches_processed: 0,
            scanned_messages: outcome.scanned_messages,
            newly_indexed_messages: 0,
            total_indexed_messages: outcome.total_indexed_messages,
            last_indexed_unix: Some(now_unix),
        });
    }

    let final_phase = if outcome.cancelled {
        FtsSyncPhase::Cancelled
    } else {
        FtsSyncPhase::Completed
    };
    emit_progress(
        progress,
        final_phase,
        outcome.scanned_messages,
        outcome.total_indexed_messages,
        outcome.batches_processed,
    );

    Ok(FtsSyncReport {
        account_id: account_id.to_owned(),
        rebuilt: false,
        cancelled: outcome.cancelled,
        batches_processed: outcome.batches_processed,
        scanned_messages: outcome.scanned_messages,
        newly_indexed_messages: outcome.newly_indexed_messages,
        total_indexed_messages: outcome.total_indexed_messages,
        last_indexed_unix: outcome.last_indexed_unix,
    })
}

fn create_exclusive_temp_db(parent: &Path) -> Result<PathBuf, DbError> {
    let seq = TMP_DB_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".fts.{}.{seq}.tmp.db", std::process::id()));
    let _exclusive = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;
    Ok(tmp_path)
}

fn ensure_empty_meta_initialized(
    conn: &mut Connection,
    account_id: &str,
    current_fp: &str,
    outcome: &CursorLoopOutcome,
) -> Result<Option<i64>, DbError> {
    if outcome.batches_processed != 0 {
        return Ok(outcome.last_indexed_unix);
    }
    let ts = current_unix_timestamp();
    let tx = conn.transaction()?;
    upsert_fts_meta(&tx, account_id, None, 0, current_fp, ts)?;
    tx.commit()?;
    Ok(Some(ts))
}

fn emit_progress(
    progress: Option<&dyn Fn(FtsSyncProgress)>,
    phase: FtsSyncPhase,
    scanned_messages: usize,
    indexed_messages: usize,
    batch_count: usize,
) {
    if let Some(cb) = progress {
        cb(FtsSyncProgress {
            phase,
            scanned_messages,
            indexed_messages,
            batch_count,
        });
    }
}

struct CursorLoopOutcome {
    cursor: Option<MessageCursor>,
    cancelled: bool,
    batches_processed: usize,
    scanned_messages: usize,
    newly_indexed_messages: usize,
    total_indexed_messages: usize,
    last_indexed_unix: Option<i64>,
}

#[allow(clippy::too_many_arguments)]
fn run_cursor_indexing_loop(
    conn: &mut Connection,
    account_id: &str,
    db: &AccountDb,
    batch_size: usize,
    source_fp: &str,
    initial_cursor: Option<MessageCursor>,
    initial_scanned: usize,
    initial_indexed: usize,
    cancel: Option<&AtomicBool>,
    progress: Option<&dyn Fn(FtsSyncProgress)>,
) -> Result<CursorLoopOutcome, DbError> {
    let mut cursor = initial_cursor;
    let mut scanned_messages = initial_scanned;
    let mut total_indexed_messages = initial_indexed;
    let mut newly_indexed_messages = 0_usize;
    let mut batches_processed = 0_usize;
    let mut last_indexed_unix = None;
    let mut cancelled = false;

    emit_progress(
        progress,
        FtsSyncPhase::Preparing,
        scanned_messages,
        total_indexed_messages,
        0,
    );

    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled = true;
            break;
        }

        let batch = db.read_messages_after_cursor(cursor.as_ref(), batch_size)?;
        if batch.messages.is_empty() {
            break;
        }

        let tx = conn.transaction()?;
        let batch_indexed = index_batch_into_tx(&tx, &batch.messages)?;
        scanned_messages += batch.messages.len();
        newly_indexed_messages += batch_indexed;
        total_indexed_messages += batch_indexed;

        cursor = batch.next_cursor;
        let now_unix = current_unix_timestamp();
        upsert_fts_meta(
            &tx,
            account_id,
            cursor.as_ref(),
            scanned_messages,
            source_fp,
            now_unix,
        )?;
        tx.commit()?;

        last_indexed_unix = Some(now_unix);
        batches_processed += 1;

        emit_progress(
            progress,
            FtsSyncPhase::Indexing,
            scanned_messages,
            total_indexed_messages,
            batches_processed,
        );

        if !batch.has_more {
            break;
        }
    }

    Ok(CursorLoopOutcome {
        cursor,
        cancelled,
        batches_processed,
        scanned_messages,
        newly_indexed_messages,
        total_indexed_messages,
        last_indexed_unix,
    })
}

fn index_batch_into_tx(
    tx: &rusqlite::Transaction<'_>,
    messages: &[RichMessageRecord],
) -> Result<usize, DbError> {
    let mut insert_doc = tx.prepare_cached(
        "INSERT OR IGNORE INTO fts_docs \
         (shard, local_id, server_id, session_id, sender_id, sender_name, timestamp, kind, raw_text) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut insert_fts = tx.prepare_cached(
        "INSERT INTO fts_messages (rowid, tokens, sender_tokens) VALUES (?1, ?2, ?3)",
    )?;

    let mut newly_indexed = 0_usize;
    for msg in messages {
        let raw_text = extract_searchable_text(msg);
        if raw_text.trim().is_empty() {
            continue;
        }
        let tokens = tokenize_for_fts(&raw_text);
        if tokens.is_empty() {
            continue;
        }
        let sender_raw = if msg.record.sender_name == msg.record.sender_id
            || msg.record.sender_id.is_empty()
        {
            msg.record.sender_name.clone()
        } else {
            format!("{} {}", msg.record.sender_name, msg.record.sender_id)
        };
        let sender_tokens = tokenize_for_fts(&sender_raw);
        let kind = message_kind_key(msg.record.kind);

        let inserted = insert_doc.execute(rusqlite::params![
            msg.shard,
            msg.record.local_id,
            msg.record.server_id,
            msg.record.session_id,
            msg.record.sender_id,
            msg.record.sender_name,
            msg.record.timestamp,
            kind,
            raw_text,
        ])?;

        if inserted > 0 {
            let doc_id = tx.last_insert_rowid();
            insert_fts.execute(rusqlite::params![doc_id, tokens, sender_tokens])?;
            newly_indexed += 1;
        }
    }
    Ok(newly_indexed)
}

fn empty_search_result() -> FtsSearchResult {
    FtsSearchResult {
        total_hits: 0,
        has_more: false,
        hits: Vec::new(),
    }
}

fn open_fts_readonly(path: &Path) -> Result<Connection, DbError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.pragma_update(None, "query_only", true)?;
    conn.pragma_update(None, "busy_timeout", FTS_BUSY_TIMEOUT_MS)?;
    Ok(conn)
}

fn open_fts_readwrite(path: &Path) -> Result<Connection, DbError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = {FTS_BUSY_TIMEOUT_MS};"
    ))?;
    Ok(conn)
}

fn init_fts_schema(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS fts_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS fts_docs (
            doc_id INTEGER PRIMARY KEY AUTOINCREMENT,
            shard TEXT NOT NULL,
            local_id INTEGER NOT NULL,
            server_id INTEGER NOT NULL,
            session_id TEXT NOT NULL,
            sender_id TEXT NOT NULL,
            sender_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            kind TEXT NOT NULL,
            raw_text TEXT NOT NULL,
            UNIQUE(shard, local_id)
        );
        CREATE INDEX IF NOT EXISTS idx_fts_docs_session_ts ON fts_docs(session_id, timestamp DESC);
        CREATE INDEX IF NOT EXISTS idx_fts_docs_ts ON fts_docs(timestamp DESC);
        CREATE VIRTUAL TABLE IF NOT EXISTS fts_messages USING fts5(
            tokens,
            sender_tokens,
            tokenize = 'unicode61 remove_diacritics 0'
        );",
    )?;
    Ok(())
}

fn read_fts_meta_map(conn: &Connection) -> Result<BTreeMap<String, String>, DbError> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'fts_meta'",
        [],
        |row| row.get(0),
    )?;
    if exists == 0 {
        return Ok(BTreeMap::new());
    }
    let mut stmt = conn.prepare("SELECT key, value FROM fts_meta")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut map = BTreeMap::new();
    for item in rows {
        let (k, v) = item?;
        map.insert(k, v);
    }
    Ok(map)
}

fn upsert_fts_meta(
    conn: &Connection,
    account_id: &str,
    cursor: Option<&MessageCursor>,
    scanned_messages: usize,
    source_fp: &str,
    last_indexed_unix: i64,
) -> Result<(), DbError> {
    let cursor_json = serde_json::to_string(&cursor)?;
    let scanned_str = scanned_messages.to_string();
    let ts_str = last_indexed_unix.to_string();

    let pairs = [
        (META_SCHEMA_VERSION, FTS_SCHEMA_VERSION),
        (META_TOKENIZER_VERSION, FTS_TOKENIZER_VERSION),
        (META_ACCOUNT_ID, account_id),
        (META_CURSOR_JSON, cursor_json.as_str()),
        (META_LAST_INDEXED_UNIX, ts_str.as_str()),
        (META_SCANNED_MESSAGE_COUNT, scanned_str.as_str()),
        (META_SOURCE_DB_FINGERPRINT, source_fp),
    ];

    let mut stmt = conn.prepare_cached(
        "INSERT INTO fts_meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )?;
    for (k, v) in pairs {
        stmt.execute([k, v])?;
    }
    Ok(())
}

fn verify_quick_check(conn: &Connection) -> Result<(), DbError> {
    let mut stmt = conn.prepare("PRAGMA quick_check")?;
    let results: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if results.len() != 1 || results[0] != "ok" {
        return Err(DbError::SchemaMismatch {
            db: "fts.db".to_owned(),
            detail: format!("quick_check 校验失败: {}", results.join("; ")),
        });
    }
    Ok(())
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn remove_file_if_exists(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != ErrorKind::NotFound
    {
        // 清理附属副作用文件失败时不覆盖主流程错误
    }
}

fn remove_sqlite_sidecars(db_path: &Path) {
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    remove_file_if_exists(Path::new(&wal));

    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    remove_file_if_exists(Path::new(&shm));
}

struct TempDbCleanupGuard {
    path: PathBuf,
    active: bool,
}

impl TempDbCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }

    fn cleanup_now(&mut self) {
        if self.active {
            remove_sqlite_sidecars(&self.path);
            remove_file_if_exists(&self.path);
            self.active = false;
        }
    }
}

impl Drop for TempDbCleanupGuard {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardCategory, InfoCard, MessageRecord};

    fn dummy_rich(content: ParsedContent, kind: MessageKind) -> RichMessageRecord {
        RichMessageRecord {
            record: MessageRecord {
                local_id: 1,
                server_id: 100,
                session_id: "wxid_synthetic_alice".to_owned(),
                sender_id: "wxid_synthetic_alice".to_owned(),
                sender_name: "Alice".to_owned(),
                is_self: false,
                timestamp: 1_764_316_800,
                kind,
                text: String::new(),
            },
            shard: "message_0.db::Msg_test".to_owned(),
            raw_type: 1,
            full_local_type: 1,
            compress_flag: 0,
            was_zstd_compressed: false,
            content,
        }
    }

    #[test]
    fn tokenize_and_match_query_cover_cjk_alnum_and_injection() {
        assert_eq!(tokenize_for_fts("明早十点开会"), "明 早 十 点 开 会");
        assert_eq!(tokenize_for_fts("ChatFolio架构v4.2"), "chatfolio 架 构 v4 2");
        assert_eq!(tokenize_for_fts("ひらがなカタカナ한글"), "ひ ら が な カ タ カ ナ 한 글");

        assert_eq!(build_fts_match_query("   *** \"\" "), None);
        assert_eq!(build_fts_match_query("合"), Some("\"合\"".to_owned()));
        assert_eq!(build_fts_match_query("合同"), Some("\"合 同\"".to_owned()));
        assert_eq!(build_fts_match_query("pdf"), Some("\"pdf\"*".to_owned()));
        assert_eq!(build_fts_match_query("a"), Some("\"a\"".to_owned()));
        assert_eq!(
            build_fts_match_query("OR \"合同\" (v4)*"),
            Some("\"or\"* \"合 同\" \"v4\"*".to_owned())
        );
    }

    #[test]
    fn extract_searchable_text_redacts_aes_key_and_caps_merged_forward() {
        let img = dummy_rich(
            ParsedContent::Image {
                md5: Some("1111".to_owned()),
                aes_key: Some("SUPER_SECRET_AES_KEY_NEVER_INDEX".to_owned()),
                length: Some(1024),
                thumb_length: Some(256),
                local_file_stem: None,
            },
            MessageKind::Image,
        );
        assert_eq!(extract_searchable_text(&img), "");

        let quote = dummy_rich(
            ParsedContent::Quote {
                text: "收到合同".to_owned(),
                quoted_sender: Some("Alice".to_owned()),
                quoted_content: "<msg><img aeskey=\"LEAK_KEY_123\" /></msg>".to_owned(),
                quoted_server_id: Some(1),
                quoted_type: Some(3),
            },
            MessageKind::Quote,
        );
        let q_text = extract_searchable_text(&quote);
        assert!(q_text.contains("收到合同"));
        assert!(!q_text.contains("LEAK_KEY_123"));
        assert!(!q_text.contains("<msg"));

        let huge_summary = "合".repeat(10_000);
        let merged = dummy_rich(
            ParsedContent::MergedForward {
                title: "合并标题".to_owned(),
                items: vec![ForwardedItem {
                    sender_name: "Bob".to_owned(),
                    timestamp_label: "10:00".to_owned(),
                    data_type: 1,
                    kind: MessageKind::Text,
                    summary: huge_summary,
                    media_md5: None,
                    thumb_md5: None,
                    data_id: None,
                    file_size: None,
                    media_ext: None,
                    children: Vec::new(),
                }],
                truncated_by_depth: false,
            },
            MessageKind::MergedForward,
        );
        let m_text = extract_searchable_text(&merged);
        assert!(m_text.len() <= MAX_MERGED_FORWARD_TEXT_BYTES);
        assert!(m_text.contains("合并标题"));

        let card = dummy_rich(
            ParsedContent::Card(InfoCard {
                category: CardCategory::Transfer,
                title: "￥88.00".to_owned(),
                subtitle: Some("午饭AA".to_owned()),
                details: vec![
                    ("aeskey".to_owned(), "SECRET".to_owned()),
                    ("备注".to_owned(), "已收款".to_owned()),
                ],
            }),
            MessageKind::Transfer,
        );
        let card_text = extract_searchable_text(&card);
        assert!(card_text.contains("￥88.00"));
        assert!(card_text.contains("已收款"));
        assert!(!card_text.contains("SECRET"));

        let voice_with_transcript = dummy_rich(
            ParsedContent::Voice {
                length_ms: Some(3200),
                voice_format: Some(4),
                client_msg_id: Some("c1".to_owned()),
                transcript: Some("明早十点同步 offline v2 验收进度".to_owned()),
            },
            MessageKind::Voice,
        );
        assert_eq!(
            extract_searchable_text(&voice_with_transcript),
            "明早十点同步 offline v2 验收进度"
        );

        let voice_empty_or_sensitive = dummy_rich(
            ParsedContent::Voice {
                length_ms: Some(1500),
                voice_format: Some(4),
                client_msg_id: None,
                transcript: Some("aeskey=SECRET_LEAK_TOKEN".to_owned()),
            },
            MessageKind::Voice,
        );
        assert_eq!(extract_searchable_text(&voice_empty_or_sensitive), "");
    }

    #[test]
    fn snippet_segments_highlight_and_window_safely() {
        let segs = build_snippet_segments("请查看 report.pdf 合同附件", "合同 pdf");
        let highlighted: Vec<&str> = segs
            .iter()
            .filter(|s| s.highlighted)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(highlighted, vec!["pdf", "合同"]);
        let reconstructed: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(reconstructed, "请查看 report.pdf 合同附件");

        let long_text = format!("{}关键合同文本{}", "前".repeat(120), "后".repeat(120));
        let long_segs = build_snippet_segments(&long_text, "合同");
        assert!(long_segs.iter().any(|s| s.highlighted && s.text == "合同"));
        let joined: String = long_segs.iter().map(|s| s.text.as_str()).collect();
        assert!(joined.starts_with("..."));
        assert!(joined.ends_with("..."));
    }
}
