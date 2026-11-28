//! 微信 4.x 账号、会话与多类型消息核心领域模型。

/// 本地发现的微信账号目录信息（严格只读引用源数据路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountProfile {
    pub wxid: String,
    pub display_name: String,
    pub source_data_dir: String,
    pub message_shard_count: usize,
}

/// 会话摘要记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSession {
    pub session_id: String,
    pub title: String,
    pub is_group: bool,
    pub last_timestamp: i64,
}

/// 支持渲染与导出的消息类型枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

/// 统一结构化消息记录。
#[derive(Debug, Clone, PartialEq, Eq)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn construct_synthetic_message_record() {
        let msg = MessageRecord {
            local_id: 1,
            server_id: 10001,
            session_id: "chat_group_synthetic".to_owned(),
            sender_id: "wxid_synthetic_alice".to_owned(),
            sender_name: "Alice".to_owned(),
            is_self: false,
            timestamp: 1_764_316_800,
            kind: MessageKind::Text,
            text: "测试消息".to_owned(),
        };
        assert_eq!(msg.kind, MessageKind::Text);
        assert!(!msg.is_self);
    }
}
