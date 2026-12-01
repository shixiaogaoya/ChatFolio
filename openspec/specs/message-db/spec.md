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
`core-db` 必须（MUST）配备纯代码合成的明文测试数据库生成工具，覆盖 `contact.db`、`session.db`、`message_*.db`、`media_*.db`、`head_image.db`、`hardlink.db` 及合并转发/只读卡片用例，确保全部测试与 `chatfolio-cli inspect-db` 探针验证不依赖任何真实个人聊天库即可在 CI 中执行。

#### Scenario: 在无微信安装的构建机运行全量测试与探针
- **WHEN** 在干净的 Windows 或 CI 环境中运行 `core-db` 单元测试或使用 `chatfolio-cli inspect-db` 检查合成账号目录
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

### Requirement: 独立 fts.db 物理隔离与 WAL 模式表结构
全文检索模块必须（MUST）将索引库隔离存放于 `<workspace_dir>/accounts/<account_id>/fts.db`，严禁写入 `accounts/<account_id>/db/` 或微信 `xwechat_files` 原目录；初始化时必须（MUST）仅对 `fts.db` 开启 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`，并创建 `fts_meta`、`fts_docs(doc_id, shard, local_id, server_id, session_id, sender_id, sender_name, timestamp, kind, raw_text, UNIQUE(shard, local_id))` 与共享 `rowid` 的 `fts_messages USING fts5(tokens, sender_tokens, tokenize = 'unicode61 remove_diacritics 0')`。

#### Scenario: 初始化 fts.db 时启用 WAL 并严格保持明文库与源目录只读
- **WHEN** 为指定账号初始化或打开全文检索索引库 `<workspace_dir>/accounts/<account_id>/fts.db`
- **THEN** 系统仅对 `fts.db` 启用 `journal_mode = WAL` 与 `synchronous = NORMAL` 并创建 `fts_meta`、`fts_docs`（含 `UNIQUE(shard, local_id)`）及共享 `rowid` 的 `fts_messages` FTS5 虚表，`accounts/<account_id>/db/` 与微信 `xwechat_files` 原目录全程保持未写入状态

### Requirement: Rust 轻量预分词与防注入安全查询
预分词器 `tokenize_for_fts` 必须（MUST）将 CJK 汉字及东亚表意文字、假名、谚文按单字拆分，将连续 ASCII/Unicode 字母数字转小写保持原词，以标点空白分隔；查询构造器 `build_fts_match_query` 必须（MUST）剥离 FTS5 特殊字符防语法注入，对长度 `>= 2` 的单 ASCII 词用前缀匹配 `"tok"*`，对单字符或单个 CJK 字用精确匹配 `"tok"`，并对多 token 片段包裹精确短语 `"t1 t2 ..."` 避免跨句误召回。

#### Scenario: 预分词与安全查询支持 1–2 字中文短词、英数原词及特殊字符防注入
- **WHEN** 对包含中英混排正文的消息建立索引，并分别以 1 字中文、2 字中文短词、ASCII 前缀词及包含 `"*():^` 等 FTS5 特殊字符的输入发起检索
- **THEN** `tokenize_for_fts` 与 `build_fts_match_query` 按规则生成精确单字、精确短语或 `"tok"*` 查询，命中对应消息，且特殊字符被安全剥离不会触发 SQLite FTS5 语法错误

### Requirement: 索引脱敏抽取与结构体安全高亮
索引正文抽取函数 `extract_searchable_text` 必须（MUST）严禁纳入 `ParsedContent::Image.aes_key` 或任何密钥及原始 XML 敏感属性；检索命中高亮结果必须（MUST）以结构体分段 `snippet_segments: Vec<{ text, highlighted }>` 输出，且前端严禁使用 `dangerouslySetInnerHTML` 拼接渲染 HTML。

#### Scenario: 索引正文抽取与搜索结果输出彻底剥离 aes_key 与敏感 XML 属性
- **WHEN** 对包含带 `aes_key` 元数据的图片消息或嵌套 XML/卡片的记录执行 `extract_searchable_text` 与检索查询
- **THEN** 落入 `fts_docs.raw_text`、`fts_messages` 及返回 DTO 的内容中均不包含任何 `aes_key` 或密钥/原始 XML 敏感属性，且前端仅通过 `snippet_segments` 纯文本节点渲染高亮

### Requirement: 游标增量追加与协作式断点续建
增量同步必须（MUST）消费 `AccountDb::read_messages_after_cursor` 按 `(shard_file::table)` 独立水位分批在单事务内幂等写入 `fts_docs` 与 `fts_messages`，并在 `fts_meta` 更新 `cursor_json`、`indexed_doc_count` 与 `scanned_message_count`；即使整批消息均为无文本媒体消息，也必须（MUST）推进 `cursor_json` 与 `scanned_message_count`，并支持协作式取消与断点续建。

#### Scenario: 纯媒体批次推进游标并在协作式取消后从断点续建
- **WHEN** 增量构建遇到整批仅含无文本图片或语音的消息，或在中途收到协作式取消信号后再次触发增量同步
- **THEN** 已提交批次的 `cursor_json` 与 `scanned_message_count` 正确推进且幂等去重，再次同步时仅从断点之后增量拉取，不重不漏

### Requirement: 同目录临时库原子全量重建
全量重建必须（MUST）在 `<workspace_dir>/accounts/<account_id>/` 同目录使用排他 `.tmp.db` 临时库导入数据，完成后执行 `PRAGMA quick_check` 校验、清理旧 `fts.db-wal` 与 `fts.db-shm` 并执行原子 `rename` 覆盖 `fts.db`；任何失败或取消均不得损坏既有可用 `fts.db`。

#### Scenario: 全量重建失败或取消时通过临时库原子替换保护既有索引
- **WHEN** 触发 `fts.db` 全量重建并在 `.tmp.db` 写入期间发生取消或 `PRAGMA quick_check` 失败，以及正常通过校验的场景
- **THEN** 异常或取消时清理 `.tmp.db` 且原有 `fts.db` 保持完整可读；校验通过时关闭临时连接、清理旧 `-wal`/`-shm` 并原子 `rename` 替换正式 `fts.db`

### Requirement: 会话锚点上下文窗口查询与 CLI 离线探针
`AccountDb::get_session_messages_around` 必须（MUST）依据 `(timestamp, local_id, shard)` 全序返回指定会话锚点消息前后的上下文窗口及双向翻页状态；命令行工具 `chatfolio-cli` 必须（MUST）提供 `fts <build|search|status|demo>` 子命令以离线验证建库、查询与合成演示。

#### Scenario: 按锚点定位跨分片会话上下文并运行 CLI fts 演示命令
- **WHEN** 调用 `AccountDb::get_session_messages_around` 定位跨分片会话中的某条历史消息，或执行 `chatfolio-cli fts demo`
- **THEN** 上下文接口按时间正序返回包含目标锚点及前后有限条数的去重消息窗口与前后翻页标记；`chatfolio-cli fts` 基于合成或本地账号索引正常输出状态与短词检索结果且零网络请求

### Requirement: 桌面端 FtsState 并发协同与检索跳转 IPC
桌面宿主必须（MUST）维护 `FtsState` 并与 `ViewerState` 双向协同，通过 `ACCOUNT_BUSY` 与 `FTS_INDEX_BUSY` 防止 `fts.db` 同步/重建与解密、切账号或并发查询之间发生句柄锁冲突，并经 `spawn_blocking` 提供 `get_fts_status`、`sync_fts_index`、`cancel_fts_index`、`search_fts_messages` 与 `get_session_messages_around` 5 个命令，返回脱敏 `AppError` 且不含 `aes_key`。

#### Scenario: 并发同步或解密期间返回 FTS_INDEX_BUSY 或 ACCOUNT_BUSY
- **WHEN** 某账号正在执行 `sync_fts_index` 时重入第二次同步，或账号处于解密写锁期间发起索引同步
- **THEN** 宿主立即返回结构化脱敏错误 `FTS_INDEX_BUSY` 或 `ACCOUNT_BUSY`，不破坏在途任务或触发 Windows 文件锁异常

### Requirement: 前端全文检索工作台、锚点跳转与预览降级
桌面端必须（MUST）激活“全文检索”主导航并提供 `FtsSearchWorkspace`（状态条、短词搜索、多维筛选、安全高亮与跳转定位）；`ChatViewerWorkspace` 必须（MUST）支持锚点上下文定位与一键“回到最新”；在 `!isDesktopHost()` 纯浏览器预览模式下必须（MUST）降级为仅含 `wxid_synthetic_*` 前缀的合成检索与跳转演示数据。

#### Scenario: 从全文检索结果点击跳转至聊天上下文并回到最新位置
- **WHEN** 用户在 `FtsSearchWorkspace` 输入短词与筛选条件命中结果后点击“定位到上下文”，随后在聊天窗口点击“回到最新”
- **THEN** 界面安全渲染 `snippet_segments` 高亮后切换至聊天视图并围绕锚点加载前后上下文且滚动高亮目标消息，点击“回到最新”后恢复常规最新消息吸底视图；非 Tauri 预览环境仅展示 `wxid_synthetic_*` 合成演示数据

### Requirement: 增量同步联动 FTS 索引更新与固定双状态锁序
桌面端 `run_incremental_sync` 必须（MUST）支持在数据库增量解密完成后按入参可选联动 `fts.db` 游标增量追加或原子全量重建（`update_fts` / `rebuild_fts`），并通过 `sync:progress` 事件按顺序推送阶段进度（`verifying_vault` → `decrypting_dbs` → `updating_fts` → `completed`）；在获取写锁执行解密前必须（MUST）严格遵守固定加锁顺序：**先获取 `FtsState` 排他锁，再获取 `ViewerState::acquire_write_guard` 排空所有在途浏览与检索只读请求并关闭只读数据库句柄**，从根源防止 AB-BA 死锁与 Windows 文件句柄占用，重入或并发浏览时统一返回脱敏 `ACCOUNT_BUSY`。

#### Scenario: 按固定锁序排空在途检索与浏览句柄后完成增量同步与 FTS 联动
- **WHEN** 账号同时存在在途聊天浏览请求或 `fts.db` 查询且用户触发 `run_incremental_sync`（开启 `update_fts` 或 `rebuild_fts`）
- **THEN** 宿主严格先取得 `FtsState` 排他守卫再通过 `ViewerState::acquire_write_guard` 排空所有在途只读请求并关闭只读句柄，同步期间并发浏览/检索返回 `ACCOUNT_BUSY`，解密完成后联动推进或重建 `fts.db` 并依次推送 `verifying_vault`、`decrypting_dbs`、`updating_fts`、`completed` 进度事件

### Requirement: 源目录不可用离线态的同步概览、FTS 与缓存可用性及导航升级
当账号为离线导入或原始 `xwechat_files` 源目录暂不可用（`source_available: false`）时，桌面端同步管理接口 `get_sync_overview` 必须（MUST）仍允许查看同步概览并给出明确离线提示，且不阻塞用户针对本地已有明文库只读触发 FTS 索引更新/重建及查看/清理媒体缓存；前端必须（MUST）将 `sync`（增量同步）升入 `PRIMARY_NAV`（仅保留 `export` 在 `PLANNED_NAV`），提供包含状态概览、逐库变更列表、FTS 联动摘要与跳转及 `!isDesktopHost()` `wxid_synthetic_*` 合成演示的 `SyncManagerWorkspace`，并在同步或清理完成后经 `workspaceRefreshNonce` 联动刷新下游视图。

#### Scenario: 源目录暂不可用时仍可查看同步概览、触发 FTS 更新与管理缓存，且前端联动刷新
- **WHEN** 某离线导入账号的源目录路径暂不可用（`source_available: false`）时打开增量同步工作台，或在源目录就绪账号完成一键增量同步后切换回聊天/检索视图
- **THEN** `get_sync_overview` 返回 `source_available: false` 与清晰离线状态说明，用户仍可触发本地 `fts.db` 更新及媒体缓存统计清理；同步成功后 `App.tsx` 递增 `workspaceRefreshNonce` 使聊天与检索视图加载最新数据，非桌面浏览器环境仅展示 `wxid_synthetic_*` 合成演示数据

### Requirement: 表情 XML 多大小写 MD5 属性与 packed_hints 兜底提取
`core-db` 的 `parse_emoji_xml` 必须（MUST）兼容读取 `<emoji>` 节点下的 `md5`、`MD5` 与 `androidmd5` 属性，并在 XML 缺少有效 MD5 属性时回退使用 `packed_hints.md5_candidates` 中的首个合法 32 位十六进制候选；提取结果必须（MUST）统一规范化为小写 32 位十六进制字符串且仅用于生成本地缓存索引键（`emoji/<product_id>/<md5>` 或 `emoji/custom/<md5>`），严禁提取、保留或请求任何微信表情 CDN URL。

#### Scenario: 兼容大小写 MD5 属性及 packed_hints 兜底并忽略 CDN URL
- **WHEN** 表情消息 XML 仅包含大写 `MD5` 或 `androidmd5` 属性（含大小写混合十六进制）并携带 `cdnurl`/`thumburl`，或 XML 缺失 MD5 属性但 `packed_info_data` 提取到合法 32 位十六进制 `packed_hints.md5_candidates`
- **THEN** `parse_emoji_xml` 输出规范化的小写 32 位十六进制 `md5` 与对应本地索引键 `local_cache_key`，且解析结果与卡片详情中不包含任何远端 CDN URL

### Requirement: 自定义表情解码优先渲染与离线降级真实原因展示
桌面端渲染 `type = "emoji"` 消息时，无论后端解析结果为正常解码（`status = "decoded"`）还是带可用缩略图的降级状态（`status = "fallback_thumbnail"`），前端必须（MUST）优先展示本地解码图像（`fallback_thumbnail` 需同时给出降级提示）；仅当无可用本地图像时才退化为占位卡片，且必须（MUST）在占位卡片中展示后端返回的真实离线降级原因（`fallback_reason`）或脱敏诊断消息，严禁静默吞掉原因或发起任何远端请求。

#### Scenario: 解码图或 fallback_thumbnail 优先展示图像且无图占位显示真实 fallback_reason
- **WHEN** 自定义表情分别处于正常解码返回 `cache_key`、`Persist` 缺失 `ffmpeg` 返回带缩略图 `cache_key` 的 `fallback_thumbnail`，或本地完全缺失/解密失败返回无可用图的 `not_found`/`fallback_thumbnail` 状态
- **THEN** 前两种情况均优先渲染本地解码图像（降级态附带缩略图降级标识与原因），无可用图时占位卡片清晰展示后端返回的真实 `fallback_reason`，全程零网络请求

### Requirement: 过滤系统占位会话并识别折叠群聊标记
`core-db` 读取 `SessionTable` 与 `contact` 表时，必须（MUST）过滤所有以 `@placeholder_` 开头的系统占位会话记录（如 `@placeholder_foldgroup`），并可选读取 `contact.flag` 列（缺失时安全回退 `0`），当 `flag & 0x1000_0000 != 0` 时在 `ChatSession.is_folded` 与 `ViewerSessionDto.is_folded` 中标记为 `true`；前端会话列表在非搜索状态下必须（MUST）将折叠会话收纳为单条「折叠的聊天」分组入口并支持展开与返回。

#### Scenario: 过滤占位行并按 contact.flag 标记折叠会话
- **WHEN** `SessionTable` 包含 `@placeholder_foldgroup` 占位行，且 `contact` 表中部分会话 `flag` 包含 `0x1000_0000`（以及旧库缺少 `flag` 列场景）
- **THEN** `list_sessions` 返回结果中不包含 `@placeholder_` 开头行，带标记会话 `is_folded == true`，旧库安全回退 `false`，且前端非搜索状态下将折叠会话收纳至「折叠的聊天」入口

### Requirement: 桌面端二进制媒体 IPC 自定义协议放行与前端字节数组兼容
Tauri 桌面宿主配置 `src-tauri/tauri.conf.json` 的 `app.security.csp` 必须（MUST）在 `connect-src` 中放行 `ipc:` 与 `http://ipc.localhost` 以避免二进制响应退回文本化；前端 `normalizeBinaryResponse` 必须（MUST）同时兼容 `ArrayBuffer`、TypedArray 视图与 `0..255` 整数数组形式返回并供头像与缓存媒体渲染，拒绝非法数据类型。

#### Scenario: CSP 放行 ipc 协议且前端正确归一字节数组与 ArrayBuffer
- **WHEN** 桌面端加载头像或解码缓存媒体返回原生 `ArrayBuffer`、TypedArray 视图或 `postMessage` 回退数字数组
- **THEN** `normalizeBinaryResponse` 均能还原为合法 `ArrayBuffer` 生成可用媒体 Blob URL，不再因数组缺少 `.buffer` 属性导致图片/头像/语音全链路加载失败

### Requirement: Read-only emoticon.db discovery and safe metadata lookup
`core-db` SHALL 在不改变既有 `missing_auxiliary` 语义的前提下于 `AccountDbInventory` 独立发现 `emoticon.db`，并提供只读接口按 MD5 检索或列举表情标题、尺寸、扩展名与分组标识，且 MUST NOT 读取或透传任何外链 CDN URL 或内嵌解密密钥。

#### Scenario: Lookup emoticon metadata without leaking URLs or keys
- **WHEN** 工作区只读 `db/` 目录包含有效 `emoticon.db` 且表内同时存有 `md5`、`caption`、`width`、`height`、`product_id` 与敏感列（如 `cdn_url`、`aes_key`）
- **THEN** `lookup_emoticon_by_md5` 与 `list_emoticon_records` MUST 仅返回脱敏后的展示元数据，且不会向源库写入任何数据

### Requirement: Sanitized sub-media metadata in merged-forward items
`core-db` 解析合并转发 `recordinfo` XML 时 SHALL 为图片与表情类 `ForwardedItem` 提取清洗后的子媒体定位字段（`media_md5`、`thumb_md5`、`data_id`、`file_size`、`media_ext`），同时过滤掉任何 `http(s)://` 外链或密钥属性。

#### Scenario: Extract safe forwarded sub-media fields from recordinfo XML
- **WHEN** 合并转发消息包含嵌套图片或表情 `dataitem` 节点
- **THEN** 对应的 `ForwardedItem` MUST 保留规范化十六进制 `media_md5`/`thumb_md5` 与安全 `data_id`/`file_size`/`media_ext`，以便桌面端直接定位并预览本地或已解码媒体

### Requirement: WeChat 4.x local voice transcript extraction and sanitization
`core-db` MUST 在不发起任何网络请求或不调用外部 ASR 的前提下，仅从消息行本地 `packed_info_data`（Protobuf `field 5 -> field 2` 为主、`field 14 -> field 2` 兼容）或语音 XML（`<voicetrans>` / `<voicemsg>` 属性）提取微信已缓存的语音转文字至 `ParsedContent::Voice.transcript`，并过滤密钥、外链属性、控制字符、原始 XML 与纯 MD5 十六进制串。

#### Scenario: Extract sanitized voice transcript from 4.x packed_info_data and XML fallback
- **WHEN** 语音消息（`local_type = 34`）在 `packed_info_data` 的 Protobuf `field 5 -> field 2`（或 `field 14 -> field 2`）包含本地转文字，或 XML 包含 `<voicetrans transtext="...">`
- **THEN** `parse_message_payload` 将清洗后的转文字写入 `ParsedContent::Voice.transcript` 并在消息摘要附带截断预览，同时误包含于图片 `field 3` 哈希或未转写消息均不误判

#### Scenario: Reject sensitive tokens or malformed payloads without failing message parsing
- **WHEN** `packed_info_data` 载荷截断畸形，或转文字字段仅含纯 32 位十六进制 MD5、原始 XML 标签或 `aeskey=`/`cdnurl=` 敏感属性
- **THEN** 提取器安全丢弃敏感或畸形值并将 `transcript` 设为 `None`，不中断同批其它消息读取

### Requirement: FTS5 indexing and search of voice transcripts
独立 `fts.db` 检索索引 MUST 通过 `extract_searchable_text` 收录非空且脱敏后的 `ParsedContent::Voice.transcript`（记录类型为 `"voice"`），并支持中英短词检索与 `kind = "voice"` 过滤；无转文字语音保持不写入空检索文档且不阻碍游标推进。

#### Scenario: Index voice transcript into fts.db and match CJK or prefix queries
- **WHEN** `FtsIndex::sync_incremental` 扫描同时包含“已转文字语音”与“无转文字语音”的账号消息表
- **THEN** 含转文字语音写入 `fts_docs`（`kind = "voice"`）并可通过 `FtsIndex::search_readonly` 命中及返回安全 `snippet_segments`，无转文字语音仅推进游标而不污染检索结果，且 `xwechat_files` 全程保持未写入状态

### Requirement: Read-only local video and file attachment probing within source boundary
`core-db` MUST 提供 `AccountDb::probe_local_video_candidates` 与 `AccountDb::probe_local_file_attachment`：优先通过 `hardlink.db` 检索，缺失时仅在 `msg/video`、`msg/file`、`FileStorage/Video` 与 `FileStorage/File` 的时间戳优先月份子目录或根目录受限深度只读探测；所有候选路径均 MUST 经 `verify_existing_file_within_root` 拦截符号链接、重解析点与 `..` 路径穿越，并全程保持源目录只读。

#### Scenario: Probe local video and attachment via hardlink or monthly directory fallback
- **WHEN** 仅存在 `hardlink.db` 映射记录，或缺失 `hardlink.db` 但文件位于 `msg/video/<YYYY-MM>/` 或 `msg/file/<YYYY-MM>/`
- **THEN** 探测接口返回位于当前账号源目录边界内的 `(video_path, thumb_path)` 或 `file_path` 供受控预览与导出复用，且源目录未发生任何写入

#### Scenario: Reject traversal filenames and symlinks escaping source root
- **WHEN** 传入包含 `../`、路径分隔符的 `file_name` 或目标文件为指向源目录外部的符号链接
- **THEN** 探测接口安全忽略或返回 `None`，绝不返回源目录边界之外的文件路径
