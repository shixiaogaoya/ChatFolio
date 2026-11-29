# Spec: 离线自包含 HTML 分片归档导出（exporter）

## ADDED Requirements

### Requirement: 纯 file:// 协议按月 JSONP 分片 HTML 架构与零外部依赖
导出引擎必须（MUST）生成完全离线自包含的 HTML 归档目录（零 HTTP/localhost 服务依赖、零外部 CDN/脚本/字体/样式表请求），兼容 Chrome、Edge 与 Firefox 的 `file://` 双击直开模式；`<output_dir>/index.html` 必须（MUST）初始加载 `data/manifest.js`（调用 `window.__MEMOTRACE_REGISTER_MANIFEST__`），并在切换账号、会话或自然月（`YYYY-MM`）时动态插入 `<script src="data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js">`（调用 `window.__MEMOTRACE_REGISTER_CHUNK__`）按需注册分片消息数据，其中 `<safe_acc>` 与 `<session_hash>` 必须（MUST）为安全无非法字符的路径片段。

#### Scenario: 双击 file:// index.html 按账号、会话与月份动态加载 JSONP 分片
- **WHEN** 用户在不启动任何本地 HTTP 服务器的环境下，使用 Chrome/Edge/Firefox 通过 `file://` 协议打开导出的 `<output_dir>/index.html` 并切换账号、会话与自然月
- **THEN** 页面首先加载 `data/manifest.js` 注册账号与会话月度索引，切换目标时动态插入对应 `data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js` 经 `window.__MEMOTRACE_REGISTER_CHUNK__` 完成渲染，全程无任何网络或外部 CDN 请求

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

### Requirement: memotrace-cli 离线 HTML 导出与合成演示子命令
`crates/cli` 必须（MUST）新增 `export html`（支持 `--workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media]`）与 `export demo-html` 子命令，严格只读工作区与源目录并在命令行输出脱敏导出统计汇总；`export demo-html` 必须（MUST）使用 `wxid_synthetic_*` 代码合成样本生成可双击直开的演示归档而不依赖真实微信数据。

#### Scenario: 通过 CLI 导出工作区账号与运行 demo-html 合成归档
- **WHEN** 执行 `memotrace-cli export html --workspace <dir> --account all --out <out> --no-media` 或 `memotrace-cli export demo-html --out <demo_out>`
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
