# Spec Delta: 聊天库读取与结构化解析（message-db）

## Purpose

定义微信 4.x 多账号与离线 `xwechat_files` 目录探测、解密后核心库与附属库（`contact.db`、`session.db`、`message_*.db`、`media_*.db`、`head_image.db`、`hardlink.db`）的只读读取、扩展富消息结构化解析以及增量索引游标契约，为上层浏览、检索与导出提供纯离线统一领域模型。

## ADDED Requirements

### Requirement: 多账号与离线源目录探测及只读连接
数据读取层必须（MUST）支持在 Windows 默认、注册表及配置路径下自动探测多账号 `xwechat_files` 目录，并支持用户手动指定离线 `xwechat_files` 备份目录导入（对源目录仅保留只读引用）；所有明文缓存库必须（MUST）从账号隔离工作目录 `accounts/<account_id>/db/` 以 `SQLITE_OPEN_READ_ONLY` 只读打开。

#### Scenario: 自动探测本机多账号并只读打开指定账号库
- **WHEN** 本机存在多个微信账号目录且调用方选择其中一个 `account_id`
- **THEN** 探测接口返回全部候选账号元数据，且 `core-db` 仅以只读模式打开对应 `accounts/<account_id>/db/` 中的明文库，不写入或修改原 `xwechat_files` 目录

#### Scenario: 手动导入离线 xwechat_files 备份目录
- **WHEN** 用户手动指定任意本地磁盘路径下的离线 `xwechat_files` 备份目录
- **THEN** 读取层识别该离线目录中的账号与媒体根目录关联关系，并与 `accounts/<account_id>/db/` 中的明文库绑定后正常提供只读查询

### Requirement: 跨分片聊天库与微信 4.x 附属库完整读取
数据读取层必须（MUST）聚合读取 `contact.db`、`session.db`、多片 `message_*.db` 及其附属库 `media_*.db`、`head_image.db` 与 `hardlink.db`，实现跨分片发送者解析、语音 SILK BLOB 读取、本地头像读取及附件磁盘路径映射；所有头像、自定义表情与媒体附件必须（MUST）严格仅从本地数据库与本地缓存读取，绝不联网请求微信 CDN。

#### Scenario: 跨分片读取群聊消息并关联本地头像与附件路径
- **WHEN** 某群聊消息横跨 `message_0.db` 与 `message_1.db` 分片，且包含发信人头像及图片/视频/文件附件
- **THEN** 查询接口按时间序拼接两片消息并补齐发送者昵称、备注与 `is_self`，从 `head_image.db` 读取本地头像缓存，并通过 `hardlink.db` 解析本地磁盘附件路径

#### Scenario: 从 media_*.db 提取语音 SILK BLOB 且缺失媒体不联网
- **WHEN** 读取语音消息或遇到本地缓存及附件磁盘文件缺失的媒体消息
- **THEN** 从 `media_*.db` 提取内嵌语音 SILK BLOB 字节数据供 `core-media` 内存直转 WAV，缺失的头像或附件仅标注本地缺失状态而绝不向微信 CDN 发起任何网络请求

### Requirement: Zstandard 与扩展消息类型结构化解析
对于微信 4.x 中使用 Zstandard 压缩或 XML/Protobuf 封装的消息正文，解析器必须（MUST）先完成无损解压并结构化提取文本、图片、语音、视频、文件、引用、链接、`Emoji`（仅本地缓存）、`MergedForward`（合并转发嵌套递归展开），以及红包、转账、通话、位置、小程序的只读信息卡片摘要；遇到未知扩展类型或残缺载荷时必须（MUST）保留原始类型码并退化为可读摘要文本而不崩溃。

#### Scenario: 递归展开合并转发并生成只读信息卡片摘要
- **WHEN** 读取到 Zstd 压缩的 `MergedForward` 多层合并转发记录，以及红包、转账、通话、位置或小程序消息记录
- **THEN** 解析器无损解压后在安全深度上限内递归展开子消息列表，并将上述扩展类型统一提取为结构化只读信息卡片摘要与本地缓存引用

#### Scenario: 遇到未知扩展消息类型或残缺 XML
- **WHEN** 读取到未登记的扩展消息类型码或格式残缺的 XML/Protobuf 载荷
- **THEN** 解析器保留原始类型码并将消息退化为可读摘要文本，不中断同页其它消息的读取

### Requirement: 面向增量索引的游标遍历契约
读取层不在本切片构建 FTS5 全文检索索引，但必须（MUST）在读取接口层面暴露按 `(shard, local_id)` 稳定顺序遍历消息的游标接口，供后续 `add-fts-search` 切片向 `accounts/<account_id>/fts.db` 执行增量索引构建与断点续建。

#### Scenario: 按 (shard, local_id) 游标增量拉取未索引消息
- **WHEN** 外部索引调用方传入上次记录的 `(shard, local_id)` 游标及批量大小
- **THEN** 读取层按确定性的分片与局部主键顺序返回后续增量消息及新的推进游标，不重不漏

### Requirement: 无真实隐私数据的合成回归基线
`core-db` 必须（MUST）配备纯代码合成的明文测试数据库生成工具，覆盖 `contact.db`、`session.db`、`message_*.db`、`media_*.db`、`head_image.db`、`hardlink.db` 及合并转发/只读卡片用例，确保全部测试与 `memotrace-cli inspect-db` 探针验证不依赖任何真实个人聊天库即可在 CI 中执行。

#### Scenario: 在无微信安装的构建机运行全量测试与探针
- **WHEN** 在干净的 Windows 或 CI 环境中运行 `core-db` 单元测试或使用 `memotrace-cli inspect-db` 检查合成账号目录
- **THEN** 所有分片查询、附属库读取、Zstd 解压与富消息摘要输出均使用代码现场合成的样本通过验证
