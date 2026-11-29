//! 离线导出请求、进度/汇总报告及脱敏消息 DTO 模型。

use std::collections::BTreeMap;
use std::path::PathBuf;

use memotrace_core_db::{
    AccountDb, CardCategory, ForwardedItem, InfoCard, MessageKind, ParsedContent, RichMessageRecord,
};
use memotrace_core_media::{AccountMediaCache, EmoticonKeySpec, V2ImageKeySpec};
use serde::{Deserialize, Serialize};

/// 离线导出媒体携带选项（支持按类开关或纯文本轻量模式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct MediaExportOptions {
    pub include_images: bool,
    pub include_avatars: bool,
    pub include_emojis: bool,
    pub include_voices: bool,
}

impl MediaExportOptions {
    /// 携带全部媒体（图片、头像、本地表情与语音）。
    #[must_use]
    pub const fn all() -> Self {
        Self {
            include_images: true,
            include_avatars: true,
            include_emojis: true,
            include_voices: true,
        }
    }

    /// 纯文本轻量模式（关闭所有媒体解码与拷贝）。
    #[must_use]
    pub const fn none() -> Self {
        Self {
            include_images: false,
            include_avatars: false,
            include_emojis: false,
            include_voices: false,
        }
    }

    /// [`Self::none`] 的语义化别名。
    #[must_use]
    pub const fn text_only() -> Self {
        Self::none()
    }
}

impl Default for MediaExportOptions {
    fn default() -> Self {
        Self::all()
    }
}

/// 导出 HTML 浏览页默认主题模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HtmlThemeDefault {
    #[default]
    System,
    Light,
    Dark,
}

/// 单个待导出账号只读数据源配置。
#[derive(Debug, Clone)]
pub struct ExportAccountSource {
    pub account_id: String,
    pub wxid: String,
    pub display_name: String,
    pub db: AccountDb,
    pub media_cache: AccountMediaCache,
    pub source_account_dir: Option<PathBuf>,
    pub v2_key: Option<V2ImageKeySpec>,
    pub emoticon_key: Option<EmoticonKeySpec>,
    pub ffmpeg_path: Option<PathBuf>,
    pub workspace_db_dir: PathBuf,
}

/// 离线分片 HTML 导出请求参数。
#[derive(Debug, Clone)]
pub struct HtmlExportRequest {
    pub accounts: Vec<ExportAccountSource>,
    pub output_dir: PathBuf,
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub media: MediaExportOptions,
    pub theme_default: HtmlThemeDefault,
}

/// 实时导出进度回调载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportProgress {
    pub phase: String,
    pub account_id: String,
    pub session_title: Option<String>,
    pub processed_messages: usize,
    pub exported_chunks: usize,
    pub exported_assets: usize,
}

/// 离线 HTML 导出完成/取消后的汇总报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlExportReport {
    pub output_dir: PathBuf,
    pub index_html_path: PathBuf,
    pub account_count: usize,
    pub session_count: usize,
    pub chunk_count: usize,
    pub total_messages: usize,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub warnings: Vec<String>,
}

/// 离线 Markdown 归档导出请求参数。
#[derive(Debug, Clone)]
pub struct MarkdownExportRequest {
    pub accounts: Vec<ExportAccountSource>,
    pub output_dir: PathBuf,
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub media: MediaExportOptions,
}

/// 离线 Markdown 归档导出完成/取消后的汇总报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownExportReport {
    pub output_dir: PathBuf,
    pub readme_path: PathBuf,
    pub account_count: usize,
    pub session_count: usize,
    pub total_messages: usize,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub warnings: Vec<String>,
}

/// 单会话增量游标水位（按 `(last_timestamp, last_local_id, last_shard)` 严格全序续导）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSessionCursor {
    pub account_id: String,
    pub session_id: String,
    pub last_timestamp: i64,
    pub last_local_id: i64,
    pub last_shard: String,
    pub exported_count: u64,
}

/// [`ExportSessionCursor`] 的语义别名（兼容规范文档命名）。
pub type SessionExportWatermark = ExportSessionCursor;

/// 持久化增量导出游标文件契约（`cursor.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportCursorFile {
    pub schema_version: u32,
    pub generated_at_unix: u64,
    pub global_next_since: Option<i64>,
    pub sessions: BTreeMap<String, ExportSessionCursor>,
}

/// 结构化增量游标 JSON 导出请求参数。
#[derive(Debug, Clone)]
pub struct JsonExportRequest {
    pub accounts: Vec<ExportAccountSource>,
    pub output_dir: PathBuf,
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub media: MediaExportOptions,
    pub cursor_path: Option<PathBuf>,
    pub cursor_out_path: Option<PathBuf>,
    pub since_timestamp: Option<i64>,
}

/// 结构化增量游标 JSON 导出完成/取消后的汇总报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonExportReport {
    pub output_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub cursor_out_path: PathBuf,
    pub account_count: usize,
    pub session_count: usize,
    pub total_messages: usize,
    pub skipped_by_cursor: usize,
    pub global_next_since: Option<i64>,
    pub assets_written: usize,
    pub assets_deduplicated: usize,
    pub asset_bytes: u64,
    pub decoded_media: usize,
    pub fallback_media: usize,
    pub missing_media: usize,
    pub cancelled: bool,
    pub warnings: Vec<String>,
}

/// 导出媒体资源状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMediaStatus {
    /// 已解码或读取成功并写入 `assets/`。
    Decoded,
    /// 原图缺失或缺少解码器（如无 `ffmpeg` 的 `WxAM`），已诚实降级或回退缩略图。
    FallbackThumbnail,
    /// 本地媒体文件缺失（绝不联网）。
    Missing,
    /// 因导出媒体开关关闭而跳过。
    Skipped,
}

/// 导出消息关联媒体引用（仅包含相对 `assets/...` 路径与本地诊断信息）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportMediaRef {
    pub status: ExportMediaStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ExportMediaRef {
    /// 构造已解码可用的本地资源引用。
    #[must_use]
    pub fn decoded(asset_path: String, mime_type: impl Into<String>) -> Self {
        Self {
            status: ExportMediaStatus::Decoded,
            asset_path: Some(asset_path),
            mime_type: Some(mime_type.into()),
            reason: None,
        }
    }

    /// 构造降级缩略图或带诊断说明的降级引用。
    #[must_use]
    pub fn fallback(
        asset_path: Option<String>,
        mime_type: Option<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            status: ExportMediaStatus::FallbackThumbnail,
            asset_path,
            mime_type,
            reason: Some(reason.into()),
        }
    }

    /// 构造本地缺失引用。
    #[must_use]
    pub fn missing(reason: impl Into<String>) -> Self {
        Self {
            status: ExportMediaStatus::Missing,
            asset_path: None,
            mime_type: None,
            reason: Some(reason.into()),
        }
    }

    /// 构造因开关关闭而跳过的引用。
    #[must_use]
    pub fn skipped(reason: impl Into<String>) -> Self {
        Self {
            status: ExportMediaStatus::Skipped,
            asset_path: None,
            mime_type: None,
            reason: Some(reason.into()),
        }
    }
}

/// 统一脱敏信息卡片分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportInfoCardCategory {
    RedPacket,
    Transfer,
    Call,
    Location,
    MiniProgram,
    Link,
    File,
    Emoji,
    Unknown,
}

impl From<CardCategory> for ExportInfoCardCategory {
    fn from(value: CardCategory) -> Self {
        match value {
            CardCategory::RedPacket => Self::RedPacket,
            CardCategory::Transfer => Self::Transfer,
            CardCategory::Call => Self::Call,
            CardCategory::Location => Self::Location,
            CardCategory::MiniProgram => Self::MiniProgram,
            CardCategory::Link => Self::Link,
            CardCategory::File => Self::File,
            CardCategory::Emoji => Self::Emoji,
            CardCategory::Unknown => Self::Unknown,
        }
    }
}

/// 脱敏信息卡片摘要 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportInfoCard {
    pub category: ExportInfoCardCategory,
    pub title: String,
    pub subtitle: Option<String>,
    pub details: Vec<(String, String)>,
}

impl From<InfoCard> for ExportInfoCard {
    fn from(card: InfoCard) -> Self {
        Self {
            category: card.category.into(),
            title: card.title,
            subtitle: card.subtitle,
            details: card.details,
        }
    }
}

/// 全 16 种消息类型统一脱敏枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMessageKind {
    Text,
    Image,
    Voice,
    Video,
    File,
    Link,
    Quote,
    MergedForward,
    System,
    Emoji,
    RedPacket,
    Transfer,
    Call,
    Location,
    MiniProgram,
    Unknown,
}

impl From<MessageKind> for ExportMessageKind {
    fn from(value: MessageKind) -> Self {
        match value {
            MessageKind::Text => Self::Text,
            MessageKind::Image => Self::Image,
            MessageKind::Voice => Self::Voice,
            MessageKind::Video => Self::Video,
            MessageKind::File => Self::File,
            MessageKind::Link => Self::Link,
            MessageKind::Quote => Self::Quote,
            MessageKind::MergedForward => Self::MergedForward,
            MessageKind::System => Self::System,
            MessageKind::Emoji => Self::Emoji,
            MessageKind::RedPacket => Self::RedPacket,
            MessageKind::Transfer => Self::Transfer,
            MessageKind::Call => Self::Call,
            MessageKind::Location => Self::Location,
            MessageKind::MiniProgram => Self::MiniProgram,
            MessageKind::Unknown(_) => Self::Unknown,
        }
    }
}

/// 合并转发递归子消息 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportForwardedItem {
    pub sender_name: String,
    pub timestamp_label: String,
    pub data_type: i32,
    pub kind: ExportMessageKind,
    pub summary: String,
    pub children: Vec<ExportForwardedItem>,
}

impl From<ForwardedItem> for ExportForwardedItem {
    fn from(item: ForwardedItem) -> Self {
        Self {
            sender_name: item.sender_name,
            timestamp_label: item.timestamp_label,
            data_type: item.data_type,
            kind: item.kind.into(),
            summary: sanitize_forwarded_summary(item.summary),
            children: item.children.into_iter().map(Self::from).collect(),
        }
    }
}

/// 16 分支脱敏消息内容 DTO（彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExportMessageContent {
    Text {
        text: String,
    },
    Image {
        md5: Option<String>,
        length: Option<u64>,
        thumb_length: Option<u64>,
        media: ExportMediaRef,
    },
    Voice {
        length_ms: Option<u64>,
        voice_format: Option<i32>,
        media: ExportMediaRef,
    },
    Video {
        md5: Option<String>,
        length: Option<u64>,
        play_length_sec: Option<u64>,
        thumb_length: Option<u64>,
        media: ExportMediaRef,
    },
    File {
        file_name: String,
        size_bytes: Option<u64>,
        ext: Option<String>,
        md5: Option<String>,
    },
    Link {
        title: String,
        description: Option<String>,
        url: Option<String>,
        source_name: Option<String>,
        card: ExportInfoCard,
    },
    Quote {
        text: String,
        quoted_sender: Option<String>,
        quoted_content: String,
        quoted_server_id: Option<i64>,
        quoted_type: Option<i32>,
    },
    MergedForward {
        title: String,
        items: Vec<ExportForwardedItem>,
        truncated_by_depth: bool,
    },
    System {
        text: String,
    },
    Emoji {
        md5: Option<String>,
        product_id: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        card: ExportInfoCard,
        media: ExportMediaRef,
    },
    RedPacket {
        card: ExportInfoCard,
    },
    Transfer {
        card: ExportInfoCard,
    },
    Call {
        card: ExportInfoCard,
    },
    Location {
        card: ExportInfoCard,
    },
    MiniProgram {
        card: ExportInfoCard,
    },
    Unknown {
        raw_type: i32,
        summary: String,
    },
}

/// 统一脱敏导出消息记录（可同时服务 HTML / Markdown / JSON 导出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportMessageRecord {
    pub local_id: i64,
    pub server_id: i64,
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_avatar: Option<String>,
    pub is_self: bool,
    pub timestamp: i64,
    pub time_label: String,
    pub kind: ExportMessageKind,
    pub text: String,
    pub shard: String,
    pub raw_type: i32,
    pub content: ExportMessageContent,
}

/// 将 `core-db` 的 [`RichMessageRecord`] 映射为脱敏 [`ExportMessageRecord`]，
/// 彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性。
#[must_use]
pub fn sanitize_rich_message(
    rich: RichMessageRecord,
    sender_avatar: Option<String>,
    media: Option<ExportMediaRef>,
) -> ExportMessageRecord {
    let raw_type = rich.raw_type;
    let fallback_text = rich.record.text.clone();
    let media_ref = media.unwrap_or_else(|| ExportMediaRef::skipped("未启用媒体解析"));
    let content = map_parsed_content(rich.content, raw_type, &fallback_text, media_ref);
    let kind = content_kind(&content);

    let text = if contains_sensitive_xml_or_key_marker(&rich.record.text) {
        match &content {
            ExportMessageContent::Quote {
                text: clean_text,
                quoted_sender,
                quoted_content,
                ..
            } => match quoted_sender {
                Some(sender) => format!("{clean_text} (引用 {sender}: {quoted_content})"),
                None => clean_text.clone(),
            },
            ExportMessageContent::Image { .. } => "[图片]".to_owned(),
            ExportMessageContent::Voice { .. } => "[语音]".to_owned(),
            ExportMessageContent::Video { .. } => "[视频]".to_owned(),
            ExportMessageContent::File { file_name, .. } => format!("[文件] {file_name}"),
            ExportMessageContent::Link { title, .. } => format!("[链接] {title}"),
            ExportMessageContent::MergedForward { title, .. } => format!("[合并转发] {title}"),
            ExportMessageContent::Emoji { .. } => "[表情]".to_owned(),
            ExportMessageContent::RedPacket { card }
            | ExportMessageContent::Transfer { card }
            | ExportMessageContent::Call { card }
            | ExportMessageContent::Location { card }
            | ExportMessageContent::MiniProgram { card } => format!("[{}] {}", card.title, card.subtitle.as_deref().unwrap_or("")).trim().to_owned(),
            ExportMessageContent::Unknown { summary, .. } => summary.clone(),
            ExportMessageContent::Text { text } | ExportMessageContent::System { text } => {
                sanitize_forwarded_summary(text.clone())
            }
        }
    } else {
        rich.record.text
    };

    let time_label = format_timestamp_label(rich.record.timestamp);

    ExportMessageRecord {
        local_id: rich.record.local_id,
        server_id: rich.record.server_id,
        session_id: rich.record.session_id,
        sender_id: rich.record.sender_id,
        sender_name: rich.record.sender_name,
        sender_avatar,
        is_self: rich.record.is_self,
        timestamp: rich.record.timestamp,
        time_label,
        kind,
        text,
        shard: rich.shard,
        raw_type: rich.raw_type,
        content,
    }
}

const fn content_kind(content: &ExportMessageContent) -> ExportMessageKind {
    match content {
        ExportMessageContent::Text { .. } => ExportMessageKind::Text,
        ExportMessageContent::Image { .. } => ExportMessageKind::Image,
        ExportMessageContent::Voice { .. } => ExportMessageKind::Voice,
        ExportMessageContent::Video { .. } => ExportMessageKind::Video,
        ExportMessageContent::File { .. } => ExportMessageKind::File,
        ExportMessageContent::Link { .. } => ExportMessageKind::Link,
        ExportMessageContent::Quote { .. } => ExportMessageKind::Quote,
        ExportMessageContent::MergedForward { .. } => ExportMessageKind::MergedForward,
        ExportMessageContent::System { .. } => ExportMessageKind::System,
        ExportMessageContent::Emoji { .. } => ExportMessageKind::Emoji,
        ExportMessageContent::RedPacket { .. } => ExportMessageKind::RedPacket,
        ExportMessageContent::Transfer { .. } => ExportMessageKind::Transfer,
        ExportMessageContent::Call { .. } => ExportMessageKind::Call,
        ExportMessageContent::Location { .. } => ExportMessageKind::Location,
        ExportMessageContent::MiniProgram { .. } => ExportMessageKind::MiniProgram,
        ExportMessageContent::Unknown { .. } => ExportMessageKind::Unknown,
    }
}

fn contains_sensitive_xml_or_key_marker(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("<msg")
        || lower.contains("</msg>")
        || lower.contains("<?xml")
        || lower.contains("<appmsg")
        || lower.contains("<refermsg")
        || lower.contains("aeskey")
        || lower.contains("cdnthumbaeskey")
        || lower.contains("aes_key")
        || lower.contains("encryver")
}

fn sanitize_quote_field(raw: String, quoted_type: Option<i32>, is_quoted_body: bool) -> String {
    if !contains_sensitive_xml_or_key_marker(&raw) {
        return raw;
    }
    if is_quoted_body {
        match quoted_type {
            Some(3) => "[图片]".to_owned(),
            Some(34) => "[语音]".to_owned(),
            Some(43) => "[视频]".to_owned(),
            Some(47) => "[表情]".to_owned(),
            Some(48) => "[位置]".to_owned(),
            _ => "[引用消息]".to_owned(),
        }
    } else {
        "[引用消息]".to_owned()
    }
}

fn sanitize_forwarded_summary(raw: String) -> String {
    if contains_sensitive_xml_or_key_marker(&raw) {
        "[转发条目已脱敏]".to_owned()
    } else {
        raw
    }
}

#[allow(clippy::too_many_lines)]
fn map_parsed_content(
    content: ParsedContent,
    raw_type: i32,
    fallback_text: &str,
    media: ExportMediaRef,
) -> ExportMessageContent {
    match content {
        ParsedContent::Text { text } => ExportMessageContent::Text { text },
        ParsedContent::Image {
            md5,
            aes_key: _,
            length,
            thumb_length,
            local_file_stem: _,
        } => ExportMessageContent::Image {
            md5,
            length,
            thumb_length,
            media,
        },
        ParsedContent::Voice {
            length_ms,
            voice_format,
            client_msg_id: _,
        } => ExportMessageContent::Voice {
            length_ms,
            voice_format,
            media,
        },
        ParsedContent::Video {
            md5,
            length,
            play_length_sec,
            thumb_length,
        } => ExportMessageContent::Video {
            md5,
            length,
            play_length_sec,
            thumb_length,
            media,
        },
        ParsedContent::File {
            file_name,
            size_bytes,
            ext,
            md5,
        } => ExportMessageContent::File {
            file_name,
            size_bytes,
            ext,
            md5,
        },
        ParsedContent::Link {
            title,
            description,
            url,
            source_name,
            card,
        } => ExportMessageContent::Link {
            title,
            description,
            url,
            source_name,
            card: card.into(),
        },
        ParsedContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            quoted_server_id,
            quoted_type,
        } => ExportMessageContent::Quote {
            text: sanitize_quote_field(text, quoted_type, false),
            quoted_sender: quoted_sender.map(|s| sanitize_quote_field(s, None, false)),
            quoted_content: sanitize_quote_field(quoted_content, quoted_type, true),
            quoted_server_id,
            quoted_type,
        },
        ParsedContent::MergedForward {
            title,
            items,
            truncated_by_depth,
        } => ExportMessageContent::MergedForward {
            title,
            items: items.into_iter().map(ExportForwardedItem::from).collect(),
            truncated_by_depth,
        },
        ParsedContent::System { text } => ExportMessageContent::System { text },
        ParsedContent::Emoji {
            md5,
            product_id,
            local_cache_key: _,
            width,
            height,
            card,
        } => ExportMessageContent::Emoji {
            md5,
            product_id,
            width,
            height,
            card: card.into(),
            media,
        },
        ParsedContent::Card(card) => map_info_card(card, raw_type, fallback_text, media),
        ParsedContent::Unknown {
            raw_type: content_raw,
            summary,
        } => ExportMessageContent::Unknown {
            raw_type: content_raw,
            summary: sanitize_forwarded_summary(summary),
        },
    }
}

fn sanitize_export_info_card(mut dto: ExportInfoCard) -> ExportInfoCard {
    dto.title = sanitize_forwarded_summary(dto.title);
    dto.subtitle = dto.subtitle.map(sanitize_forwarded_summary);
    dto.details.retain(|(k, v)| {
        !contains_sensitive_xml_or_key_marker(k) && !contains_sensitive_xml_or_key_marker(v)
    });
    dto
}

fn map_info_card(
    card: InfoCard,
    raw_type: i32,
    fallback_text: &str,
    media: ExportMediaRef,
) -> ExportMessageContent {
    let category = card.category;
    let dto: ExportInfoCard = sanitize_export_info_card(card.into());
    match category {
        CardCategory::RedPacket => ExportMessageContent::RedPacket { card: dto },
        CardCategory::Transfer => ExportMessageContent::Transfer { card: dto },
        CardCategory::Call => ExportMessageContent::Call { card: dto },
        CardCategory::Location => ExportMessageContent::Location { card: dto },
        CardCategory::MiniProgram => ExportMessageContent::MiniProgram { card: dto },
        CardCategory::Link => ExportMessageContent::Link {
            title: dto.title.clone(),
            description: dto.subtitle.clone(),
            url: None,
            source_name: None,
            card: dto,
        },
        CardCategory::File => ExportMessageContent::File {
            file_name: dto.title,
            size_bytes: None,
            ext: None,
            md5: None,
        },
        CardCategory::Emoji => ExportMessageContent::Emoji {
            md5: None,
            product_id: None,
            width: None,
            height: None,
            card: dto,
            media,
        },
        CardCategory::Unknown => {
            let summary = if !dto.title.trim().is_empty() {
                dto.title
            } else if let Some(sub) = dto.subtitle.filter(|s| !s.trim().is_empty()) {
                sub
            } else {
                sanitize_forwarded_summary(fallback_text.to_owned())
            };
            ExportMessageContent::Unknown { raw_type, summary }
        }
    }
}

/// 将 Unix 时间戳（秒或毫秒）按东八区（UTC+8）换算为 `YYYY-MM` 月度分片键，
/// 超出合理范围时返回兜底分片 `"unknown-date"`。
#[must_use]
pub fn year_month_from_timestamp(timestamp: i64) -> String {
    let Some((year, month, _, _, _, _)) = split_utc8_datetime(timestamp) else {
        return "unknown-date".to_owned();
    };
    format!("{year:04}-{month:02}")
}

/// 将 Unix 时间戳（秒或毫秒）按东八区（UTC+8）换算为 `YYYY-MM-DD` 日期分组键，
/// 超出合理范围时返回兜底分组 `"unknown-date"`。
#[must_use]
pub fn date_ymd_from_timestamp(timestamp: i64) -> String {
    let Some((year, month, day, _, _, _)) = split_utc8_datetime(timestamp) else {
        return "unknown-date".to_owned();
    };
    format!("{year:04}-{month:02}-{day:02}")
}

/// 将 Unix 时间戳（秒或毫秒）格式化为东八区（UTC+8）可读时间字符串。
#[must_use]
pub fn format_timestamp_label(timestamp: i64) -> String {
    let Some((year, month, day, hour, minute, second)) = split_utc8_datetime(timestamp) else {
        return "未知时间".to_owned();
    };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn split_utc8_datetime(timestamp: i64) -> Option<(i64, u32, u32, u32, u32, u32)> {
    if timestamp <= 0 {
        return None;
    }
    let secs = if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp
    };
    let local_secs = secs.checked_add(8 * 3600)?;
    let days = local_secs.div_euclid(86_400);
    let sec_of_day = u32::try_from(local_secs.rem_euclid(86_400)).ok()?;
    let (year, month, day) = civil_ymd_from_days(days);
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;
    Some((year, month, day, hour, minute, second))
}

fn civil_ymd_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    let day = u32::try_from(d).unwrap_or(1);
    (year, month, day)
}
