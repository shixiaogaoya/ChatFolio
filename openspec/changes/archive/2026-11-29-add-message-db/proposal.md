# 提案：实现微信 4.x 分片与附属数据库读取及消息解析

## Why

微信 4.x 解密后的聊天数据分散在 `contact.db`、`session.db`、多片 `message_*.db` 以及 `media_*.db`、`head_image.db`、`hardlink.db` 等附属库中，且用户既需要切换本机多账号，也需要导入手动指定的离线 `xwechat_files` 备份目录。若不在 `core-db` 统一完成账号隔离读取、跨分片发送者解析、附属库关联与 Zstd/XML/Protobuf 扩展消息解码，上层浏览、检索与导出将重复耦合底层表结构。

## What Changes

- 在 `crates/core-db` 接入 `rusqlite`（bundled SQLite），支持 Windows 多账号 `xwechat_files` 自动探测与手动指定离线备份目录只读导入，并以 `SQLITE_OPEN_READ_ONLY` 只读打开 `accounts/<account_id>/db/` 下的明文缓存库。
- 实现 `contact.db`、`session.db`、多片 `message_*.db` 聚合读取与发送者解析，并补齐 `media_*.db`（语音 SILK BLOB）、`head_image.db`（本地头像缓存）与 `hardlink.db`（图片/视频/文件附件本地磁盘路径映射）的完整读取。
- 补齐 Zstandard 消息解压与 XML/Protobuf 结构化解析，覆盖 `Emoji`（仅本地缓存）、`MergedForward`（合并转发嵌套递归展开）及红包/转账/通话/位置/小程序只读信息卡片摘要；未知扩展类型保留原始类型码并退化为可读摘要文本。
- 为后续检索切片暴露稳定的 `(shard, local_id)` 顺序遍历与增量游标接口；扩充纯代码合成明文测试库基线（含附属库与扩展消息用例），并在 `memotrace-cli inspect-db` 支持按账号目录展示附属库与富消息摘要。

## Capabilities

### New Capabilities

- `message-db`: 微信 4.x 多账号与离线目录探测、`contact`/`session`/`message_*`/`media_*`/`head_image`/`hardlink` 只读读取、扩展消息结构化解析、`(shard, local_id)` 增量遍历游标与纯离线媒体关联

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-db`、`crates/cli`。
- 边界（非目标）：
  - 不负责数据库解密与运行期 `-wal` 合并（归属 `add-db-decrypt`），也不执行进程内存扫 Key 或维护 `vault.dpapi`（归属 `add-key-provider`）。
  - 不在本切片构建 FTS5 全文检索索引或分词表（由独立切片 `add-fts-search` 在 `accounts/<account_id>/fts.db` 实施）；本切片仅提供稳定的 `(shard, local_id)` 增量遍历游标契约。
  - 严禁联网请求微信 CDN 拉取头像、表情或附件，也不在本切片执行媒体转码（转码归属 `add-media-decode`）。
