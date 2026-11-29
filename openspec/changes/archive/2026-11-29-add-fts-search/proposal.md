# 提案：实现独立 fts.db 全文检索、预分词游标构建与聊天跳转定位

## Why

`add-message-db` 已在 `core-db` 中暴露按 `(shard_file::table)` 独立水位遍历消息的增量游标接口 `AccountDb::read_messages_after_cursor`，`add-chat-viewer` 也已交付桌面三栏聊天浏览器，但当前仅支持在单一会话列表中进行名称过滤，尚无跨全部聊天分片的离线全文检索能力；同时 SQLite 内置 `unicode61` 分词器会将连续中文切分为整段，无法检索 1–2 字中文短词或混合中英短语。本切片作为 M2 浏览检索阶段的第二块核心拼图，交付物理隔离的 `fts.db`、Rust 轻量 CJK 预分词索引构建/增量追加与安全检索、桌面端检索工作台以及从命中结果直接跳转至聊天上下文窗口的完整闭环。

## What Changes

- **`crates/core-db` 独立 `fts.db`、预分词引擎与锚点上下文窗口**：
  - **物理隔离与表结构**：在 `<workspace_dir>/accounts/<account_id>/fts.db` 建立独立全文检索库，与 `accounts/<account_id>/db/` 明文库严格物理隔离；仅对 `fts.db` 自身开启 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`，绝不写入 `db/` 或微信 `xwechat_files` 原目录。建表包含 `fts_meta`、`fts_docs(doc_id, shard, local_id, server_id, session_id, sender_id, sender_name, timestamp, kind, raw_text, UNIQUE(shard, local_id))` 与共享 `rowid` 的 `fts_messages USING fts5(tokens, sender_tokens, tokenize = 'unicode61 remove_diacritics 0')`。
  - **Rust 轻量预分词与安全查询**：提供 `tokenize_for_fts(input)`（CJK 汉字及东亚表意文字/假名/谚文按单字拆分，连续 ASCII/Unicode 字母数字转小写并保持完整原词，标点与空白作为分隔符）；提供 `build_fts_match_query(raw_query)`（安全剥离 FTS5 特殊字符防语法注入，单 ASCII 词长度 `>= 2` 走前缀匹配 `"tok"*`，单字符或单个 CJK 字走精确匹配 `"tok"`，多 token 片段包裹 FTS5 精确短语 `"t1 t2 ..."` 避免跨句误召回）。
  - **脱敏文本抽取与结构体安全高亮**：`extract_searchable_text` 从富消息结构中提取可检索正文与摘要，严禁纳入 `ParsedContent::Image.aes_key` 或任何密钥/原始 XML 敏感属性；检索命中高亮采用结构体分段 `snippet_segments: Vec<{ text, highlighted }>`，禁止向前端输出拼接 HTML。
  - **游标增量追加与原子全量重建**：消费 `AccountDb::read_messages_after_cursor` 按 `(shard_file::table)` 独立水位分批事务幂等追加，即使整批消息均为无文本媒体记录也推进 `cursor_json` 与 `scanned_message_count`；支持协作式取消与断点续建。全量重建采用同目录排他 `.tmp.db` + `PRAGMA quick_check` + 清理旧 `-wal`/`-shm` + 原子 `rename`，失败或取消时不损坏既有 `fts.db`。
  - **锚点上下文窗口查询**：新增 `AccountDb::get_session_messages_around`，按 `(timestamp, local_id, shard)` 确定性全序返回锚点前后的消息窗口与双向游标，支撑检索结果跳转定位。
- **`crates/cli` 离线检索探针**：
  - 新增 `memotrace-cli fts <build|search|status|demo>` 子命令，支持对指定工作区账号执行增量建库/全量重建、状态查询、短词与多维筛选检索，以及基于纯代码合成库运行离线演示。
- **`src-tauri/` 宿主并发协同与 5 个 IPC 命令**：
  - 新增 `FtsState` 与 `ViewerState` 协同防锁：基于 `ACCOUNT_BUSY` 与 `FTS_INDEX_BUSY` 隔离在途解密/切账号、并发建库与只读查询句柄，避免 Windows 文件锁冲突。
  - 新增 5 个 `spawn_blocking` Tauri 命令：`get_fts_status`、`sync_fts_index`、`cancel_fts_index`、`search_fts_messages`、`get_session_messages_around`，统一映射脱敏 `AppError` 并复用 `ViewerMessageDto`（剥离 `aes_key`）。
- **`src/` React 全文检索工作台、锚点跳转与预览降级**：
  - 激活主导航中的“全文检索（`search`）”工作台 `FtsSearchWorkspace`：展示索引状态条与增量同步/全量重建/取消控件，支持 1–2 字短词查询、会话/发送者/消息类型/时间区间多维筛选、零 `dangerouslySetInnerHTML` 的 `snippet_segments` 安全高亮呈现及点击跳转会话上下文。
  - 扩展 `ChatViewerWorkspace` 与 `MessageStreamPane`：支持接收检索跳转锚点、调用 `get_session_messages_around` 居中定位高亮锚点消息，并在历史锚点浏览态提供向下拉取新消息及一键“回到最新”吸底模式。
  - 扩展 `!isDesktopHost()` 纯浏览器预览模式下的 `wxid_synthetic_*` 合成全文检索与锚点跳转演示数据。
- **明确不做的边界**：
  - 不包含 `add-sync-manager`（日常一键增量解密同步与媒体缓存统计清理）；
  - 不包含 M3 离线归档导出（`add-html-export`、`add-data-export`）；
  - 不包含 M4 构建打包与签名自动更新（`add-ffmpeg-ci`、`add-auto-updater`、`add-release-bundle`）。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `message-db` 能力域上增量扩展独立 `fts.db` 全文检索与锚点上下文跳转契约 -->

### Modified Capabilities

- `message-db`：新增物理隔离的 `fts.db` 表结构与 WAL 模式契约、Rust CJK 单字与英数原词预分词及防注入 `MATCH` 查询契约、脱敏正文抽取与结构体安全高亮契约、游标增量追加/断点续建与 `.tmp.db` 原子重建契约、锚点上下文窗口查询及 CLI/Tauri/React 全文检索与跳转契约

## Impact

- **核心层（`crates/`）**：
  - `crates/core-db`：新增 `fts` 子模块（表结构初始化、`tokenize_for_fts`、`build_fts_match_query`、`extract_searchable_text`、增量追加/取消/原子重建、`search_fts_messages` 与 `snippet_segments`），并在 `AccountDb` 新增 `get_session_messages_around` 与合成库单元测试；保持零网络依赖与源目录/`db/` 严格只读。
  - `crates/cli`：新增 `cmd_fts.rs` 并注册 `memotrace-cli fts <build|search|status|demo>` 子命令。
  - 不触碰 `crates/core-crypto`、`crates/core-key`、`crates/core-media`、`crates/core-export` 及根 `Cargo.toml` Lint 规则。
- **桌面宿主（`src-tauri/`）**：新增 `fts.rs`（`FtsState` 与 5 个检索/同步/跳转业务逻辑），扩展 `error.rs`（补充 `FTS_INDEX_BUSY` 等脱敏错误码）、`setup.rs`（解密/切账号时协调 `FtsState` 释放/防重入）、`commands.rs` 与 `lib.rs` 注册 5 个 `spawn_blocking` 命令。
- **前端（`src/`）**：扩展 `src/lib/tauri.ts` 与合成演示模块（5 个命令 DTO 与 `!isDesktopHost()` 合成检索数据）；新增 `src/components/search/FtsSearchWorkspace.tsx`；扩展 `ChatViewerWorkspace.tsx`、`MessageStreamPane.tsx` 与 `src/App.tsx`（激活 `search` 导航及跨视图跳转状态传递）。
- **文档与红线**：切片实施验收后同步更新 `openspec/README.md` 与根 `README.md` 状态，并执行严格 OpenSpec 校验、Redline 审计与全量单测。
