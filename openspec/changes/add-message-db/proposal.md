# 提案：实现微信 4.x 分片数据库读取与消息解析

## Why

微信 4.x 解密后的聊天数据分散在 `contact.db`、`session.db` 以及按大小切分的多个 `message_*.db` 中，群聊消息的发送者映射、Zstandard 压缩消息体与富媒体 XML/Protobuf 元数据若未统一抽象，后续浏览、检索与导出层将不得不重复耦合底层表结构。

## What Changes

- 在 `crates/core-db` 接入 `rusqlite`（bundled SQLite）只读连接解密后的工作目录数据库，自动探测本地 `xwechat_files` 账号目录。
- 实现联系人、会话列表与跨分片 `message_*.db` 时间线拼接及发送者身份解析。
- 实现 Zstandard 消息体解压与常见富媒体元数据提取，并配备纯代码合成 SQLite 回归测试库和 `memotrace-cli inspect-db` 探针。

## Capabilities

### New Capabilities

- `message-db`: 微信 4.x `contact`/`session`/`message_*` 分片数据库只读读取、跨分片发送者解析、Zstd 消息解压与 XML/Protobuf 结构化解析

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-db`、`crates/cli`。
- 边界：本切片只负责领域模型与按会话/游标分页读取；SQLite FTS5 全文检索索引另行拆到后续独立切片。
