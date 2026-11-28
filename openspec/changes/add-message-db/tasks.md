# 任务清单：add-message-db

## 1. 多账号探测与账号隔离只读连接

- [x] 1.1 实现 Windows 默认、注册表及配置路径下的多账号 `xwechat_files` 自动探测，并支持手动指定离线 `xwechat_files` 备份目录只读引用
- [x] 1.2 在 `core-db` 接入 `rusqlite`（bundled）以 `SQLITE_OPEN_READ_ONLY` 只读打开 `accounts/<account_id>/db/` 下的明文库并探测表结构兼容性

## 2. 分片聊天库与附属库完整读取

- [x] 2.1 实现 `contact.db`、`session.db` 与多片 `message_*.db` 聚合查询，支持按 `(timestamp, local_id)` 分页及分片级 `Name2Id` 发送者解析（补齐 `sender_id`、`sender_name` 与 `is_self`）
- [x] 2.2 实现附属库读取：`media_*.db`（提取内嵌语音 SILK BLOB 字节供 `core-media` 内存直转 WAV）、`head_image.db`（读取联系人本地头像缓存）与 `hardlink.db`（解析图片/视频/文件附件本地磁盘映射），严禁联网请求微信 CDN
- [x] 2.3 为独立检索切片 `add-fts-search` 暴露稳定的 `(shard, local_id)` 顺序遍历与增量游标接口（本切片不构建 FTS5 索引）

## 3. 扩展消息解析、合成测试与 CLI 探针

- [x] 3.1 接入 `zstd` 与 XML/Protobuf 解析，解压消息体并覆盖文本、图片、语音、视频、文件、引用、链接、`Emoji`（仅本地缓存）、`MergedForward` 嵌套递归展开及红包/转账/通话/位置/小程序只读信息卡片摘要；未知扩展类型保留原始类型码并退化为可读摘要
- [x] 3.2 扩充纯代码合成明文测试库生成基线（包含 `media_*.db`、`head_image.db`、`hardlink.db` 及合并转发/只读卡片用例）与回归单元测试
- [x] 3.3 完善 `memotrace-cli inspect-db` 探针，支持按账号工作目录读取并展示附属库状态与富消息摘要
