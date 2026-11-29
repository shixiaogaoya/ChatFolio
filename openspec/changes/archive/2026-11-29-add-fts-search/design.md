# 设计：独立 fts.db 全文检索、预分词游标构建与聊天跳转定位

## 上下文与约束

- 承接 `add-message-db` 提供的 `AccountDb::read_messages_after_cursor` 增量游标契约与 `add-chat-viewer` 的 `ViewerState` / `ViewerMessageDto` 脱敏浏览体系，业务动机与不做边界见 `proposal.md`。
- 严格遵守 `AGENTS.md` 五条红线与根 `Cargo.toml` 强约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-db` 与 `crates/cli` 严格零网络依赖。
  2. 微信 `xwechat_files` 原目录与 `accounts/<account_id>/db/` 明文数据库全程仅以只读方式访问，绝不向 `db/` 或微信原目录写入任何索引、临时文件或 WAL 副产品。
  3. 检索文本抽取与 DTO 映射严禁纳入 `ParsedContent::Image.aes_key`、任何数据库/媒体密钥明文或原始 XML 敏感属性；测试与纯浏览器预览模式仅使用代码合成样本与 `wxid_synthetic_*` 前缀。
- Tauri 侧全部 SQLite 建库、检索与上下文查询均经 `tauri::async_runtime::spawn_blocking` 执行，不阻塞桌面 UI 主线程。

## 模块边界与数据流

### 1. 物理隔离、`fts.db` 模式与表结构（`crates/core-db`）

- **路径与 PRAGMA 隔离**：
  - 索引库固定落盘于 `<workspace_dir>/accounts/<account_id>/fts.db`。
  - 仅对 `fts.db`（及其同目录重建临时库）自身启用 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;` 与有界 `busy_timeout`；对 `accounts/<account_id>/db/*.db` 仍坚持 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = true`。
- **三表核心模式**：
  - `fts_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)`：持久化索引元数据与断点续建状态，核心键包含 `schema_version`、`account_id`、`cursor_json`（`Option<MessageCursor>` JSON）、`indexed_doc_count`（已写入 `fts_docs` 的文档条数）、`scanned_message_count`（累计扫描消息总数，含无文本媒体消息）、`last_sync_unix` 与 `index_state`（如 `ready` / `partial`）。
  - `fts_docs(doc_id INTEGER PRIMARY KEY AUTOINCREMENT, shard TEXT NOT NULL, local_id INTEGER NOT NULL, server_id INTEGER NOT NULL, session_id TEXT NOT NULL, sender_id TEXT NOT NULL, sender_name TEXT NOT NULL, timestamp INTEGER NOT NULL, kind TEXT NOT NULL, raw_text TEXT NOT NULL, UNIQUE(shard, local_id))`：保存检索文档元信息与脱敏原文，并针对 `(session_id, timestamp)`、`(timestamp)`、`(kind)` 建辅助索引以加速多维过滤。
  - `fts_messages USING fts5(tokens, sender_tokens, tokenize = 'unicode61 remove_diacritics 0')`：与 `fts_docs` 通过共享 `rowid`（显式写入 `rowid = doc_id`）1:1 关联，承载预分词后的正文 `tokens` 与发送者/备注/ID `sender_tokens`。

### 2. Rust 轻量预分词、防注入查询与脱敏文本抽取（`crates/core-db`）

- **轻量预分词 `tokenize_for_fts(input: &str) -> Vec<String>`**：
  - 遍历输入文本的字符与分段：
    - CJK 汉字（含统一表意文字及扩展区）、日文假名（平假名/片假名）与韩文谚文音节按单字拆分为独立 token；
    - 连续的 ASCII 或其余 Unicode 字母/数字（如 `oauth2`、`v42`、`rust`、`2026`）保持为一个完整原词并统一转为小写（ASCII/Unicode 小写归一化）；
    - 标点符号、空白字符与控制字符仅作为词界分隔符剥离，不生成 token。
  - 写入 `fts_messages` 时将 token 序列以单空格拼接；因为底层 FTS5 使用 `unicode61 remove_diacritics 0`，预拆分后的空格分隔单字与原词可被原生精确索引，支持 1–2 字中文短词及中英混排查询。
- **安全查询构造 `build_fts_match_query(raw_query: &str) -> Option<String>`**：
  - 对用户输入先剥离/忽略 FTS5 语法特殊字符（如 `"`, `*`, `(`, `)`, `:`, `^`, `+`, `-`, `{`, `}` 等）与布尔运算符注入风险，并按“非字母数字且非 CJK 的分隔边界”切分为若干连续有效 token 片段（segment）：
    - 若全查询无有效 token，返回 `None`（检索接口直接返回空结果集而不执行非法 `MATCH` 语句）；
    - 若整体仅 1 个连续片段且仅含 1 个 token：当该 token 为纯 ASCII 字母数字且长度 `>= 2` 时生成前缀匹配 `"tok"*`（兼顾英文前缀输入体验），当该 token 为 CJK 单字或长度为 1 的单字符时生成精确匹配 `"tok"`（避免单字符前缀通配放大噪声）；
    - 若某片段包含多个连续 token（如中文短语 `"微信"` 拆成 `["微", "信"]`，或中英连续无分隔片段），将该片段包裹为 FTS5 精确短语 `"t1 t2 ..."`，确保多字按相邻顺序命中而不跨句误召回；多个片段之间以空格（隐式 `AND`）连接。
- **脱敏正文抽取 `extract_searchable_text(record: &RichMessageRecord) -> String`**：
  - 按 `ParsedContent` 变体提取用户可见文本：正文、系统提示、引用正文与被引用内容/发送者、链接标题/描述/来源名、文件名与扩展名、`MergedForward` 标题及递归子条目发送者/摘要、`Card` 标题/副标题/可读明细键值对、`Unknown` 可读摘要等。
  - 对 `ParsedContent::Image` 与 `Emoji` 不提取原始解密密钥或私有加密元信息，**严禁纳入 `ParsedContent::Image.aes_key` 或任何密钥/原始 XML 敏感属性**；无有效文本的媒体消息返回空串，不写入 `fts_docs` / `fts_messages`。
- **结构体安全高亮 `snippet_segments: Vec<SnippetSegment>`**：
  - 定义 `SnippetSegment { pub text: String, pub highlighted: bool }`。
  - 检索命中后基于 `raw_text` 与查询 token 在字符边界（Unicode `char` 偏移安全切片）上执行大小写不敏感匹配，生成带有限上下文裁剪窗口（如前后省略号）的有序分段列表，彻底杜绝 HTML 注入与 `dangerouslySetInnerHTML`。

### 3. 游标增量追加、断点续建与原子全量重建（`crates/core-db`）

- **游标增量追加与断点续建**：
  - 每次增量同步从 `fts_meta` 读取已有 `cursor_json`（无则从 `None` 起步），循环调用 `AccountDb::read_messages_after_cursor(cursor.as_ref(), batch_size)`，按 `(shard_file::table)` 独立水位有序拉取新消息。
  - 每个批次在 `fts.db` 单一事务内完成：对提取出非空可检索文本的记录，通过 `INSERT OR IGNORE INTO fts_docs(..., shard, local_id, ...) VALUES (...)` 依赖 `UNIQUE(shard, local_id)` 保证幂等，并在新插入行时以 `last_insert_rowid()` 同步写入 `fts_messages(rowid, tokens, sender_tokens)`；同时无论本批是否写入可检索文档（即便整批全部为无文本图片/语音/视频消息），均在事务内更新 `fts_meta` 的 `cursor_json`、`indexed_doc_count`、`scanned_message_count` 与 `last_sync_unix` 后提交，确保断点续建不会重复空扫已处理媒体消息。
  - 每批循环边界检查协作式取消信号（`&AtomicBool`）：收到取消信号时立即终止后续拉取并返回已提交进度（保留 `index_state` 及最新 `cursor_json`），供下次增量同步无缝续建。
- **原子全量重建**：
  - 全量重建不在原 `fts.db` 上 `DELETE` 覆写，而是在 `<workspace_dir>/accounts/<account_id>/` 同目录创建排他临时文件 `fts.tmp.db`（清理遗留旧临时文件及 `-wal`/`-shm` 后新建连接），从 `cursor = None` 起按批写入全部消息；中途触发取消或发生错误时删除临时库文件，既有 `fts.db` 保持原样可用。
  - 全部批次写完后提交并执行 `PRAGMA quick_check` 校验临时库完整性，关闭临时库连接（使临时 `-wal` 检查点收敛），清理目标目录旧 `fts.db-wal` / `fts.db-shm`，最后通过同目录原子 `rename`（Windows 上覆盖目标替换）将 `fts.tmp.db` 升格为 `fts.db`。

### 4. 会话锚点上下文窗口查询（`crates/core-db`）

- 为支持从搜索结果直达原始聊天位置，在 `AccountDb` 新增 `get_session_messages_around`：
  - 入参：`session_id`、锚点三元组 `(timestamp, local_id, shard)`、向更早条数 `before_limit`、向更新条数 `after_limit`。
  - 复用既有跨分片按 `(timestamp, local_id, shard)` 确定性全序比较逻辑：向前查询 `<= anchor`（倒序取 `before_limit + 1 + 1` 判断 `has_more_before` 与锚点对齐），向后查询 `> anchor`（正序取 `after_limit + 1` 判断 `has_more_after`），最终按时间正序合并输出唯一去重消息切片，并附带 `anchor_found`、`has_more_before`、`older_cursor`、`has_more_after`、`newer_cursor`。

### 5. `memotrace-cli fts` 子命令（`crates/cli`）

- 新增 `crates/cli/src/cmd_fts.rs` 并在 `main.rs` 注册 `fts` 子命令，支持 4 个动作：
  - `memotrace-cli fts build`：支持 `--workspace`、`--account`、`--rebuild`、`--batch-size`，输出同步/重建进度与统计汇总。
  - `memotrace-cli fts search`：支持 `--workspace`、`--account`、`--query`（必填）、`--session`、`--sender`、`--kind`、`--from-ts`、`--to-ts`、`--limit`、`--offset`、`--json`。
  - `memotrace-cli fts status`：读取并打印 `fts.db` 就绪状态、文档数、扫描消息数与游标概况。
  - `memotrace-cli fts demo`：在临时目录利用 `memotrace_core_db::synthetic` 合成账号数据构建临时 `fts.db` 并执行 1–2 字中文短词、英数混合及多维筛选演示验证。

### 6. Tauri `FtsState` 协同锁与 5 个检索跳转 IPC（`src-tauri/`）

- **双状态防锁与忙碌错误码协同**：
  - 在 `src-tauri/src/error.rs` 新增 `FTS_INDEX_BUSY`（如 `AppError::fts_index_busy()`）及缺失库/索引异常的脱敏映射；保持无激活账号与明文库缺失统一返回 `ACCOUNT_NOT_ACTIVE` / `DECRYPTED_DB_MISSING`。
  - 新增 `FtsState`（在 `src-tauri/src/lib.rs` 托管），按 `account_id` 维护 `active_sync_tasks`（含协作式取消 `Arc<AtomicBool>`）、活跃写锁与在途 `fts.db` 查询计数（`Condvar` 排空）：
    - 执行 `sync_fts_index` 前：先检查 `FtsState` 中同一 `account_id` 是否已有正在运行的同步/重建任务，重入立即返回 `FTS_INDEX_BUSY`；同时通过 `ViewerState::acquire_read_guard(&account_id)` 确认目标账号当前未处于解密/切账号写锁中（若正在解密则返回 `ACCOUNT_BUSY`）。
    - 执行全量重建原子 `rename` 替换 `fts.db` 前：经 `FtsState` 排空当前账号在途 `search_fts_messages` 只读查询句柄，避免 Windows 下只读连接占用导致 `fts.db` 原子重命名或旧 `-wal/-shm` 清理失败。
    - 执行 `run_initial_decrypt` 或 `switch_active_account` 前：`setup.rs` 先协调 `FtsState` 请求取消/排空目标账号在途索引任务与只读检索句柄（若目标账号正在进行不可立即中断的重写入且未排空则拒绝或等待安全释放），防止解密替换明文库与索引读取冲突。
- **5 个 `spawn_blocking` IPC 命令（`src-tauri/src/commands.rs` & `fts.rs`）**：

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `get_fts_status` | 无 | `Result<FtsStatusDto, AppError>` | 校验激活账号与明文库就绪状态，只读探测 `fts.db` 元数据、当前是否正在同步及 `indexed_doc_count` / `scanned_message_count` |
| `sync_fts_index` | `input: SyncFtsIndexInput`（`rebuild: bool`） | `Result<FtsSyncSummaryDto, AppError>` | 校验 `ACCOUNT_BUSY` 与 `FTS_INDEX_BUSY` 后执行增量追加或原子全量重建，支持进度事件通知与协作式取消结果反馈 |
| `cancel_fts_index` | 无 | `Result<bool, AppError>` | 对当前激活账号在途 `sync_fts_index` 设置协作式取消标志并返回是否存在活跃任务 |
| `search_fts_messages` | `input: SearchFtsInput` | `Result<FtsSearchResponseDto, AppError>` | 执行安全 `MATCH` 查询与会话/发送者/类型/时间区间过滤，返回脱敏命中列表（含 `snippet_segments`）及总数/分页信息 |
| `get_session_messages_around` | `input: GetSessionMessagesAroundInput` | `Result<ViewerMessageAnchorPageDto, AppError>` | 经 `ViewerState` 只读守卫调用 `AccountDb::get_session_messages_around`，将消息映射为剥离 `aes_key` 的 `ViewerMessageDto` 正序窗口与双向游标 |

### 7. React 全文检索工作台与聊天锚点跳转定位（`src/`）

- **主导航与跨页跳转流（`src/App.tsx`）**：
  - 将 `search`（“全文检索”）从 `PLANNED_NAV` 升级接入 `PRIMARY_NAV`，并维护 `pendingJumpTarget: { accountId, sessionId, anchor: TimelineCursor, highlightKey } | null` 状态；用户在 `FtsSearchWorkspace` 点击任一搜索结果的“定位到上下文”时，设置跳转目标并切换至 `chat` 视图。
- **`FtsSearchWorkspace.tsx`（`src/components/search/`）**：
  - 顶部状态条展示索引就绪状态、已索引文档数/已扫描消息数、最后同步时间，并提供“增量更新索引”、“全量重建”与同步进行中的“取消”按钮。
  - 检索输入与多维筛选栏：支持 1–2 字中文短词及英文前缀检索，提供会话下拉筛选、发送者关键字筛选、消息类型筛选（文本/引用/链接/文件/合并转发/卡片等）与起止日期区间筛选。
  - 结果列表仅通过遍历 `hit.snippet_segments` 渲染普通 `<span>` 与高亮 `<mark>`，**严禁使用 `dangerouslySetInnerHTML`**；每条结果展示会话名称、发送者、时间戳、消息类型徽标与“定位到上下文”操作按钮。
- **`ChatViewerWorkspace.tsx` & `MessageStreamPane.tsx` 锚点定位与回到最新**：
  - 收到 `pendingJumpTarget` 后自动选中对应会话并调用 `get_session_messages_around` 加载锚点前后消息窗口，通过虚拟列表定位滚动至目标消息并给予短时视觉高亮标识。
  - 当处于历史锚点视图（`hasMoreNewer === true`）时，支持向下滚动或点击加载更新分页（复用正序/定向游标），并在底部悬浮展示“回到最新”按钮；点击“回到最新”即重置为常规最新倒序吸底视图。
- **纯浏览器预览降级（`!isDesktopHost()`）**：
  - 在 `src/lib/tauri.ts` 与 `src/lib/syntheticViewerDemo.ts`（或配套合成检索演示模块）为全部 5 个 IPC 提供仅使用 `wxid_synthetic_*` 前缀的离线演示实现，支持在纯浏览器环境完整体验短词检索、多维筛选、高亮分段与锚点跳转。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 中文与短词分词策略 | **Rust 轻量预分词（CJK/假名/谚文单字 + 字母数字原词转小写）写入原生 `unicode61 remove_diacritics 0`** | **引入外部 C/C++ 分词扩展（如 jieba/icu 编译入 SQLite）**：显著增加 Windows MSVC 跨平台构建与二进制体积负担，且与 `unicode61` 预分词相比难以保持轻量化与确定性；**仅依赖 SQLite `unicode61` 或 `trigram`**：`unicode61` 无法拆中文单字，`trigram` 对 1–2 字短词无法命中 |
| 多字词防跨句误召回 | **同片段多 token 构造 FTS5 精确短语 `"t1 t2 ..."`；单 ASCII>=2 词前缀 `"tok"*`；剥离特殊字符防注入** | **裸拼 `AND` 或直接透传用户输入给 `MATCH`**：拆字后裸 `AND` 会导致相隔甚远的单字误匹配，透传用户输入易触发 FTS5 语法注入报错 |
| 索引写入与重建可靠性 | **独立 `fts.db`（WAL + NORMAL）游标分批事务幂等追加 + 同目录 `.tmp.db` `quick_check` 原子 `rename` 重建** | **原地 `DELETE` 重建或把 `fts` 表建入 `db/message_*.db`**：直接写入 `db/` 违反明文库只读与来源分离边界；原地删除重建在崩溃或取消时会损坏已有索引 |
| 高亮渲染安全边界 | **后端输出结构体分段 `snippet_segments: Vec<{ text, highlighted }>`，前端纯 JSX 渲染** | **SQLite `snippet()` 返回 `<b>` HTML 标签再在前端 `dangerouslySetInnerHTML`**：聊天记录文本含任意用户输入与 XML 片段，直接插入 HTML 存在 XSS 风险 |
| 搜索结果跳转上下文 | **新增 `get_session_messages_around` 围绕锚点拉取前后窗口并支持“回到最新”** | **从最新消息一页一页自动向上翻页直到命中锚点**：当会话存在数万条历史消息时会触发海量 IPC 与卡顿 |

## 风险与权衡

- **[风险] 全部为无文本媒体消息的批次导致游标停滞或重复扫描** → **缓解**：即便 `extract_searchable_text` 返回空串使该批 0 条写入 `fts_docs`，事务仍强制推进 `fts_meta.cursor_json` 与 `scanned_message_count`，并在单元测试覆盖纯媒体批次断点续建场景。
- **[风险] Windows 下 `fts.db` 重建或解密更新明文库发生文件句柄锁冲突** → **缓解**：通过 `FtsState` 与 `ViewerState` 双向协同（`ACCOUNT_BUSY` / `FTS_INDEX_BUSY`），在原子 `rename` 前排空同账号在途 `fts.db` 查询并确保临时连接已关闭且旧 `-wal/-shm` 已清理；解密前同样协调等待/排空在途检索访问。
- **[风险] 锚点跳转后正/倒序游标衔接产生重复或漏消息** → **缓解**：`get_session_messages_around` 严格复用 `(timestamp, local_id, shard)` 确定性三元组边界比较并在前端按 `getViewerMessageKey` 去重，且提供“回到最新”一键复位到标准倒序分页状态。
