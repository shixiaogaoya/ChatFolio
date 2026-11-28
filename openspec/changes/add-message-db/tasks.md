# 任务清单：add-message-db

## 1. 账号探测与只读数据库连接

- [ ] 1.1 实现 Windows 默认及注册表/配置路径下的 `xwechat_files` 账号目录自动探测
- [ ] 1.2 在 `core-db` 接入 `rusqlite`（bundled）只读打开解密后的 `contact.db`、`session.db` 与多片 `message_*.db`

## 2. 分片读取与发送者解析

- [ ] 2.1 实现联系人与会话列表查询，支持跨 `message_*.db` 分片按时间游标分页读取消息
- [ ] 2.2 实现分片级 `Name2Id` 与联系人表联合解析，准确还原群聊消息发送者与 `is_self` 方向

## 3. 消息解压、合成测试与 CLI 探针

- [ ] 3.1 接入 `zstd` 与 `quick-xml`，解压压缩消息体并提取文本、图片、语音、视频、文件、引用与链接元数据
- [ ] 3.2 编写纯代码合成明文库回归测试，并在 `memotrace-cli` 提供 `inspect-db` 探针验证真实解密库读取
