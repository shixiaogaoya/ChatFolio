# 设计：离线自包含 HTML 分片归档导出（add-html-export）

## 上下文与约束

- 承接 `add-message-db`（`AccountDb`、`RichMessageRecord`、`MessageKind`、`ParsedContent`、`HeadImageEntry`、`HardlinkAttachment`）、`add-media-decode` / `fix-emoji-cache`（`AccountMediaCache`、`DecodeOutcome`、`V2ImageKeySpec`、`EmoticonKeySpec`、`WxamDecodeOptions`）、`add-key-provider`（`read_vault_metadata_and_v2_key`）与 `add-chat-viewer`（`ViewerState::acquire_read_guard`、`map_rich_message_to_dto` 脱敏思路）。
- 严格遵守 `AGENTS.md` 五条红线与根 `Cargo.toml` 编译门禁（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-export` 与 `crates/cli` 严格零网络依赖；导出的 HTML/JS/CSS 产物严格零外部网络请求（无 HTTP/localhost、无外部 CDN 脚本/字体/样式）。
  2. 微信 `xwechat_files` 原目录与工作区 `accounts/<id>/db` 在导出全过程保持严格只读，所有导出产物写入独立 `<output_dir>`。
  3. 桌面端导出全程运行于 `tauri::async_runtime::spawn_blocking`，不阻塞 UI 主线程。

## 模块边界与数据流

### 1. 纯 `file://` JSONP 分片架构与目录布局（`crates/core-export`）

- **导出目录布局**：
  ```text
  <output_dir>/
  ├── index.html                                           # 自包含静态浏览壳层（内嵌 CSS 与原生 JS）
  ├── assets/
  │   └── <sha256>.<ext>                                   # 跨账号/跨会话内容 SHA-256 去重媒体文件
  └── data/
      ├── manifest.js                                      # window.__MEMOTRACE_REGISTER_MANIFEST__(...)
      └── accounts/
          └── <safe_acc>/
              └── sessions/
                  └── <session_hash>/
                      └── <YYYY-MM>.js                     # window.__MEMOTRACE_REGISTER_CHUNK__(...)
  ```
- **安全路径映射**：
  - `<safe_acc>`：由 `account_id` 经严格字符白名单清洗（仅保留 ASCII 字母、数字、`-`、`_`，必要时附加短哈希防冲突与大小写折叠冲突）生成，彻底消除 `..`、`/`、`\` 与 Windows 保留文件名风险。
  - `<session_hash>`：对 `session_id` 计算 `SHA-256` 十六进制摘要前缀（如前 16–32 位），规避微信会话 ID 中的 `@chatroom`、特殊符号及超长路径限制。
  - `<YYYY-MM>`：按消息 `timestamp`（本地或统一 UTC+8/可读月历规则）归入自然月分片文件，超出常规 Unix 范围的异常时间戳安全归入固定兜底分片（如 `unknown-date`），保证单月内消息按时间升序排列。
- **JSONP `<script>` 注册协议与 `file://` 兼容性**：
  - 浏览器直接双击打开 `file://.../index.html` 时，`fetch()` / `XMLHttpRequest` 会被同源策略拦截；通过动态创建 `<script src="data/accounts/.../<YYYY-MM>.js">` 并绑定 `onload` / `onerror` 回调触发全局注册函数，可在 Chrome、Edge 与 Firefox 下零服务器直接工作：
    - `data/manifest.js` 调用 `window.__MEMOTRACE_REGISTER_MANIFEST__(payload)`，注册导出元信息（导出时间、筛选条件、账号列表、每账号会话索引及各会话包含的月份列表与消息数、降级统计汇总）。
    - 分片 `<YYYY-MM>.js` 调用 `window.__MEMOTRACE_REGISTER_CHUNK__(payload)`，传入 `{ account_key, session_hash, month, messages }`。
- **JSONP 防闭合与 XSS 安全渲染**：
  - 序列化 JSON 后执行强制转义：`</` → `<\/`、`<!--` → `<\!--`、`\u2028` → `\\u2028`、`\u2029` → `\\u2029`，防止消息正文包含 `</script>` 或 HTML 注释闭合标签造成脚本提前截断或任意脚本执行。
  - `index.html` 内置原生 JavaScript 仅使用 `document.createElement`、`textContent`、`classList` 与受控属性赋值构建 DOM，**严禁使用 `innerHTML` 拼接任何消息正文、联系人名称、文件名或卡片字段**；`Link` 卡片外链仅在校验为 `http://` 或 `https://` 协议后渲染安全可点击链接（`rel="noopener noreferrer"`），媒体路径仅限相对 `assets/...`。
- **敏感属性剥离与全 16 种 `MessageKind` 支持**：
  - 消息映射层彻底剥离 `ParsedContent::Image.aes_key` 与 `Quote` 原始 XML 敏感属性（如 `aeskey`、`cdnthumbaeskey`、`<msg` / `<appmsg` 等原始节点），不落盘至任何 `.js` 分片或 `manifest.js`。
  - 前端静态模板完整支持全部 16 种 `MessageKind`：`Text`、`System`、`Quote`（安全引用摘要）、`Link`、`Image`（点击打开灯箱）、`Emoji`（图片或离线缺失卡片）、`Voice`（原生 `<audio controls>` 播放 WAV）、`Video`（本地元数据/缩略图/降级说明）、`File`（文件名/体积/类型卡片）、`MergedForward`（点击触发递归弹窗展开多层 `ForwardedItem`）、`RedPacket`、`Transfer`、`Call`、`Location`、`MiniProgram` 信息卡片以及 `Unknown(i32)`。
  - 静态模板内置账号/会话/月份导航、当前已加载分片或按需检索的本地搜索框、图片灯箱、合并转发递归弹窗与深浅主题切换（纯 CSS 变量，零外部资源）。

### 2. `ExportAssetStore`、`MediaExportOptions` 与按需懒解码（`crates/core-export`）

- **媒体导出选项 `MediaExportOptions`**：
  - 提供独立布尔开关：`include_avatars`、`include_images`、`include_emojis`、`include_voices`，并附带一键纯文本轻量构造方法（`text_only()`，全关媒体开关）与可选 `wxam_ffmpeg_path: Option<PathBuf>`。
- **`ExportAssetStore` 跨账号内容去重**：
  - 维护内存哈希索引 `HashMap<String, String>`（内容 `SHA-256` hex → 相对导出路径 `assets/<sha256>.<ext>`）。
  - 写入媒体前先检查内存表与目标 `<output_dir>/assets/<sha256>.<ext>` 是否已存在；未命中时通过同目录 `.tmp` 原子写入重命名落盘，实现跨账号、跨会话相同头像/图片/表情/语音的全局去重。
- **复用 `AccountMediaCache` 与按需懒解码链路**：
  - 对每个待导出账号只读打开 `AccountDb` 与只读 `AccountMediaCache`（位于 `<workspace>/accounts/<account_id>/media-cache/`），并按需从账号 `vault.dpapi`（`read_vault_metadata_and_v2_key`）与可用源目录 `kvcomm` 解析并验真 `V2ImageKeySpec` / `EmoticonKeySpec`（均受 `Zeroize + ZeroizeOnDrop` 保护）：
    - **头像**：调用 `AccountDb::read_head_image` 读取 `head_image.db` 二进制图像，嗅探格式后写入 `ExportAssetStore`。
    - **图片**：优先复用 `AccountMediaCache` 既有缓存，未命中时探测 `hardlink.db` / `packed_stem` 本地图片或缩略图，经 V1 XOR / 动态 V2 / `WxAM`（若提供可用 `ffmpeg`）懒解码并写入 `ExportAssetStore`。
    - **本地表情**：探测 `hardlink.db` 与微信 4.x 本地表情分桶目录，优先复用缓存，依次按明文 / `WxAM` / 动态 `V2` / `AES-128-CBC` / `V1` XOR 解码（缺失原图回退本地缩略图）后写入 `ExportAssetStore`。
    - **语音**：优先从 `media_*.db` 提取内嵌 SILK v3 BLOB（缺失回退本地语音文件），复用 `AccountMediaCache` 或在进程内通过 `decode_silk_bytes_to_wav_bytes` 直转为 24kHz/16-bit 单声道 WAV 并写入 `ExportAssetStore`。
  - **诚实降级策略**：当关闭对应媒体开关、本地原文件被微信清理或 `WxAM` 缺少 `ffmpeg` 时，绝不联网请求微信 CDN；若存在本地缩略图则解码缩略图并标注降级原因，否则在导出消息中保留结构化降级状态与本地缺失原因并计入统计。

### 3. 多维筛选、输出安全校验、协作取消与向后兼容（`crates/core-export`）

- **筛选范围**：支持单账号、多选账号、工作区全账号；支持可选会话过滤列表（空表示全部会话）与 `start_timestamp` / `end_timestamp` 时间区间过滤。
- **输出目录安全校验**：规范化 `<output_dir>` 路径，严格禁止其等于、包含或落入任何已选账号的源 `xwechat_files` / `db_storage` 目录，或工作区 `accounts/<id>/db`（及工作区 `accounts/` 内部关键目录）内，防止误覆盖解密数据库或污染微信原目录。
- **协作式取消与进度回调**：导出主循环在账号、会话、分片与消息批处理边界检查取消标志（`&AtomicBool`），并通过回调报告当前账号、会话、阶段与已处理消息/资源计数；取消后返回受控取消状态，不留存不完整或误导性的完成清单。
- **向后兼容**：完整保留既有 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 定义与行为，确保现有调用与测试零破坏。

### 4. `crates/cli` 命令行扩展

- 在 `crates/cli/src/cmd_export.rs` 新增 `export` 子命令并接入 `main.rs`：
  - `memotrace-cli export html --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media]`：解析参数、读取工作区账号绑定与保险库元数据（自动 `zeroize`），调用 `core-export` 生成纯 `file://` HTML 归档并打印脱敏汇总。
  - `memotrace-cli export demo-html --out <dir>`：基于 `memotrace_core_db::synthetic::generate_synthetic_account` 现场生成合成账号（`wxid_synthetic_*`），零真隐私依赖输出可直接双击浏览的离线 HTML 归档。

### 5. Tauri `ExportState`、锁协同与 4 个 IPC 命令（`src-tauri/`）

- **状态与锁协同（`src-tauri/src/export.rs`）**：
  - `ExportState`：维护全局运行互斥锁（正在导出时拒绝并发重入，返回 `EXPORT_BUSY`）与 `Arc<AtomicBool>` 取消令牌。
  - **防写锁竞争与密钥及时擦除**：按账号依次导出时，先获取该账号的 `ViewerState::acquire_read_guard(&account_id)`，阻止 `run_initial_decrypt` / `run_incremental_sync` 在导出读取期间关闭或覆盖 `accounts/<id>/db/`；单账号导出作用域结束时立即释放该账号只读守卫并 `drop` 含 `Zeroize` 的导出密钥对象，再进入下一账号。
- **4 个 `spawn_blocking` IPC 命令（注册于 `commands.rs` 与 `lib.rs`）**：

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `list_exportable_accounts` | 无 | `Result<Vec<ExportAccountItemDto>, AppError>` | 枚举工作区内存在有效解密库与保险库元数据的账号列表（含离线源可用标记） |
| `list_export_account_sessions` | `account_id: String` | `Result<Vec<ExportSessionItemDto>, AppError>` | 持 `ViewerState::acquire_read_guard` 只读读取指定账号会话列表供单账号精细勾选 |
| `run_html_export` | `input: RunHtmlExportInput` | `Result<HtmlExportSummaryDto, AppError>` | 校验 `ExportState` 互斥与路径安全，执行多账号/会话/时间/媒体开关 HTML 导出并推送 `"export:progress"` |
| `cancel_export` | 无 | `Result<bool, AppError>` | 置位当前 `ExportState` 协作取消令牌，若无运行中任务返回 `false` |

### 6. React 导出工作台与主导航激活（`src/`）

- **主导航升级（`src/App.tsx`）**：将 `export`（“离线导出”）从 `PLANNED_NAV` 移入 `PRIMARY_NAV`（阶段标记 `M3 已就绪`），保持导航与路由整洁。
- **`ExportWorkspace.tsx`（`src/components/export/`）**：
  - 格式 Tab：激活 `HTML（file:// 分片直开）`，同时预留 `Markdown（M3 后续）` 与 `JSON（M3 后续）` 占位 Tab 说明后续归属 `add-data-export`。
  - 筛选与选项区：多账号复选框与“全选账号”按钮；仅选中单个账号时展示并支持会话多选；开始/结束时间区间输入；媒体携带开关（头像/图片/表情/语音及一键纯文本模式）；`pickDirectory` 选择输出目录。
  - 执行与反馈区：订阅 `"export:progress"` 实时展示导出账号、分片进度与媒体去重计数，提供取消按钮；完成后展示脱敏统计与输出路径。
  - `!isDesktopHost()` 浏览器演示模式：在 `src/lib/tauri.ts` 与合成导出演示模块提供 `wxid_synthetic_*` 账号、会话列表与模拟进度/汇总状态。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| `file://` 分片数据加载机制 | **按账号/会话/月拆分 JSONP `<script>` + 全局注册回调** | **ESM `import()` / `fetch()` 加载 `.json`**：Chrome/Edge/Firefox 默认将 `file://` 视为不透明源并拦截 `fetch()` 与模块脚本请求，无法做到“双击 `index.html` 即开” |
| 多账号共享媒体存储策略 | **单次导出共用 `ExportAssetStore`，按内容 `SHA-256` 写入全局 `assets/`** | **按账号/会话重复拷贝媒体副本**：群聊转发与多账号共有头像/表情存在大量重复资源，按内容哈希去重可显著压缩归档体积 |
| 桌面导出与同步的并发协调 | **导出账号期间持有 `ViewerState::acquire_read_guard` + `ExportState` 全局互斥** | **无锁直读 `db/` 或抢占写锁**：无锁直读会在同步替换 `.db` 时报错；抢占写锁会不必要地阻塞同账号只读浏览或导出其他账号 |
| HTML 模板消息渲染策略 | **原生 JS `createElement` + `textContent` 安全构造 DOM** | **字符串拼接 + `innerHTML`**：微信消息文本、昵称、文件名为不可信输入，即使做过 JSONP 转义仍可能被 `innerHTML` 触发 DOM XSS |

## 风险与权衡

- **[风险] 单一自然月存在数万条消息导致单个 `<YYYY-MM>.js` 偏大** → **缓解**：按自然月拆分已将单次加载粒度从“整库”降至“单会话单月”；模板按需动态挂载当前选中月份脚本并在切换后释放旧节点引用，后续如仍需更细粒度分片可保持同回调协议向后扩展。
- **[风险] 导出中途用户点击取消导致 `<output_dir>` 残留部分文件** → **缓解**：分片与 `assets/` 写入采用 `.tmp` 原子落盘，取消时立即中止写入新分片且不产出“已完成”状态，`run_html_export` 与 CLI 均明确返回 `cancelled: true` 与已写入统计供用户清理或重导。
- **[风险] Windows 下长路径或特殊字符（如 `@chatroom`）导致路径创建失败** → **缓解**：账号目录名经 `<safe_acc>` 清洗、会话目录名统一使用固定长度 `<session_hash>`、资源文件统一使用 `<sha256>.<ext>`，彻底避免非法文件名与路径膨胀。
