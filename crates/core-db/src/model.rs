//! 微信 4.x 账号、会话、富媒体、附属库及增量游标领域模型。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 本地发现的微信账号目录信息（严格只读引用源数据路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProfile {
    pub wxid: String,
    pub display_name: String,
    pub source_data_dir: String,
    pub message_shard_count: usize,
}

/// 微信 PC 4.x `contact.flag` 第 28 位（折叠的群聊标记）。
pub const CONTACT_FLAG_FOLDED: i64 = 0x1000_0000;

/// 会话类别（用于区分普通私聊、群聊、折叠群聊、服务号、订阅号与内置系统会话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    #[default]
    Normal,
    Group,
    FoldedGroup,
    ServiceAccount,
    SubscriptionAccount,
    System,
}

/// 账号本人从本地已解密库中提取的只读身份摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSelfIdentity {
    pub nick_name: Option<String>,
    pub alias: Option<String>,
    pub display_name: Option<String>,
    pub has_avatar: bool,
}

/// 会话摘要记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSession {
    pub session_id: String,
    pub title: String,
    pub is_group: bool,
    pub last_timestamp: i64,
    #[serde(default)]
    pub last_message_preview: Option<String>,
    #[serde(default)]
    pub is_folded: bool,
    #[serde(default)]
    pub session_kind: SessionKind,
    #[serde(default)]
    pub unread_count: u32,
}

/// 支持渲染与导出的消息类型枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageKind {
    Text,
    Image,
    Voice,
    Video,
    File,
    Link,
    Quote,
    MergedForward,
    System,
    Unknown(i32),
    Emoji,
    RedPacket,
    Transfer,
    Call,
    Location,
    MiniProgram,
}

/// 统一结构化消息记录（保持跨 crate 兼容的 9 个公有字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub local_id: i64,
    pub server_id: i64,
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub is_self: bool,
    pub timestamp: i64,
    pub kind: MessageKind,
    pub text: String,
}

/// 只读信息卡片分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CardCategory {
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

/// 扩展消息提取出的统一只读信息卡片摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoCard {
    pub category: CardCategory,
    pub title: String,
    pub subtitle: Option<String>,
    pub details: Vec<(String, String)>,
}

/// 合并转发（`MergedForward`）嵌套子条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardedItem {
    pub sender_name: String,
    pub timestamp_label: String,
    pub data_type: i32,
    pub kind: MessageKind,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_ext: Option<String>,
    pub children: Vec<ForwardedItem>,
}

/// 结构化扩展消息内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParsedContent {
    Text {
        text: String,
    },
    Image {
        md5: Option<String>,
        aes_key: Option<String>,
        length: Option<u64>,
        thumb_length: Option<u64>,
        #[serde(default)]
        local_file_stem: Option<String>,
    },
    Voice {
        length_ms: Option<u64>,
        voice_format: Option<i32>,
        client_msg_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript: Option<String>,
    },
    Video {
        md5: Option<String>,
        length: Option<u64>,
        play_length_sec: Option<u64>,
        thumb_length: Option<u64>,
    },
    File {
        file_name: String,
        size_bytes: Option<u64>,
        ext: Option<String>,
        md5: Option<String>,
    },
    Quote {
        text: String,
        quoted_sender: Option<String>,
        quoted_content: String,
        quoted_server_id: Option<i64>,
        quoted_type: Option<i32>,
    },
    Link {
        title: String,
        description: Option<String>,
        url: Option<String>,
        source_name: Option<String>,
        card: InfoCard,
    },
    Emoji {
        md5: Option<String>,
        product_id: Option<String>,
        local_cache_key: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        card: InfoCard,
    },
    MergedForward {
        title: String,
        items: Vec<ForwardedItem>,
        truncated_by_depth: bool,
    },
    Card(InfoCard),
    System {
        text: String,
    },
    Unknown {
        raw_type: i32,
        summary: String,
    },
}

/// 包含分片来源、原始类型码与结构化解码结果的富消息记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichMessageRecord {
    pub record: MessageRecord,
    pub shard: String,
    pub raw_type: i32,
    pub full_local_type: i64,
    pub compress_flag: i32,
    pub was_zstd_compressed: bool,
    pub content: ParsedContent,
}

/// 联系人信息（来自 `contact.db`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactInfo {
    pub username: String,
    pub alias: Option<String>,
    pub nick_name: Option<String>,
    pub remark: Option<String>,
    pub head_img_md5: Option<String>,
    #[serde(default)]
    pub flag: i64,
}

impl ContactInfo {
    /// 按备注 -> 昵称 -> 微信号 -> 原始 `username` 优先级返回显示名称。
    #[must_use]
    pub fn display_name(&self) -> &str {
        if let Some(remark) = self.remark.as_deref().filter(|s| !s.trim().is_empty()) {
            return remark;
        }
        if let Some(nick) = self.nick_name.as_deref().filter(|s| !s.trim().is_empty()) {
            return nick;
        }
        if let Some(alias) = self.alias.as_deref().filter(|s| !s.trim().is_empty()) {
            return alias;
        }
        &self.username
    }
}

/// 面向 `add-fts-search` 的增量遍历游标（同时按各 `(db_file::table)` 维护独立 `local_id` 水位）。
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MessageCursor {
    pub shard: String,
    pub local_id: i64,
    #[serde(default)]
    pub table_watermarks: BTreeMap<String, i64>,
}

/// 增量游标批量读取结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorBatch {
    pub messages: Vec<RichMessageRecord>,
    pub next_cursor: Option<MessageCursor>,
    pub has_more: bool,
}

/// 会话时间线分页游标 `(timestamp, local_id, shard)`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TimelineCursor {
    pub timestamp: i64,
    pub local_id: i64,
    #[serde(default)]
    pub shard: Option<String>,
}

/// 会话时间线分页响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessagePage {
    pub messages: Vec<RichMessageRecord>,
    pub next_cursor: Option<TimelineCursor>,
    pub has_more: bool,
}

/// 围绕指定锚点消息拉取的会话上下文窗口响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessagesAround {
    pub messages: Vec<RichMessageRecord>,
    pub older_cursor: Option<TimelineCursor>,
    pub has_older: bool,
    pub has_newer: bool,
    pub anchor_found: bool,
}

/// `media_*.db` 中语音 `SILK` 条目索引。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceBlobEntry {
    pub shard: String,
    pub chat_name: Option<String>,
    pub local_id: Option<i64>,
    pub server_id: Option<i64>,
    pub create_time: i64,
    pub byte_len: usize,
    pub is_silk_v3: bool,
}

/// `head_image.db` 中联系人本地头像缓存条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadImageEntry {
    pub username: String,
    pub md5: Option<String>,
    pub bytes: Vec<u8>,
    pub update_time: Option<i64>,
}

/// `hardlink.db` 附件类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentCategory {
    Image,
    Video,
    File,
    Other,
}

/// `hardlink.db` 联合只读 `xwechat_files` 目录解析出的本地磁盘附件映射。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardlinkAttachment {
    pub category: AttachmentCategory,
    pub md5: String,
    pub file_name: String,
    pub relative_path: String,
    pub resolved_path: Option<PathBuf>,
    pub exists_locally: bool,
    pub file_size: Option<u64>,
}

/// `emoticon.db` 中的脱敏自定义表情元数据（已剔除明文外链 URL 与解密密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmoticonRecord {
    pub md5: String,
    pub caption: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub product_id: Option<String>,
    pub ext: Option<String>,
}
