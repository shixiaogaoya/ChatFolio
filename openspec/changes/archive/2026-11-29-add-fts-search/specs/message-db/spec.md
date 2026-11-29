# Spec Delta: 独立 fts.db 全文检索、预分词游标构建与聊天跳转定位（message-db）

## ADDED Requirements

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
`AccountDb::get_session_messages_around` 必须（MUST）依据 `(timestamp, local_id, shard)` 全序返回指定会话锚点消息前后的上下文窗口及双向翻页状态；命令行工具 `memotrace-cli` 必须（MUST）提供 `fts <build|search|status|demo>` 子命令以离线验证建库、查询与合成演示。

#### Scenario: 按锚点定位跨分片会话上下文并运行 CLI fts 演示命令
- **WHEN** 调用 `AccountDb::get_session_messages_around` 定位跨分片会话中的某条历史消息，或执行 `memotrace-cli fts demo`
- **THEN** 上下文接口按时间正序返回包含目标锚点及前后有限条数的去重消息窗口与前后翻页标记；`memotrace-cli fts` 基于合成或本地账号索引正常输出状态与短词检索结果且零网络请求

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
