# Spec: Markdown 归档与增量游标 JSON 导出（exporter）

## ADDED Requirements

### Requirement: Markdown 离线归档目录结构、日期分组、全消息排版与安全转义
导出引擎必须（MUST）提供 `export_accounts_markdown`，生成 `<output_dir>/README.md` 总览索引及 `<output_dir>/accounts/<safe_acc>/<safe_session>.md` 会话归档，按东八区（UTC+8）自然日 `## YYYY-MM-DD` 二级标题升序分组并覆盖全部 16 种 `MessageKind`（其中 `MergedForward` 缩进嵌套列表展开）；序列化前必须（MUST）剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性，对 Markdown 特殊字符严格转义并仅允许 `http://`/`https://` 链接。

#### Scenario: 导出含 16 种消息类型、嵌套转发与特殊字符的 Markdown 归档
- **WHEN** 调用 `export_accounts_markdown` 导出包含全部 16 种 `MessageKind`、多层 `MergedForward`、Markdown 注入字符（如 `#`、`|`、`[x](javascript:alert(1))`）、`aes_key` 与 `Quote` 原始 XML 的多账号会话
- **THEN** 目标目录产出 `<output_dir>/README.md` 与各 `<output_dir>/accounts/<safe_acc>/<safe_session>.md`，消息按 `## YYYY-MM-DD` 升序分组，`MergedForward` 缩进递归展开，所有 Markdown 特殊字符完成安全转义且产物中不包含任何 `aes_key` 或原始 XML 敏感节点

### Requirement: Markdown 媒体开关、相对路径去重引用与诚实降级
`export_accounts_markdown` 必须（MUST）支持 `MediaExportOptions` 媒体开关；启用媒体时必须（MUST）复用 `ExportAssetStore` 按内容 `SHA-256` 跨账号去重写入 `<output_dir>/assets/<sha256>.<ext>` 并输出干净相对路径引用（`![图片](../../assets/<sha256>.<ext>)` 或附件链接）；纯文本模式必须（MUST）跳过资产写入，缺失媒体或无 `ffmpeg` 的 `WxAM` 必须（MUST）诚实标注本地降级原因，绝不联网。

#### Scenario: Markdown 导出按开关写入去重媒体相对链接或在缺失时诚实降级
- **WHEN** 分别在启用媒体与关闭媒体（纯文本）模式下执行 `export_accounts_markdown`，且会话包含多账号重复图片及缺失源文件或无 `ffmpeg` 的 `WxAM` 图片
- **THEN** 启用媒体时 `<output_dir>/assets/` 对相同内容仅写入一份并在会话 `.md` 中引用 `../../assets/<sha256>.<ext>`，缺失或受限 `WxAM` 诚实标注降级原因或回退缩略图；纯文本模式不向 `assets/` 写入任何媒体文件

### Requirement: 结构化 JSON 导出布局、媒体携带与敏感字段剥离
导出引擎必须（MUST）提供 `export_accounts_json`，输出 `<output_dir>/manifest.json`、`<output_dir>/accounts/<safe_acc>/<safe_session>.json` 与原子落盘的新游标文件（默认 `<output_dir>/cursor.json` 或指定 `cursor_out_path`）；导出必须（MUST）支持 `MediaExportOptions`（复用 `ExportAssetStore` 去重写入 `assets/`）并彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性。

#### Scenario: 导出剥离敏感字段的离线 JSON 清单、会话文件与去重媒体
- **WHEN** 调用 `export_accounts_json` 导出包含图片 `aes_key`、原始 `Quote` XML 与共享媒体的会话
- **THEN** 输出目录生成合法的 `manifest.json`、`accounts/<safe_acc>/<safe_session>.json`、去重 `assets/` 资产与原子写入的新游标文件，所有 JSON 文件中均不含 `aes_key` 或原始 XML 敏感字段

### Requirement: ExportCursorFile 确定性增量游标与同秒多消息不重不漏
`ExportCursorFile` 必须（MUST）持久化 `schema_version = 1`、`generated_at_unix`、`global_next_since: Option<i64>` 与按账号和会话记录的水位 `{ last_timestamp, last_local_id, last_shard, exported_count }`；传入已有 `cursor_path` 且存在既有水位 `(ts, last_local_id, last_shard)` 时，必须（MUST）仅导出 `(msg.timestamp > ts) || (msg.timestamp == ts && (msg.local_id, msg.shard) > (last_local_id, last_shard))` 的新消息，且新增 0 条消息时完整保留原有水位。

#### Scenario: 同一秒内多条消息执行两轮增量游标 JSON 续导且不重不漏
- **WHEN** 第一轮通过 `export_accounts_json` 导出包含同秒多条消息（`T = 1764320000`，不同 `local_id` 或 `shard`）的会话并生成 `cursor.json`，随后在相同秒 `T = 1764320000` 及更大时间戳追加新消息并传入第一轮 `cursor.json` 执行第二轮导出，最后在无新消息时执行第三轮空续导
- **THEN** 第二轮导出严格跳过第一轮已导出消息并完整导出同秒内新增与后续新消息（零重复、零遗漏）且推进游标水位；第三轮新增 0 条消息时产出的新游标完整保留第二轮各会话水位与累计计数

### Requirement: 多维筛选、输出与游标路径安全校验、协作取消与 API 兼容
`export_accounts_markdown` 与 `export_accounts_json` 必须（MUST）支持单/多/全账号、会话与时间区间筛选、协作式取消（`Option<&AtomicBool>`）与进度回调；执行前必须（MUST）校验 `<output_dir>` 与游标路径不得与 `xwechat_files` 或工作区 `accounts/<id>/db` 重叠；取消时必须（MUST）不覆写既有游标文件，并保持 `ExportFormat`、`ExportCursor`、`ExportSummary` 与 `summarize_single_record` 向后兼容。

#### Scenario: 拒绝重叠输出或游标路径并在取消时保护既有游标不被破坏
- **WHEN** 将 `output_dir` 或 `cursor_out_path` 指向受保护的 `xwechat_files` 或 `accounts/<id>/db` 目录，或在增量导出期间触发取消令牌
- **THEN** 路径冲突请求立即被拒绝且不修改磁盘；导出取消时返回 `cancelled = true` 并不覆盖已有 `cursor.json` 水位

### Requirement: memotrace-cli Markdown、游标 JSON 与端到端 Demo 子命令
`crates/cli` 必须（MUST）在 `export` 子命令下新增 `markdown`、`json`（支持 `--cursor <file>` 与 `--cursor-out <file>`）与 `demo` 子命令；`markdown` 与 `json` 必须（MUST）严格只读工作区并输出脱敏统计摘要；`memotrace-cli export demo` 必须（MUST）使用 `wxid_synthetic_*` 合成账号端到端验证 HTML、Markdown 与两轮增量游标 JSON 续导。

#### Scenario: 通过 CLI 执行 Markdown、两轮游标 JSON 及全链路 Demo 导出
- **WHEN** 运行 `memotrace-cli export markdown --workspace <dir> --account all --out <md_out>`、`memotrace-cli export json --workspace <dir> --account <id> --out <json_out> --cursor <prev_cursor> --cursor-out <next_cursor>` 或 `memotrace-cli export demo --out <demo_out>`
- **THEN** 各命令分别生成合法的 Markdown 归档、推进并输出新 `next_since` 游标 JSON 或完成 HTML + Markdown + 两轮增量 JSON 全链路合成验证，且不写入工作区或真实微信目录

### Requirement: 桌面端 run_markdown_export 与 run_json_export IPC 命令及锁协同
桌面宿主 `src-tauri` 必须（MUST）新增并注册 2 个 `spawn_blocking` 命令 `run_markdown_export` 与 `run_json_export`，复用 `ExportState` 互斥防重入、`ViewerState::acquire_read_guard` 防并发冲突、推送 `"export:progress"` 事件、校验输出与游标路径安全，并在单账号结束时立即 `drop` 擦除密钥；显式传入不存在的 `cursor_path` 时必须（MUST）明确返回错误而非静默回退全量。

#### Scenario: 桌面端执行 run_markdown_export 与 run_json_export 并校验互斥、锁守卫与游标错误
- **WHEN** 前端或测试调用 `run_markdown_export` 或 `run_json_export`（含有效/不存在的 `cursor_path`、与工作区 `db/` 重叠的输出路径或并发导出重入）
- **THEN** 合法请求在 `ExportState` 排他保护与 `ViewerState::acquire_read_guard` 下执行并推送 `"export:progress"`，单账号结束后立即擦除密钥；并发重入、重叠路径或缺失 `cursor_path` 均被明确拦截并返回结构化 `AppError`

### Requirement: 前端 ExportWorkspace 激活 Markdown 与增量游标 JSON 工作流
前端 `ExportWorkspace.tsx` 必须（MUST）激活「Markdown 归档」与「增量游标 JSON」两个 Tab（移除锁定状态），联动 `runMarkdownExport` / `runJsonExport` 与 `"export:progress"` 事件；JSON Tab 必须（MUST）支持输入/选择上次 `cursor.json` 路径或 `since` 时间戳并展示新生成的 `next_since` 与游标文件路径；`!isDesktopHost()` 时必须（MUST）更新 `syntheticExportDemo.ts` 仅用 `wxid_synthetic_*` 提供演示。

#### Scenario: 在 ExportWorkspace 切换 Markdown 与增量游标 JSON Tab 完成导出或离线演示
- **WHEN** 用户在 `ExportWorkspace` 切换到「Markdown 归档」或「增量游标 JSON」Tab，在 JSON Tab 填写或选择 `cursor.json` 路径或 `since` 时间戳并触发导出（桌面端或纯浏览器合成演示模式）
- **THEN** 两个 Tab 均可正常交互执行导出并实时展示进度，Markdown 导出展示索引与去重资源统计，JSON 导出展示新生成的 `next_since` 与游标文件路径；纯浏览器环境下仅使用 `wxid_synthetic_*` 合成账号模拟两轮续导状态
