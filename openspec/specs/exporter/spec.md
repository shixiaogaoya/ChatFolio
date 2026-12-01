# exporter Specification

## Purpose

定义基于已解密账号数据与本地媒体缓存的离线归档导出边界，支持纯 `file://` 协议按月 JSONP 分片 HTML 归档、跨账号 `ExportAssetStore` 内容哈希去重、全 16 种消息类型脱敏渲染以及单/多/全账号与时间区间筛选和并发安全校验，全程零网络请求且严格保持微信源目录与明文库只读。

## Requirements

### Requirement: 纯 file:// 协议按月 JSONP 分片 HTML 架构与零外部依赖
导出引擎必须（MUST）生成完全离线自包含的 HTML 归档目录（零 HTTP/localhost 服务依赖、零外部 CDN/脚本/字体/样式表请求），兼容 Chrome、Edge 与 Firefox 的 `file://` 双击直开模式；`<output_dir>/index.html` 必须（MUST）初始加载 `data/manifest.js`（调用 `window.__CHATFOLIO_REGISTER_MANIFEST__`），并在切换账号、会话或自然月（`YYYY-MM`）时动态插入 `<script src="data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js">`（调用 `window.__CHATFOLIO_REGISTER_CHUNK__`）按需注册分片消息数据，其中 `<safe_acc>` 与 `<session_hash>` 必须（MUST）为安全无非法字符的路径片段。

#### Scenario: 双击 file:// index.html 按账号、会话与月份动态加载 JSONP 分片
- **WHEN** 用户在不启动任何本地 HTTP 服务器的环境下，使用 Chrome/Edge/Firefox 通过 `file://` 协议打开导出的 `<output_dir>/index.html` 并切换账号、会话与自然月
- **THEN** 页面首先加载 `data/manifest.js` 注册账号与会话月度索引，切换目标时动态插入对应 `data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js` 经 `window.__CHATFOLIO_REGISTER_CHUNK__` 完成渲染，全程无任何网络或外部 CDN 请求

### Requirement: JSONP 注入防护、安全 DOM 渲染与敏感字段剥离
导出引擎在生成 `manifest.js` 与各 `<YYYY-MM>.js` JSONP 脚本时必须（MUST）严格转义 `</` 为 `<\/`、`<!--` 为 `<\!--` 以及 `\u2028` / `\u2029` 分隔符以防止 `<script>` 闭合与语法破坏；静态模板内建原生 JavaScript 必须（MUST）全程使用 `textContent` 与受控安全 DOM API 渲染所有消息、联系人、文件名与卡片字段，严禁使用 `innerHTML` 拼接用户消息内容；消息序列化前必须（MUST）彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性。

#### Scenario: 包含闭合脚本标签、特殊分隔符与 aes_key 的消息安全导出并渲染
- **WHEN** 导出消息中包含 `</script><img onerror=alert(1)>`、`<!--`、`\u2028`/`\u2029`、带 `aes_key` 的图片记录或含原始 XML 敏感节点的 `Quote` 消息
- **THEN** 生成的 JSONP `.js` 分片对 `</`、`<!--` 与 `\u2028`/`\u2029` 完成转义且不包含任何 `aes_key` 或原始 XML 敏感属性，模板 JS 全程通过 `textContent` 与安全 DOM 节点展示纯文本内容而不触发脚本执行

### Requirement: 全 16 种消息类型渲染与离线交互能力
导出后的静态 HTML 浏览页必须（MUST）完整覆盖并正确渲染全部 16 种 `MessageKind`（`Text`、`System`、`Quote`、`Link`、`Image`、`Emoji`、`Voice`、`Video`、`File`、`MergedForward`、`RedPacket`、`Transfer`、`Call`、`Location`、`MiniProgram`、`Unknown(i32)`），并提供本地搜索、合并转发（`MergedForward`）递归弹窗展开、图片灯箱预览、语音 `<audio controls>` 播放以及深浅主题切换能力。

#### Scenario: 在导出的离线 HTML 中交互浏览 16 种消息、合并转发弹窗与多媒体控件
- **WHEN** 导出包含全部 16 种 `MessageKind`、嵌套 `MergedForward`、解码图片与 WAV 语音的会话并在浏览器中打开 `index.html`
- **THEN** 各类消息与卡片均正确呈现，用户可执行本地搜索、打开图片灯箱、点击 `MergedForward` 在弹窗中递归展开多层嵌套转发条目、通过 `<audio controls>` 播放 WAV 语音并切换深浅主题

### Requirement: ExportAssetStore 跨账号哈希去重与懒解码诚实降级
导出引擎必须（MUST）提供 `ExportAssetStore`，按文件内容 `SHA-256` 跨账号、跨会话去重写入 `<output_dir>/assets/<sha256>.<ext>`，并在导出过程中复用 `AccountMediaCache` 缓存同时按需懒解码头像（`head_image.db`）、图片（V1/V2/WxAM 降级缩略图）、本地表情（微信 4.x AES-128-CBC/明文/V1/降级缩略图）与语音（`media_*.db` SILK 直转 24kHz WAV）；必须（MUST）支持 `MediaExportOptions` 媒体携带开关（按类开关头像/图片/表情/语音或纯文本轻量模式）；当源媒体缺失或 `WxAM` 缺少可用 `ffmpeg` 时，必须（MUST）诚实记录降级计数并引用降级缩略图或保留本地缺失原因，绝不联网微信 CDN。

#### Scenario: 跨账号重复媒体去重落盘、纯文本模式跳过与缺失媒体诚实降级
- **WHEN** 导出多账号中引用相同内容哈希图片/头像的消息，或分别开启全媒体导出与纯文本轻量模式（`--no-media`），且部分记录包含缺失源文件或无 `ffmpeg` 时的 `WxAM` 原图
- **THEN** 相同内容哈希媒体仅在 `<output_dir>/assets/` 写入一份供多账号共享；纯文本模式不解码也不拷贝媒体文件；缺失媒体或无 `ffmpeg` 的 `WxAM` 原图不发起任何网络请求，诚实计数并引用本地缩略图或展示缺失诊断原因

### Requirement: 多维度筛选、输出目录安全校验、协作取消与向后兼容
导出引擎必须（MUST）支持单账号、多选账号、全账号、可选会话筛选与 `start_timestamp`/`end_timestamp` 时间区间过滤，支持协作式取消与进度回调；执行导出前必须（MUST）校验 `<output_dir>` 严禁与任何源 `xwechat_files` 目录或工作区 `accounts/<id>/db` 目录重叠或相互包含；同时必须（MUST）完整保留既有 `ExportFormat`、`ExportCursor`、`ExportSummary` 与 `summarize_single_record` 公有契约的向后兼容性。

#### Scenario: 拦截重叠输出路径并支持筛选范围、取消与既有 API 兼容
- **WHEN** 传入指向 `xwechat_files` 或 `accounts/<id>/db` 的 `<output_dir>`，或以多账号/时间区间/取消令牌执行导出并调用 `summarize_single_record`
- **THEN** 重叠输出路径被立即拒绝且不写入任何文件；合法路径按账号/会话/时间区间精确过滤并在收到取消信号后安全退出；既有 `ExportFormat`、`ExportCursor`、`ExportSummary` 与 `summarize_single_record` 编译和语义保持完全兼容

### Requirement: chatfolio-cli 离线 HTML 导出与合成演示子命令
`crates/cli` 必须（MUST）新增 `export html`（支持 `--workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media]`）与 `export demo-html` 子命令，严格只读工作区与源目录并在命令行输出脱敏导出统计汇总；`export demo-html` 必须（MUST）使用 `wxid_synthetic_*` 代码合成样本生成可双击直开的演示归档而不依赖真实微信数据。

#### Scenario: 通过 CLI 导出工作区账号与运行 demo-html 合成归档
- **WHEN** 执行 `chatfolio-cli export html --workspace <dir> --account all --out <out> --no-media` 或 `chatfolio-cli export demo-html --out <demo_out>`
- **THEN** 命令分别基于指定工作区账号或纯代码合成账号输出完整 `index.html`、`data/manifest.js` 与按月分片 `.js` 文件，且不修改工作区或微信源目录并打印脱敏统计报告

### Requirement: 桌面端 ExportState 互斥调度、锁协同、密钥擦除与 IPC 命令
桌面宿主 `src-tauri` 必须（MUST）提供 `ExportState`（全局互斥防重入与协作式取消令牌），对正在导出的账号获取 `ViewerState::acquire_read_guard` 防止并发解密或同步写锁破坏导出一致性，并在单账号导出结束时立即 `drop` 擦除导出所用密钥材料；必须（MUST）注册 4 个 `spawn_blocking` 命令：`list_exportable_accounts`、`list_export_account_sessions`、`run_html_export`（向前端推送 `"export:progress"` 事件）与 `cancel_export`。

#### Scenario: 桌面端导出持读守卫防解密竞争、推送进度并支持取消与重入拦截
- **WHEN** 桌面端触发 `run_html_export` 期间有并发导出请求进入、用户触发 `cancel_export`，或尝试对同账号同时执行会触发写守卫的操作
- **THEN** 并发导出请求被 `ExportState` 互斥拦截，目标账号受 `ViewerState::acquire_read_guard` 保护，`run_html_export` 通过 `spawn_blocking` 推送 `"export:progress"` 并在完成后立即释放守卫与擦除密钥，触发 `cancel_export` 时安全中止导出任务

### Requirement: 前端 ExportWorkspace 与主导航接入
前端必须（MUST）新增 `ExportWorkspace.tsx` 并将 `export`（离线导出）接入 `App.tsx` 主导航 `PRIMARY_NAV`（标注 `M3 已就绪`），支持多账号勾选、单账号时会话勾选、时间范围设置、媒体携带开关、输出目录选择、导出进度条与取消操作，同时预留 Markdown 与 JSON 格式 Tab 入口；在非桌面浏览器预览环境（`!isDesktopHost()`）下必须（MUST）提供仅含 `wxid_synthetic_*` 合成账号的完整交互演示数据。

#### Scenario: 在工作台中筛选账号会话媒体开关并完成或演示离线导出
- **WHEN** 用户在 `App.tsx` 切换到“离线导出”主导航，在桌面端选择账号、会话（单账号时）、时间范围与媒体开关并执行导出，或在纯浏览器环境下打开导出工作台
- **THEN** `ExportWorkspace` 正确联动 `list_exportable_accounts`、`list_export_account_sessions`、`run_html_export`、`cancel_export` 与 `"export:progress"` 事件展示状态与结果，Markdown 与 JSON Tab 显示规划预留提示，非桌面宿主仅展示 `wxid_synthetic_*` 合成演示数据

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

### Requirement: chatfolio-cli Markdown、游标 JSON 与端到端 Demo 子命令
`crates/cli` 必须（MUST）在 `export` 子命令下新增 `markdown`、`json`（支持 `--cursor <file>` 与 `--cursor-out <file>`）与 `demo` 子命令；`markdown` 与 `json` 必须（MUST）严格只读工作区并输出脱敏统计摘要；`chatfolio-cli export demo` 必须（MUST）使用 `wxid_synthetic_*` 合成账号端到端验证 HTML、Markdown 与两轮增量游标 JSON 续导。

#### Scenario: 通过 CLI 执行 Markdown、两轮游标 JSON 及全链路 Demo 导出
- **WHEN** 运行 `chatfolio-cli export markdown --workspace <dir> --account all --out <md_out>`、`chatfolio-cli export json --workspace <dir> --account <id> --out <json_out> --cursor <prev_cursor> --cursor-out <next_cursor>` 或 `chatfolio-cli export demo --out <demo_out>`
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

### Requirement: Extended MediaExportOptions for videos, file attachments, and size budgets
`MediaExportOptions` MUST 在完全兼容既有序列化与默认行为（`MediaExportOptions::all()` 默认 `include_videos = false`、`include_files = false` 与无体积上限）的前提下，扩展 `include_videos`、`include_files`、`max_single_file_bytes: Option<u64>` 与 `max_total_media_bytes: Option<u64>`；`ExportAssetStore` MUST 支持 64 KiB 分块流式 `SHA-256` 去重与原子写入，命中去重时不重复计入预算上限，超出单文件阈值或总预算时不写入残缺文件并按诚实降级或跳过策略记录原因。

#### Scenario: Export original videos and file attachments with content deduplication and HTML/Markdown links
- **WHEN** 以开启 `include_videos = true` 与 `include_files = true` 执行导出且不同消息或账号引用相同文件或视频资产
- **THEN** 原视频与文件附件按内容 `SHA-256` 去重写入 `assets/` 仅一份（不重复扣减预算），离线 HTML 渲染原生 `<video controls>` 与安全下载链接，Markdown/JSON 同步携带对应相对资产引用

#### Scenario: Enforce single-file limit and total media budget with honest fallback or skip
- **WHEN** 设置 `max_single_file_bytes` 或 `max_total_media_bytes` 并导出包含超出阈值的视频或大文件附件的会话
- **THEN** 超限视频与附件不会写入破损截断文件（累计写入总资产字节数不超总预算），超限视频在允许图片时诚实降级为缩略图（并记录原因），超限附件标记 `skipped` 且总体导出流程正常完成

### Requirement: Office tabular exports (CSV and XLSX) with formula safety and OOXML compliance
`core-export` MUST 通过 `export_accounts_office` 支持 `Csv` 与 `Xlsx` 两种表格导出格式，复用账号/会话/时间范围筛选、敏感字段剥离（绝不输出 `aes_key` 与 `Quote` 原始 XML）及输出目录重叠校验；CSV 文件 MUST 携带 UTF-8 BOM（`\u{FEFF}`）并使用 `CRLF` 与 RFC 4180 转义，所有文本单元格首字符命中 `= + - @ \t \r` 时 MUST 前置单引号中和公式注入；XLSX 文件 MUST 生成包含 `[Content_Types].xml`、`_rels/.rels`、`xl/workbook.xml`、`xl/_rels/workbook.xml.rels`、`xl/styles.xml` 与 `xl/worksheets/sheet*.xml` 的合法 ZIP32 OOXML 工作簿，过滤非法 XML 1.0 控制字符、使用 `inlineStr` 存储文本并在单表超出百万行或单格超出 32,767 字符时安全分表或截断。

#### Scenario: Export CSV and XLSX with formula neutralization, control-char sanitization, and zero secret leaks
- **WHEN** 导出包含公式注入载荷（如 `=CMD|'/C calc'!A0`）、非法 XML 控制字符、图片 `aes_key`、`Quote` 原始 XML 及全部 16 种消息类型的合成会话至 CSV 与 XLSX
- **THEN** CSV 以 UTF-8 BOM 开头且公式载荷被前缀单引号中和，XLSX 为标准 DEFLATE ZIP32 归档且解压后 XML 部件齐全合法、无控制字符报错，两类产物均不含任何 `aes_key` 或原始 XML 敏感属性

### Requirement: Office document and plaintext exports (DOCX and TXT) covering all 16 message kinds
`core-export` MUST 支持 `Docx` 与 `Txt` 离线归档导出，按东八区（UTC+8）自然日分组输出会话正文并覆盖全部 16 种 `MessageKind`（包含语音转文字、引用回复、链接安全 URL 与嵌套 `MergedForward` 缩进摘要），同样遵守敏感字段剥离、目录重叠拦截与协作式取消；DOCX 文件 MUST 打包为包含 `[Content_Types].xml`、`_rels/.rels`、`word/document.xml`、`word/styles.xml` 与 `word/_rels/document.xml.rels` 的合法 OOXML Word 文档。

#### Scenario: Export DOCX and TXT archives covering rich messages and cancellation safety
- **WHEN** 对包含多日消息、语音转文字、引用及多层嵌套合并转发的合成会话执行 `Docx` 与 `Txt` 导出，或导出与工作区 `db/` 重叠路径/触发取消令牌
- **THEN** `Docx` 产物解压后 `word/document.xml` 结构完整且无控制字符异常，`Txt` 按 `=== YYYY-MM-DD ===` 分组输出清晰对话流；重叠路径被立即拒绝且取消时安全返回 `cancelled = true`

### Requirement: Offline contact directory export in CSV and XLSX formats
`core-export` MUST 支持 `Contacts` 格式导出离线联系人名录，结合 `AccountDb::list_contacts()` 与 `list_sessions()` 输出账号总表（`contacts.csv`、`contacts.xlsx`）与分账号明细，包含显示名称、备注、昵称、微信号、联系人类型、折叠群标记、头像与会话状态及最近消息时间，并同步应用 CSV 公式注入中和与 XML 1.0 转义。

#### Scenario: Export consolidated contact directory to CSV and XLSX
- **WHEN** 针对包含备注联系人、含公式字符昵称联系人、普通群聊与折叠群聊的账号执行 `Contacts` 导出
- **THEN** 目标目录产出结构完整且经公式中和的 `contacts.csv` 与 `contacts.xlsx`，准确反映联系人分类与会话关联状态且严格保持源库只读

### Requirement: Unified office export CLI, desktop host IPC, and ExportWorkspace integration
`crates/cli` MUST 在 `export` 下提供 `csv`、`xlsx`、`docx`、`txt`、`contacts` 子命令；`src-tauri` MUST 注册受 `ExportState` 防重入与 `ViewerState::acquire_read_guard` 保护的 `run_office_export` 命令并推送 `"export:progress"` 事件；前端 `ExportWorkspace.tsx` MUST 开放上述 5 个导出格式 Tab 并为纯浏览器预览模式提供仅含 `wxid_synthetic_*` 的离线演示实现。

#### Scenario: Run office exports across CLI, Tauri host guard, and ExportWorkspace
- **WHEN** 通过 `chatfolio-cli export <csv|xlsx|docx|txt|contacts>` 或桌面端 `run_office_export`（含写守卫活跃互斥验证）执行办公导出，或在 `ExportWorkspace` 切换 5 个新格式 Tab 触发导出/预览
- **THEN** CLI 与桌面端均正确导出并输出脱敏统计报告（并发读写竞争时被写守卫安全拦截），前端展示清晰进度与结果且在非桌面模式仅使用 `wxid_synthetic_*` 合成样本

### Requirement: 离线 HTML 跨月与全会话 JSONP 检索
离线 HTML 浏览页 MUST 提供基于安全串行 JSONP 队列分片加载的跨月与全会话离线检索能力，兼容 `file://` 双击直开且零网络请求；检索范围 MUST 支持「当前月份」（实时过滤）、「当前会话跨月」与「当前账号全会话」，在多Chunk检索过程中展示分片加载进度并允许随时中止，结果列表 MUST 支持纯 DOM 安全文本与 `<mark>` 高亮摘要展示，点击命中条目后自动切换目标会话与月份并平滑滚动高亮定位到原消息节点。

#### Scenario: 在 file:// HTML 页面跨月及全会话搜索并点击命中结果定位消息
- **WHEN** 用户在导出的离线 HTML 页面选择「当前会话跨月」或「当前账号全会话」搜索关键词并执行检索，随后点击任意一条命中结果
- **THEN** 串行 JSONP 队列依次安全加载尚未缓存的目标分片（可随时中止且所有 `<script src>` 均通过 `isSafeChunkPath` 校验），命中结果以纯 DOM 节点展示，点击后自动切换到对应会话和月份分片并将目标消息平滑滚动至视野中央与闪烁高亮

### Requirement: 离线 HTML 日期时间轴、月历跳转与引用定位原文
`ManifestMonthEntry` MUST 携带按东八区（UTC+8）自然日聚合的 `days`（`date` 与 `count`）列表，离线 HTML 浏览页 MUST 在消息流中插入 `YYYY-MM-DD` 日期分隔线并提供可折叠月历网格与当前月快捷日期条以一键跨月跳转至指定日期；`ManifestSessionEntry` MUST 针对存在导出目标的引用消息构建精确映射 `quote_target_months`，HTML 浏览页 MUST 在引用气泡中提供「定位原文」与「返回引用位置」操作（支持同月及跨月切换与高亮，目标不在导出范围时给出诚实说明）。

#### Scenario: 通过月历跳转日期及跨月点击引用气泡定位原文
- **WHEN** 用户打开离线 HTML 的日历面板点击含消息的日期，或点击 `2026-12` 月分片中引用 `2026-11` 消息的「定位原文」按钮及之后的「返回引用位置」
- **THEN** 页面按 `days` 索引加载对应月份分片并精准滚动至目标日期或跨月原消息高亮显示，点击「返回引用位置」可回到原引用气泡；若 `quoted_server_id` 不在导出范围则诚实提示原消息未在导出范围内或缺失

### Requirement: 离线 HTML 微信内置文本表情一致渲染
离线 HTML 静态模板 MUST 内嵌与桌面端 `wechatEmoticons.tsx` 一致的微信内置中英文 `[表情]` 到 Unicode 字符离线映射表（零外部图片或 CDN 请求），并通过纯 `document.createTextNode` 与受控 `<span>` 节点安全渲染普通文本、引用正文及被引用片段、语音转文字、系统消息、合并转发子摘要与搜索高亮片段，严禁使用 `innerHTML`、`outerHTML` 或 `document.write`。

#### Scenario: 渲染包含内置中英文表情和脚本注入载荷的文本消息
- **WHEN** 导出消息正文、引用内容或合并转发摘要中同时包含 `[微笑]`、`[捂脸]`、`[Doge]` 等内置表情与 `</script><img onerror=alert(1)>`
- **THEN** 内置表情以带 `title` 和 `aria-label` 的 `<span class="wx-emoji">` 安全呈现，未映射 `[...]` 与潜在脚本标签全部作为纯文本节点输出且模板中零 `innerHTML` 调用

### Requirement: 离线 HTML 动图表情、视频封面与合并转发子媒体联动
`ExportMediaRef` MUST 支持向后兼容的 `poster_path` 字段以便在完整视频成功解码且允许图片时附带本地缩略图作为 `<video poster>`；`ExportForwardedItem` MUST 支持可选 `media` 字段并在收集阶段对合并转发内部的图片、表情、视频与文件附件执行受控递归离线解析与去重统计；离线 HTML 浏览页 MUST 为 GIF/WebP 动图标记「动图」徽章与下载链接，支持升级版图片/视频双模式灯箱与当月视觉媒体画廊切换（关闭时立即停止播放），并在合并转发详情弹窗中安全渲染子媒体预览与下载链接。

#### Scenario: 浏览带封面的视频、GIF 动图与包含子媒体的合并转发记录
- **WHEN** 在开启视频与文件开关导出包含 GIF 动图、带缩略图视频及含图片/附件子项的 `MergedForward` 会话后打开离线 HTML
- **THEN** GIF 动图带「动图」标识并可放大灯箱及保存；视频 `<video>` 附带本地 `poster` 封面且支持进入/退出灯箱播放；合并转发弹窗直接内嵌安全相对路径的图片缩略图或附件下载链接且不发起任何外部请求

### Requirement: 纯 file:// 单文件离线年度报告 HTML 分享导出
`crates/core-export` MUST 提供 `export_annual_report_html`，在严格校验 `output_dir` 不得与微信源目录或工作区 `db/` 目录重叠后，通过 `write_bytes_atomic` 原子写出单文件自包含离线页 `annual-report-<year>-<personal|duo>.html`；报告数据载荷 MUST 经 `escape_json_for_script` 转义防脚本逃逸，页面 MUST 全程使用 `textContent` 与纯 DOM API 构造图表、作息分布、关键词词云、微信内置 `[表情]` 及 `@media print` 排版（零网络请求、零外部 CDN、零 `innerHTML`/`outerHTML`/`document.write`）。

#### Scenario: 导出可独立双击浏览的年度报告 HTML 并拦截重叠保护目录
- **WHEN** 对包含 `</script>` 文本与 `aeskey` 干扰字段的年度报告调用 `export_annual_report_html`，或将输出目录指向工作区 `db/` 受保护目录
- **THEN** 合法路径原子产出纯离线零外链 HTML（包含安全转义脚本与纯 DOM 渲染逻辑），受保护重叠路径被 `ExportError::PathOverlap` 立即拒绝且不写入文件

### Requirement: 年度报告 CLI、桌面端 IPC 与交互预览面板
`crates/cli` MUST 提供 `annual-report` 子命令支持工作区查询、`--peer` 双人报告、`--out` 导出离线 HTML 与 `--demo --json` 自测；`src-tauri` MUST 注册受 `ViewerState` 只读守卫与 `validate_host_output_dir` 保护的 `get_annual_report` 和 `export_annual_report_html` `spawn_blocking` 命令；前端 MUST 提供 `AnnualReportPanel.tsx` 集成入 `ChatStatsWorkspace`，支持个人/双人模式与年份切换、直接跳转到与某联系人的双人年报、以及一键导出离线 HTML 分享文件（非桌面环境仅使用 `wxid_synthetic_*` 演示数据）。

#### Scenario: 通过 CLI、桌面 IPC 与前端面板预览并导出年度报告
- **WHEN** 执行 `chatfolio-cli annual-report --demo --json --out <dir>`、调用桌面端 `get_annual_report`/`export_annual_report_html` 或在前端「数据洞察 -> 年度报告」切换个人/双人模式并触发导出
- **THEN** CLI 与桌面端输出完整脱敏报告与离线 HTML 文件（并发写锁与受保护路径均被安全拦截），前端交互式呈现年度封面、作息画像、12 月趋势与词云

### Requirement: 纯离线 AI 语料切窗、连发合并与三格式导出
`crates/core-export` MUST 提供纯离线 AI 语料导出引擎 `export_accounts_ai_corpus`，在不引入网络依赖、不复制二进制媒体且不修改工作区或微信源目录的前提下，按 `session_gap_secs` 切分对话窗口、按 `burst_merge_secs` 合并同一发言人连续短消息、按配置过滤系统通知与纯媒体占位消息，并经 `write_bytes_atomic` 输出以下三种离线格式之一及 `manifest.json`：`chatml_jsonl`（每行含 `messages` 数组）、`sharegpt_jsonl`（每行含 `conversations` 数组）与 `prompt_bundle`（含按约 6,000 Token 分块的 `prompts/<safe_acc>/<safe_session>_partNN.md`），同时严格校验 `output_dir` 不与受保护目录重叠并支持协作式取消。

#### Scenario: 切窗合并连发消息并导出 ChatML、ShareGPT 与 Prompt 包
- **WHEN** 导出包含 40 秒内同一人连发 3 句、间隔 45 分钟后的新对话以及系统通知消息的会话至 `ChatMlJsonl`、`ShareGptJsonl` 与 `PromptBundle`
- **THEN** 连发消息被合并为单一轮次且间隔超限对话拆为独立窗口，系统通知被过滤，三类格式均生成合法可读的 JSONL/Markdown 文件与 `manifest.json`，重叠受保护目录请求被 `ExportError::PathOverlap` 拦截

### Requirement: AI 语料 CLI、桌面端守卫 IPC 与工作台接入
`crates/cli` MUST 提供 `ai-corpus` 子命令支持工作区账号、`--format chatml|sharegpt|prompt`、`--preview` 与 `--demo` 模式；`src-tauri` MUST 注册受 `ViewerState` 只读守卫与 `ExportState` 防重入锁保护的 `preview_ai_corpus` 和 `run_ai_corpus_export` `spawn_blocking` 命令并推送 `"export:progress"` 事件；前端 `ExportWorkspace.tsx` MUST 开放「AI 语料」Tab 以配置切窗/合并/脱敏参数、查看脱敏预览与 Token 估算并执行导出（非桌面环境仅使用 `wxid_synthetic_*` 合成演示样本）。

#### Scenario: 通过 CLI、桌面端守卫 IPC 与 ExportWorkspace 预览并导出 AI 语料
- **WHEN** 运行 `chatfolio-cli ai-corpus --demo --format chatml --out <dir>`、调用桌面端 `preview_ai_corpus`/`run_ai_corpus_export`（含写守卫与重入互斥测试）或在 `ExportWorkspace` 切换「AI 语料」Tab 预览并导出
- **THEN** CLI 与桌面端正确输出脱敏语料并执行并发拦截与路径校验，前端实时展示脱敏计数、Token 估算与样本窗口且在非桌面模式仅使用 `wxid_synthetic_*` 数据
