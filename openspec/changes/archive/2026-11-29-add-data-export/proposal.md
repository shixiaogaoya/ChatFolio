# 提案：Markdown 归档与增量游标 JSON 导出（add-data-export）

## Why

M3 首切片 `add-html-export` 已交付纯 `file://` 按月 JSONP 分片 HTML 离线归档能力，但面向笔记沉淀（如 Obsidian / Git 版本化阅读）的轻量可读归档，以及面向自动化备份、二次分析与续导的场景，仍缺少 **Markdown 离线归档** 与 **支持确定性增量续导的结构化 JSON 导出**。若增量导出仅依赖粗糙的秒级时间戳 `>` 比较，同一秒内产生的多条消息或跨分片消息在两轮续导之间会出现漏导或重复；若未对 Markdown 特殊字符与 `aes_key`/XML 敏感字段做严格转义与剥离，也会破坏文档结构并带来隐私风险。本切片在 `crates/core-export`、`crates/cli`、`src-tauri` 与前端 `ExportWorkspace` 中补齐这两种离线导出能力。

## What Changes

- **`crates/core-export` Markdown 离线归档引擎（`crates/core-export/src/markdown.rs`）**：
  - 新增 `export_accounts_markdown`（配套请求/报告模型 `MarkdownExportRequest`、`MarkdownExportReport`），支持单账号 / 多选账号 / 全账号、可选 `session_ids` 会话筛选、`start_timestamp`/`end_timestamp` 时间区间过滤、协作式取消（`&AtomicBool`）与进度回调（`&dyn Fn(&ExportProgress)`）。
  - 支持 `MediaExportOptions` 媒体携带开关：开启媒体时复用 `ExportAssetStore` 按内容 `SHA-256` 跨账号去重写入 `<out>/assets/<sha256>.<ext>`，并在会话 Markdown 中输出干净相对路径引用（如 `![图片](../../assets/<sha256>.<ext>)` 或附件链接）；关闭开关或纯文本模式跳过媒体解码与写入；当源媒体缺失或 `WxAM` 缺少可用 `ffmpeg` 时诚实标注降级/缺失原因（绝不联网）。
  - 生成 `<out>/README.md` 总览索引（账号/会话导航与统计摘要）与 `<out>/accounts/<safe_acc>/<safe_session>.md`：按东八区日期 `YYYY-MM-DD` 二级标题分组，覆盖全部 16 种 `MessageKind`，`MergedForward` 采用缩进嵌套列表展开，严格对标题/链接/表格/正文的 Markdown 特殊字符进行安全转义，通过 `sanitize_rich_message` 彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性，并复用 `validate_export_output_dir` 禁止写入源目录或工作区 `db/`。
- **`crates/core-export` 带 `next_since` 增量游标的结构化 JSON 导出引擎（`crates/core-export/src/json_export.rs`）**：
  - 新增 `export_accounts_json`（配套 `JsonExportRequest`、`JsonExportReport`、`ExportCursorFile`、`SessionExportWatermark`），支持单/多/全账号、会话筛选、时间区间、`MediaExportOptions`（复用 `ExportAssetStore`）、协作式取消与进度回调。
  - 实现确定性增量游标契约 `ExportCursorFile`：持久化 `schema_version = 1`、`generated_at_unix`、`global_next_since: Option<i64>` 以及按账号+会话记录的水位 `{ last_timestamp, last_local_id, last_shard, exported_count }`；传入已有游标文件（`cursor_path`）或显式 `since_timestamp` 时，严格按 `(msg.timestamp > ts) || (msg.timestamp == ts && (msg.local_id, msg.shard) > (last_local_id, last_shard))` 导出增量新消息，保障同秒多消息两轮续导不重不漏。
  - 输出 `<out>/manifest.json`、`<out>/accounts/<safe_acc>/<safe_session>.json` 与原子落盘的新游标文件（`<out>/cursor.json` 或指定 `cursor_out_path`），彻底剥离 `aes_key` 与 `Quote` XML 敏感字段；即使本轮新增 0 条消息也不破坏原有游标水位。
  - 完整保留既有 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 向后兼容性。
- **`crates/cli` 命令行导出与端到端合成演示**：
  - 扩展 `crates/cli/src/cmd_export.rs`：新增 `memotrace-cli export markdown ...`、`memotrace-cli export json [--cursor <file>] [--cursor-out <file>] ...` 与 `memotrace-cli export demo`（基于 `wxid_synthetic_*` 合成账号端到端验证 HTML + Markdown + 两轮增量游标 JSON）。
- **`src-tauri/` 桌面端增量导出 IPC 与安全协同**：
  - 在 `src-tauri/src/export.rs`、`commands.rs`、`lib.rs` 新增 2 个 `spawn_blocking` 命令 `run_markdown_export` 与 `run_json_export`，复用 `ExportState` 排他运行与协作取消、`ViewerState::acquire_read_guard` 防并发冲突，推送 `"export:progress"` 事件，校验游标与输出路径安全，并在单账号导出结束后立即释放守卫与擦除密钥。
- **`src/` 前端工作台激活与演示数据同步**：
  - 在 `src/components/export/ExportWorkspace.tsx` 正式激活顶部「Markdown 归档」与「增量游标 JSON」两个 Tab（移除规划中锁定状态），JSON Tab 支持输入/选择上次 `cursor.json` 路径或起始时间戳 `since` 并在完成后展示新生成的 `next_since` 与游标文件路径；同步更新 `src/lib/tauri.ts` 与 `src/lib/syntheticExportDemo.ts`。
- **明确不做的边界**：
  - 不包含 M4 构建期下载并校验 LGPL `ffmpeg` sidecar（`add-ffmpeg-ci`）、签名自动更新（`add-auto-updater`）或 NSIS / Portable ZIP 安装包分发（`add-release-bundle`）。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 exporter 能力域内增量扩展 -->

### Modified Capabilities

- `exporter`: 扩展 Markdown 离线归档导出（总览索引与按日期分组文档、16 种消息排版与安全转义、相对路径去重媒体引用、敏感字段剥离）、确定性 `(timestamp, local_id, shard)` 增量游标 JSON 导出（`ExportCursorFile`、同秒多消息两轮续导不重不漏、0 新增水位保真）、CLI `markdown/json/demo` 子命令、桌面端 `run_markdown_export`/`run_json_export` 及前端双 Tab 工作台契约。

## Impact

- **核心层（`crates/core-export`、`crates/cli`）**：
  - `crates/core-export`：新增 `src/markdown.rs` 与 `src/json_export.rs`，在 `src/model.rs` 与 `src/lib.rs` 补充导出请求/报告/游标公开类型与函数，保持既有公有 API 与零网络依赖不变。
  - `crates/cli`：扩展 `src/cmd_export.rs`，新增 `markdown`、`json`、`demo` 子命令及端到端测试。
- **桌面宿主（`src-tauri/`）**：更新 `src/export.rs`、`src/commands.rs`、`src/lib.rs`，注册 `run_markdown_export` 与 `run_json_export`（含输出与游标路径安全校验）及单元测试。
- **前端（`src/`）**：更新 `src/lib/tauri.ts`、`src/lib/syntheticExportDemo.ts` 与 `src/components/export/ExportWorkspace.tsx`，激活双格式 Tab 与游标续导表单/反馈。
- **文档与门禁**：实施验收后同步更新 `openspec/README.md` 与根 `README.md`，并通过 OpenSpec 严格校验、红线审计及全量单测。
