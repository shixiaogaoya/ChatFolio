# 提案：离线自包含 HTML 分片归档导出（add-html-export）

## Why

M0–M2 已交付数据库增量解密、DPAPI 密钥保险库、多类型消息解析、媒体离线解码、独立 `fts.db` 全文检索与日常增量同步，但用户仍无法将已备份的微信 4.x 聊天记录导出为脱离 MemoTrace 客户端即可长期保存和浏览的通用归档产物。若采用单文件巨型 HTML，在海量消息下会导致浏览器内存崩溃；若使用 ESM 或 `fetch()` 加载分片 JSON，在本地 `file://` 协议下会因浏览器同源策略被拦截。本切片作为 M3 离线导出阶段的首个切片，在 `crates/core-export`、CLI、Tauri 宿主与前端工作台中交付纯 `file://` 双击直开的 JSONP 分片 HTML 离线归档能力。

## What Changes

- **`crates/core-export` 纯 `file://` 分片 HTML 导出引擎与 `ExportAssetStore`**：
  - 保留既有 `ExportFormat`、`ExportCursor`、`ExportSummary`、`summarize_single_record` 公有 API 向后兼容。
  - 构建零外部请求（无 HTTP/localhost 服务、无外部 CDN/脚本/字体/CSS）的离线导出目录结构：`<output_dir>/index.html`、`data/manifest.js`、`data/accounts/<safe_acc>/sessions/<session_hash>/<YYYY-MM>.js` 与 `<output_dir>/assets/<sha256>.<ext>`。
  - 采用 JSONP `<script>` 分片加载机制：`index.html` 初始加载 `data/manifest.js`，切换账号、会话或自然月（`YYYY-MM`）时动态插入对应分片 `<script>`，通过 `window.__MEMOTRACE_REGISTER_MANIFEST__` 与 `window.__MEMOTRACE_REGISTER_CHUNK__` 注册数据，原生兼容 Chrome/Edge/Firefox 的 `file://` 协议。
  - 实施严格的 JSONP 防闭合与防注入转义（`</` -> `<\/`、`<!--` -> `<\!--`、`\u2028` / `\u2029`），静态模板内建原生 JS 全程通过 `textContent` 与安全 DOM API 渲染，严禁使用 `innerHTML` 拼接用户消息内容。
  - 导出记录彻底剥离 `aes_key` 与 `Quote` 原始 XML 敏感属性；覆盖全部 16 种 `MessageKind`（文本、系统、引用、链接、图片、本地表情、语音、视频、文件、合并转发递归弹窗展开、红包/转账/通话/位置/小程序卡片、未知类型），支持本地搜索、合并转发查看弹窗、图片灯箱、语音 `<audio controls>` 播放与深浅主题切换。
  - 新增 `ExportAssetStore` 与 `MediaExportOptions`：跨账号、跨会话按内容 `SHA-256` 去重写入 `<output_dir>/assets/<sha256>.<ext>`，复用 `AccountMediaCache` 缓存并按需懒解码头像（`head_image.db`）、图片（V1/V2/WxAM 降级缩略图）、本地表情（4.x AES-128-CBC/明文/V1/降级缩略图）与语音（`media_*.db` SILK -> 24kHz WAV）；支持按媒体类别开关及纯文本轻量模式；当本地媒体缺失或 WxAM 缺少 `ffmpeg` 时诚实记录降级计数并引用降级缩略图或保留本地缺失原因，绝不联网请求微信 CDN。
  - 支持单账号、多选账号、全账号、可选会话与 `start_timestamp`/`end_timestamp` 时间区间筛选、协作式取消与进度回调；校验 `<output_dir>` 严禁与任何源 `xwechat_files` 或工作区 `accounts/<id>/db` 重叠。
- **`crates/cli` 命令行导出与合成演示入口**：
  - 新增 `memotrace-cli export html --workspace <dir> --account <id[,id2]|all> --out <dir> [--session <id>] [--since <ts>] [--until <ts>] [--no-media]` 与 `memotrace-cli export demo-html`。
- **`src-tauri/` 桌面导出状态管理、锁协同与 4 个 IPC 命令**：
  - 新增 `ExportState`（全局互斥防重入与协作式取消令牌），按账号获取 `ViewerState::acquire_read_guard` 防止并发解密/同步写锁破坏导出一致性，且每账号导出完成后立即 `drop` 擦除导出密钥。
  - 注册 4 个 `spawn_blocking` 命令：`list_exportable_accounts`、`list_export_account_sessions`、`run_html_export`（实时推送 `"export:progress"` 事件）、`cancel_export`。
- **`src/` React 导出工作台与主导航激活**：
  - 新增 `src/components/export/ExportWorkspace.tsx` 并接入 `src/App.tsx` 主导航 `export`（由 `PLANNED_NAV` 迁入 `PRIMARY_NAV`，标记 `M3 已就绪`），支持多账号勾选、单账号会话勾选、时间范围、媒体开关、输出目录选择、实时进度与取消，并预留 Markdown 与 JSON 格式 Tab；非桌面宿主提供 `wxid_synthetic_*` 合成演示数据。
- **明确不做的边界**：
  - Markdown 归档与带 `next_since` 增量游标的结构化 JSON 导出归属下一切片 `add-data-export`；
  - 不包含 M4 构建期 `ffmpeg` 下载注入、minisign 自动更新与安装包打包（`add-ffmpeg-ci`、`add-auto-updater`、`add-release-bundle`）。

## Capabilities

### New Capabilities

- `exporter`: 定义纯 `file://` 双击直开按月 JSONP 分片 HTML 导出、防注入安全 DOM 渲染、全 16 种消息类型展现、跨账号 `SHA-256` 去重 `ExportAssetStore`、媒体开关与诚实降级、导出安全边界、CLI 及桌面端导出调度契约

### Modified Capabilities

<!-- 无：本切片新建独立能力域 exporter -->

## Impact

- **核心层（`crates/`）**：
  - `crates/core-export`：引入 Workspace 内已有零网络依赖（`memotrace-core-key`、`memotrace-core-crypto`、`serde`、`serde_json`、`sha2`、`zeroize` 等），实现分片 HTML 导出引擎、`ExportAssetStore`、`MediaExportOptions` 与输出安全校验，保持既有契约向后兼容并补充完整单元测试；严格零网络依赖。
  - `crates/cli`：新增 `cmd_export.rs`，在 `main.rs` 注册 `export` 子命令（`html` 与 `demo-html`），补充 CLI 端到端测试。
- **桌面宿主（`src-tauri/`）**：新增 `export.rs`（`ExportState` 与 4 个业务入口及单元测试），扩展 `commands.rs` 与 `lib.rs` 注册 `spawn_blocking` IPC 命令。
- **前端（`src/`）**：新增 `src/components/export/ExportWorkspace.tsx` 与合成导出模块，扩展 `src/lib/tauri.ts`（4 个命令 DTO 与 `export:progress` 监听），更新 `src/App.tsx` 激活 `export` 主导航。
- **文档与门禁**：切片实施验收后同步更新 `openspec/README.md` 与根 `README.md` 状态，并通过 OpenSpec 严格校验、红线审计与全量单测。
