# 设计：Markdown 归档与增量游标 JSON 导出（add-data-export）

## 上下文与约束

- 承接 `add-html-export` 已建立的 `ExportAccountSource`、`ExportAssetStore`、`AccountMediaResolver`、`MediaExportOptions`、`sanitize_rich_message`、`sanitize_account_key`、`session_hash_for`、`validate_export_output_dir` 以及 `src-tauri` 中的 `ExportState` 与 `ViewerState::acquire_read_guard`。
- 严格遵守 `AGENTS.md` 五条红线与根 `Cargo.toml` 编译门禁（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-export` 与 `crates/cli` 严格零网络依赖，绝不发起任何外部请求或访问微信 CDN。
  2. 微信 `xwechat_files` 源目录与工作区 `accounts/<id>/db` 在导出全过程保持严格只读。
  3. 桌面端导出全程在 `tauri::async_runtime::spawn_blocking` 中运行，复用 `ExportState` 排他运行且单账号结束后立即释放读守卫并 `drop` 擦除导出密钥。

## 模块边界与数据流

### 1. Markdown 离线归档引擎（`crates/core-export/src/markdown.rs`）

- **导出目录布局**：
  ```text
  <output_dir>/
  ├── README.md                                  # 总览索引：筛选条件、脱敏统计、账号与会话导航链接
  ├── assets/
  │   └── <sha256>.<ext>                         # 跨账号/跨会话 SHA-256 去重媒体文件（开启媒体时写入）
  └── accounts/
      └── <safe_acc>/
          └── <safe_session>.md                  # 单会话按 YYYY-MM-DD 二级标题分组的 Markdown 归档
  ```
- **安全路径映射**：
  - `<safe_acc>`：复用 `sanitize_account_key` 生成跨平台安全且防大小写冲突的目录段。
  - `<safe_session>`：对 `session_id` 清洗安全 ASCII 前缀并附加 `session_hash_for` 固定短哈希与去重后缀，规避 `@chatroom`、路径穿越符、超长路径及 Windows 保留文件名冲突。
- **日期分组、全 16 种消息排版与安全转义**：
  - 消息按 `(timestamp, local_id, shard)` 升序读取并按东八区（UTC+8）自然日分组为 `## YYYY-MM-DD` 二级标题（异常时间戳归入 `## unknown-date`）。
  - 经 `sanitize_rich_message` 剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性后，统一排版全部 16 种 `MessageKind`：
    - `Text` / `System` / `Quote` / `Link` / `File` / `RedPacket` / `Transfer` / `Call` / `Location` / `MiniProgram` / `Unknown` 输出清晰可读的 Markdown 段落、引用块或紧凑结构化列表。
    - `MergedForward` 通过缩进嵌套列表（逐层增加缩进）完整展开多级转发记录与深度截断标记。
    - `Image` / `Emoji` / `Voice` / `Video` 在启用对应媒体开关并产出 `assets/<sha256>.<ext>` 时，生成从 `accounts/<safe_acc>/<safe_session>.md` 指向全局资产的干净相对路径（`![图片](../../assets/<sha256>.<ext>)`、`[语音 WAV](../../assets/<sha256>.wav)` 或缩略图引用）；关闭媒体开关或纯文本模式跳过资产写入并标注已跳过；本地缺失或无 `ffmpeg` 的 `WxAM` 诚实标注本地降级原因或引用降级缩略图。
  - **Markdown 安全转义**：对用户不可信内容（发送者昵称、会话标题、消息正文、文件名、卡片字段、链接文本与 URL）转义 `#`、`*`、`_`、`` ` ``、`[`、`]`、`(`、`)`、`<`、`>`、`|`、`\` 与换行控制符，防止标题层级破坏、表格列错位或内联 HTML/脚本注入；链接 URL 仅在校验为 `http://` 或 `https://` 后渲染为标准 Markdown 链接，非安全协议仅作转义纯文本输出。
- **原子落盘与取消**：会话文件与 `README.md` 均通过同目录 `.tmp` 原子写入重命名落盘；在账号、会话与分页边界检查取消令牌（`Option<&AtomicBool>`），取消时不写入完成态 `README.md` 并返回 `cancelled: true` 与已统计字段。

### 2. 带 `next_since` 增量游标的结构化 JSON 导出引擎（`crates/core-export/src/json_export.rs`）

- **导出目录布局**：
  ```text
  <output_dir>/
  ├── manifest.json                              # 导出元信息、筛选参数、汇总统计与账号/会话清单
  ├── cursor.json                                # 默认增量游标落盘路径（也可由 cursor_out_path 指定）
  ├── assets/
  │   └── <sha256>.<ext>                         # 跨账号/跨会话去重媒体文件（开启媒体时写入）
  └── accounts/
      └── <safe_acc>/
          └── <safe_session>.json                # 单会话结构化脱敏 JSON（账号/会话元信息 + 消息数组 + 局部水位）
  ```
- **确定性增量游标契约（`ExportCursorFile`）**：
  - 持久化结构：
    - `schema_version: u32`（固定为 `1`）
    - `generated_at_unix: u64`
    - `global_next_since: Option<i64>`（全部已记录会话水位的最大时间戳）
    - `accounts: BTreeMap<String, AccountCursorEntry>`（按 `account_id` → `session_id` 存储 `SessionExportWatermark { last_timestamp: i64, last_local_id: i64, last_shard: String, exported_count: u64 }`）
  - **两轮续导不重不漏策略**：
    - 当输入指定已有游标文件（`cursor_path`）且某账号+会话存在既有水位 `(ts, last_local_id, last_shard)` 时，查询该会话时间线并严格仅保留满足以下全序条件的新增消息：
      `(msg.timestamp > ts) || (msg.timestamp == ts && (msg.local_id, msg.shard.as_str()) > (last_local_id, last_shard.as_str()))`
    - 导出过程中按 `(timestamp, local_id, shard)` 升序写出至 `<safe_session>.json`，并将该会话最终写入的最后一条消息三元组更新为新水位，`exported_count` 在既有累计基础上增加本轮导出条数。
    - 当会话尚无既有水位且传入了显式 `since_timestamp`（或 `start_timestamp`）时，仅导出 `msg.timestamp >= since_timestamp` 的消息并初始化水位；若同时传入 `end_timestamp`，新水位仅推进至实际导出的最高消息。
    - **零新增保真与取消安全**：若某已有会话本轮新增 0 条消息，或本轮因 `session_ids`/`accounts` 筛选未覆盖某些历史会话，输出的新游标文件完整保留其原有水位与累计计数不被清空；若导出在完成前被协作取消，不覆写目标游标文件，避免游标超前造成后续漏导。
  - **脱敏与向后兼容**：所有消息经过 `sanitize_rich_message` 构造 `ExportMessageRecord`，彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性；保留 `crates/core-export/src/lib.rs` 中既有 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 编译与行为兼容。

### 3. `crates/cli` 命令行扩展（`crates/cli/src/cmd_export.rs`）

- 在 `memotrace-cli export` 下新增三个子命令：
  - `memotrace-cli export markdown --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media] [--ffmpeg <path>] [--source-dir <dir>]`
  - `memotrace-cli export json --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--cursor <file>] [--cursor-out <file>] [--no-media] [--ffmpeg <path>] [--source-dir <dir>]`
  - `memotrace-cli export demo --out <dir> [--no-media]`：使用 `memotrace_core_db::synthetic::generate_synthetic_account` 构建包含同秒多条消息与多媒体样本的合成账号，端到端依次执行 HTML 归档、Markdown 归档与两轮增量游标 JSON 续导（首轮写入 `<out>/json-round1` 并产出 `cursor.json`，次轮模拟同秒新消息增量并通过 `--cursor` 续导至 `<out>/json-round2` 校验不重不漏），命令行仅输出脱敏路径与统计汇总。

### 4. Tauri 桌面导出 IPC 与路径/锁协同（`src-tauri/`）

- 在 `src-tauri/src/export.rs`、`commands.rs` 与 `lib.rs` 中新增 2 个 `spawn_blocking` 命令（与既有 `list_exportable_accounts`、`list_export_account_sessions`、`run_html_export`、`cancel_export` 并列）：

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `run_markdown_export` | `input: RunMarkdownExportInput` | `Result<MarkdownExportReportDto, AppError>` | 复用 `ExportState` 互斥与 `ViewerState::acquire_read_guard`，校验输出路径安全并执行 Markdown 归档导出，推送 `"export:progress"`，单账号完成后立即 `drop` 擦除密钥 |
| `run_json_export` | `input: RunJsonExportInput` | `Result<JsonExportReportDto, AppError>` | 复用 `ExportState` 互斥与 `ViewerState::acquire_read_guard`，校验输出路径与输入/输出游标路径安全后执行增量游标 JSON 导出，推送 `"export:progress"` 并返回 `next_since` 与新游标路径 |

- **游标路径安全校验**：对 `cursor_path` 与 `cursor_out_path` 进行规范化校验，严禁落入受保护的微信源目录或工作区 `accounts/<id>/db` 目录；当用户显式指定了不存在的 `cursor_path` 时返回明确的 `INVALID_ARGUMENT` 错误提示而非静默回退全量导出，防止误填路径引发意外全量重写。

### 5. React 导出工作台与合成演示更新（`src/`）

- **激活双格式 Tab（`src/components/export/ExportWorkspace.tsx`）**：
  - 将顶部 `FORMAT_TABS` 中的 `markdown`（「Markdown 归档」）与 `json`（「增量游标 JSON」）改为可用状态，移除锁定提示。
  - 三个 Tab 共用账号多选、单账号会话多选、时间范围、媒体开关与输出目录选择。
  - `json` Tab 新增增量游标面板：支持手动输入上次 `cursor.json` 路径（或选定目录后自动填充 `<dir>/cursor.json`、一键回填最近一次导出产出的 `cursor_path`）、自定义输出游标路径（留空默认 `<out>/cursor.json`）以及起始时间戳 `since` 输入；导出完成后在结果卡展示 `next_since`、新生成 `cursor.json` 路径与各会话累计导出计数。
- **类型绑定与合成演示（`src/lib/tauri.ts`、`src/lib/syntheticExportDemo.ts`）**：
  - 补充 `RunMarkdownExportInput`、`MarkdownExportReportDto`、`RunJsonExportInput`、`JsonExportReportDto` 与 `runMarkdownExport` / `runJsonExport`。
  - 更新 `syntheticExportDemo.ts`，在 `!isDesktopHost()` 模式下仅使用 `wxid_synthetic_*` 合成样本提供 Markdown 归档及两轮增量游标 JSON 续导的完整交互演示。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 增量游标唯一续导判定键 | **三元组全序 `(timestamp, local_id, shard)`** | **仅用 `since_timestamp` 单标量过滤**：同一秒内多条消息或跨分片库消息在秒级比较下要么重导要么漏导 |
| Markdown 媒体资源组织方式 | **复用全局 `<out>/assets/<sha256>.<ext>` + 相对路径 `../../assets/...`** | **在每个会话子目录旁复制独立媒体副本**：会导致多会话/多账号重复存储大量头像与转发图片 |
| 游标文件并发与取消语义 | **导出成功后再原子写入新游标，0 新增保留旧水位** | **每处理一条消息覆写游标或空导出覆盖为空表**：中途取消或空轮次会导致水位超前漏导或丢失既有进度 |
| 桌面端游标路径选择交互 | **复用 `pickDirectory` 辅助填充 + 文本输入 + 上次路径一键回填** | **为单文件额外新增 IPC 命令**：本切片契约明确新增 `run_markdown_export` 与 `run_json_export` 两个命令，保持最小 IPC 增量面 |

## 风险与权衡

- **[风险] 不同分片表同一秒出现相同 `local_id` 导致顺序不确定** → **缓解**：游标水位同时持久化 `last_shard` 并采用 `(timestamp, local_id, shard)` 字典序全序比较与排序，即使跨分片同秒同 `local_id` 也可稳定续导。
- **[风险] 微信消息文本含未闭合 Markdown 语法（如反引号、表格竖线、方括号或 `javascript:` 伪链接）** → **缓解**：对所有用户输入字段实施统一 Markdown 转义并在链接渲染前强校验 `http://` / `https://` 协议白名单，确保渲染安全。
- **[风险] 用户误将已有 `cursor.json` 指定到微信源目录或输出目录误指向工作区 `db/`** → **缓解**：`core-export` 与 `src-tauri` 双层对 `output_dir`、`cursor_path` 与 `cursor_out_path` 执行规范化重叠校验，命中受保护目录立即拒绝且不读写磁盘。
