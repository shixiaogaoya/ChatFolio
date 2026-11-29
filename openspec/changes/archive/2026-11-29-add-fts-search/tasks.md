# 任务清单：add-fts-search

## 1. OpenSpec 规范审查与索引同步

- [x] 1.1 复核 `openspec/changes/add-fts-search/{.openspec.yaml,proposal.md,design.md,tasks.md}` 及 `specs/message-db/spec.md`（不设 `skip_specs: true`，delta spec 不含 `## Purpose`），运行 `npx --yes @fission-ai/openspec validate add-fts-search --strict --no-interactive` 确认 0 错误
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `add-fts-search` 的状态与链接，并通过全量 OpenSpec 严格校验

## 2. `crates/core-db` 全文检索模块、上下文窗口查询与单元测试

- [x] 2.1 新增 `crates/core-db/src/fts.rs`（并在 `lib.rs` 导出）：实现 `<workspace_dir>/accounts/<account_id>/fts.db` 物理隔离建库（仅对 `fts.db` 开启 `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`）、`fts_meta` / `fts_docs(..., UNIQUE(shard, local_id))` / `fts_messages USING fts5(tokens, sender_tokens, tokenize = 'unicode61 remove_diacritics 0')` 共享 `rowid` 表结构，保持 `db/` 与微信 `xwechat_files` 严格只读
- [x] 2.2 实现 `tokenize_for_fts`（CJK 与东亚表意/假名/谚文单字拆分、连续字母数字转小写保持原词、标点空白分隔）、`build_fts_match_query`（防 FTS5 注入剥离特殊字符、单 ASCII>=2 前缀 `"tok"*`、单字符/CJK 精确 `"tok"`、多 token 片段短语 `"t1 t2 ..."`）、`extract_searchable_text`（严禁纳入 `ParsedContent::Image.aes_key` 或密钥/原始 XML 敏感属性）与 `SnippetSegment { text, highlighted }` 安全高亮分段
- [x] 2.3 实现消费 `AccountDb::read_messages_after_cursor` 的游标增量追加与断点续建（按 `(shard_file::table)` 水位分批事务幂等写入，整批无文本媒体消息也推进 `cursor_json` 与 `scanned_message_count`，支持 `&AtomicBool` 协作式取消），以及同目录排他 `.tmp.db` + `PRAGMA quick_check` + 清理旧 `-wal`/`-shm` + 原子 `rename` 全量重建
- [x] 2.4 在 `AccountDb` 新增 `get_session_messages_around` 返回锚点前后上下文窗口与双向游标；基于 `memotrace_core_db::synthetic` 补全全部单元测试（短词/混合词/防注入、`aes_key` 零泄漏、纯媒体批游标推进、取消断点续建、`.tmp.db` 原子重建与异常回退、跨分片锚点窗口），通过 `cargo test -p memotrace-core-db`

## 3. `crates/cli` `fts` 子命令

- [x] 3.1 新增 `crates/cli/src/cmd_fts.rs` 并在 `crates/cli/src/main.rs` 注册 `memotrace-cli fts <build|search|status|demo>` 子命令；验证 `cargo run -p memotrace-cli -- fts demo` 与 `cargo test -p memotrace-cli` 通过

## 4. Tauri v2 `FtsState`、并发协同与 5 个 IPC 命令（`src-tauri/`）

- [x] 4.1 扩展 `src-tauri/src/error.rs`（新增 `FTS_INDEX_BUSY` 等脱敏错误码）；新增 `src-tauri/src/fts.rs` 实现 `FtsState`（与 `ViewerState` 双向协同，通过 `ACCOUNT_BUSY` / `FTS_INDEX_BUSY` 防止解密、切账号、并发同步与重建 `rename` 期间 Windows 句柄锁冲突）与 5 个业务逻辑：`get_fts_status`、`sync_fts_index`、`cancel_fts_index`、`search_fts_messages`、`get_session_messages_around`（复用 `ViewerMessageDto` 剥离 `aes_key`）
- [x] 4.2 在 `src-tauri/src/commands.rs`、`src-tauri/src/lib.rs` 与 `src-tauri/src/setup.rs` 注册上述 5 个 `spawn_blocking` 命令、托管 `FtsState`，并在 `run_initial_decrypt` 与 `switch_active_account` 接入 `FtsState` 并发/句柄释放协同
- [x] 4.3 在 `src-tauri` 补全集成单元测试（覆盖 `FTS_INDEX_BUSY` 重入阻止、`ACCOUNT_BUSY` 协同、增量同步/取消续建/全量原子替换无锁冲突、搜索结果与 `get_session_messages_around` 零 `aes_key` 泄漏断言），通过 `cargo test -p memotrace-app`

## 5. React 全文检索工作台、聊天锚点跳转与浏览器预览（`src/`）

- [x] 5.1 扩展 `src/lib/tauri.ts` 与浏览器合成演示数据（1:1 对齐 5 个命令 DTO，并在 `!isDesktopHost()` 提供仅含 `wxid_synthetic_*` 的合成检索、筛选与锚点上下文演示数据），通过 `npm run typecheck`
- [x] 5.2 新增 `src/components/search/FtsSearchWorkspace.tsx`，实现索引状态条、增量同步/全量重建/取消操作、短词检索、多维筛选（会话/发送者/消息类型/时间区间）、基于 `snippet_segments` 的零 `dangerouslySetInnerHTML` 安全高亮及跳转入口
- [x] 5.3 扩展 `src/App.tsx`（将 `search` 迁入 `PRIMARY_NAV` 并传递跨页跳转锚点）、`ChatViewerWorkspace.tsx` 与 `MessageStreamPane.tsx`（支持 `get_session_messages_around` 锚点定位高亮、历史模式向下加载及一键“回到最新”），通过 `npm run build`

## 6. 本地门禁校验与真机人工验收

- [x] 6.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [ ] 6.2 在 Windows 桌面窗口实测全文检索与聊天跳转（需真机人工验收）：启动桌面窗口验证索引增量同步/取消续建/全量重建、1–2 字中文短词与英数前缀检索、多维筛选、安全高亮呈现、点击搜索结果跳转聊天定位目标消息及“回到最新”吸底恢复，并确认全程无 Windows 文件句柄锁报错或真实源目录写入

## Workflow follow-up

- 验收通过并完成第 6 节检查（真机未实测项按项目留痕规范如实保留未勾选状态）后，执行 `npx --yes @fission-ai/openspec archive add-fts-search` 归档并合入主规范。
