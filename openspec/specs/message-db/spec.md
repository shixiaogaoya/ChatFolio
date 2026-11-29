# message-db Specification

## Purpose

定义微信 4.x 多账号与离线 `xwechat_files` 目录探测、解密后核心库与附属库（`contact.db`、`session.db`、`message_*.db`、`media_*.db`、`head_image.db`、`hardlink.db`）的只读读取、扩展富消息结构化解析以及增量索引游标契约，为上层浏览、检索与导出提供纯离线统一领域模型。

## Requirements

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

### Requirement: 三栏离线聊天浏览会话列表与跨分片倒序游标分页
桌面端聊天浏览接口必须（MUST）按当前激活账号（`active_account_id`）从账号隔离目录 `accounts/<account_id>/db/` 只读返回会话列表（按最新时间倒序、包含群聊标识、本地头像引用、可选最近消息预览摘要并支持本地关键字筛选）以及按 `(timestamp, local_id, shard)` 稳定倒序游标分页的富消息记录；跨分片同时间戳同局部主键边界必须（MUST）保持不重不漏，前端向上加载历史消息时必须（MUST）维持当前视口滚动锚点不跳动；无激活账号或账号明文库缺失时，后端必须（MUST）返回明确的结构化脱敏错误码（如 `ACCOUNT_NOT_ACTIVE`、`DECRYPTED_DB_MISSING`）并在界面引导用户进入引导向导完成初始化。

#### Scenario: 加载当前激活账号的会话列表并向上翻页拉取跨分片历史消息
- **WHEN** 用户进入聊天浏览界面并选择一个横跨多个 `message_*.db` 分片的会话，随后滚动至消息流顶部触发历史分页
- **THEN** 系统按倒序游标返回更早一页富消息记录且跨分片边界无重复或遗漏，前端前置插入历史消息后保持原有可视消息的滚动位置稳定

#### Scenario: 无激活账号或明文数据库缺失时展示只读引导空态
- **WHEN** `active_account_id` 未设置或 `accounts/<account_id>/db/` 中尚无可用明文数据库时进入聊天浏览界面
- **THEN** 后端返回 `ACCOUNT_NOT_ACTIVE` 或 `DECRYPTED_DB_MISSING` 脱敏错误，前端展示清晰的只读空态并引导跳转“引导与账号”视图，不崩溃且不修改微信源目录

### Requirement: 全量富消息脱敏 DTO 输出、只读渲染与合并转发递归展示
桌面端消息查询接口必须（MUST）将 `core-db` 原始 `RichMessageRecord` 映射为前端专用脱敏 `ViewerMessageDto` 与采用内部标签（`type`）的 16 分支 `ViewerMessageContentDto`，并彻底剥离 `ParsedContent::Image.aes_key`，严禁将任何图片/数据库密钥明文序列化至 WebView；桌面端界面必须（MUST）为全部 16 种消息类型（文本、系统通知、引用、链接、图片、本地表情、语音、视频、文件、合并转发、红包/转账/通话/位置/小程序只读信息卡片与未知类型）提供纯离线只读呈现，支持在独立详情面板或弹窗中按安全深度上限递归展开 `MergedForward` 子消息树与深度截断提示；链接与未知类型消息必须（MUST）保留可读摘要与原始类型码且绝不自动发起任何外链或远端资源请求；非 Tauri 纯浏览器预览模式必须（MUST）安全降级为仅含 `wxid_synthetic_*` 前缀且覆盖全部消息类型的只读合成演示数据。

#### Scenario: 消息分页输出剥离 aes_key 并递归展开多层合并转发与只读卡片
- **WHEN** 会话消息流包含带 `aes_key` 元数据的图片消息、多层 `MergedForward`、红包/转账/通话/位置/小程序卡片以及未知类型码记录
- **THEN** 后端返回的 `ViewerMessageDto` 序列化 JSON 中不包含 `aes_key` 字段，主消息流按内部标签 `type` 正确渲染各类只读摘要，点击合并转发可在详情视图递归展示子消息并提示深度截断，未知类型保留原始类型码与可读文本，全程零网络请求

#### Scenario: 非桌面宿主浏览器预览模式展示全类型合成演示数据
- **WHEN** 在非 Tauri 纯浏览器预览环境中打开聊天浏览界面
- **THEN** 前端加载仅使用 `wxid_synthetic_*` 前缀且覆盖全部 16 种消息类型的只读合成会话与消息，不访问真实本地文件系统或数据库

### Requirement: 只读分片句柄复用与附属库条件下推
账号只读查询层必须（MUST）在浏览会话周期内复用只读 SQLite 连接、表结构元数据与分片 `name2id` 映射，且全局状态互斥锁仅在克隆轻量句柄与更新并发计数时短时持有（执行 SQLite 查询与文件 I/O 前必须释放锁）；查询层必须（MUST）对 `hardlink.db`（按 `md5` 查多候选及原图/缩略图）与 `media_*.db`（按消息标识读语音 BLOB）执行 SQL `WHERE` 条件下推，并在 `source_account_dir` 安全边界内只读探测本地缩略图候选，拒绝符号链接逃逸与路径穿越。

#### Scenario: 条件下推检索附件多候选与语音 BLOB 并拦截路径穿越
- **WHEN** 按 `md5` 查询同时包含原图与缩略图的 `hardlink.db` 记录，或按消息标识读取 `media_*.db` 语音 BLOB
- **THEN** 查询层通过 SQL 条件下推直接命中目标记录并仅返回落于 `source_account_dir` 合法边界内的只读路径候选，越界路径被安全过滤且微信源目录保持只读

### Requirement: 按账号写入中并发锁与在途读排空
在执行首次或重跑解密（`run_initial_decrypt`）前，桌面宿主必须（MUST）先按 `account_id` 获取排他写守卫（重入时立即返回 `ACCOUNT_BUSY`），等待该账号在途只读请求归零后再关闭并丢弃全部只读数据库句柄，且在整段解密期间拒绝该账号的浏览类请求（立即返回 `ACCOUNT_BUSY`，严禁重建会话抢占 Windows 文件锁）；在 `switch_active_account` 或变更 `workspace_dir`/`active_account_id`/`ffmpeg_path`（`save_global_config` 保持既有返回签名兼容）时，必须（MUST）显式失效对应旧会话句柄。

#### Scenario: 解密前排空在途只读请求并在解密期间以 ACCOUNT_BUSY 阻止重入与并发浏览
- **WHEN** 聊天浏览会话存在针对某 `account_id` 的在途只读请求，随后触发 `run_initial_decrypt`，且在解密进行中并发发起该账号的浏览命令或第二次解密
- **THEN** 写守卫等待在途只读请求归零并显式释放全部只读 SQLite 句柄后再执行明文库原子替换；解密期间该账号的并发浏览命令与重复解密均立即返回 `ACCOUNT_BUSY` 且不重建只读会话，解密结束或异常退出时守卫自动释放

### Requirement: 公共脱敏结构化错误契约
桌面宿主必须（MUST）将聊天浏览与引导初始化阶段的后端错误统一映射为脱敏结构化 `AppError { code, message, hint }`（与既有引导向导错误前端契约完全兼容，涵盖 `ACCOUNT_NOT_ACTIVE`、`DECRYPTED_DB_MISSING`、`ACCOUNT_BUSY`、`SESSION_NOT_FOUND`、`MEDIA_ERROR`、`MEDIA_NOT_FOUND` 等错误码），错误码与诊断文本中必须（MUST）严禁出现密钥明文或真实个人隐私信息。

#### Scenario: 浏览接口发生数据库或参数异常时返回脱敏 AppError
- **WHEN** 浏览请求传入非法会话标识或底层明文库结构异常导致读取失败
- **THEN** 后端返回含稳定错误码、中文原因说明与可执行建议的 `AppError`，且负载中不包含密钥明文或真实用户敏感数据
