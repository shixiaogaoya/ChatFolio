# Spec Delta: 聊天库读取与检索（message-db）

## Purpose

定义微信 4.x 解密后多数据库（联系人、会话、分片消息库）的结构化读取、跨分片群聊发送者解析以及压缩富媒体消息体解码规范，确保后续浏览与导出层获得完整准确的统一领域模型。

## ADDED Requirements

### Requirement: 自动发现账号与只读聚合分片库
数据读取层必须（MUST）能识别微信 4.x 账号目录布局，将分散在 `contact.db`、`session.db` 与多个 `message_*.db` 分片中的数据聚合为统一会话与消息时间线，且只对明文缓存库建只读连接。

#### Scenario: 跨分片读取同一群聊历史消息
- **WHEN** 某群聊消息横跨 `message_0.db` 与 `message_1.db` 两个分片文件
- **THEN** 查询接口按时间序无缝拼接两片消息且每条消息准确关联到联系人表中的发送者昵称与备注

### Requirement: Zstandard 与结构化消息体解析
对于微信 4.x 中使用 Zstandard 压缩或 XML/Protobuf 封装的消息正文，解析器必须（MUST）先完成无损解压并按消息类型提取文本、媒体引用、引用原文与转发结构。

#### Scenario: 解析包含图片或语音元数据的压缩消息
- **WHEN** 读取到压缩标志位为非零的消息记录且携带图片 MD5 或语音时长 XML
- **THEN** 解析器输出解压后的结构化 `MessageRecord` 及完整媒体定位元数据，遇到未知扩展字段时保留原始类型标记而不崩溃

### Requirement: 无真实隐私数据的合成回归基线
`core-db` 与 `core-crypto` 必须（MUST）配备纯代码合成的加密/明文测试数据库生成工具，确保全部单测与集成测试不依赖任何真实个人聊天库即可在 CI 中执行。

#### Scenario: 在无微信安装的构建机运行全量测试
- **WHEN** 在干净的 Windows 或 CI 环境中运行工作区测试套件
- **THEN** 所有 SQLCipher 派生、分片查询与 Zstd 解压测试均使用代码现场合成的样本通过验证
