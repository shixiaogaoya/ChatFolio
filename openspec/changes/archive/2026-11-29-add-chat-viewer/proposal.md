# 提案：实现三栏离线聊天浏览器与媒体懒加载

## Why

`add-setup-wizard` 已打通多账号探测、三通道密钥验真入库（`vault.dpapi`）与首次并行只读解密（产物落盘于 `accounts/<account_id>/db/`），`core-db` 与 `core-media` 也已具备跨分片读取、富消息解析及本地媒体离线解码底座，但桌面端尚无聊天浏览入口，用户无法在本地查看已解密的会话列表、聊天记录与图片/语音内容。本切片作为 M2 浏览检索阶段的首个小切片，交付纯离线三栏聊天浏览器与按需媒体懒加载闭环。

## What Changes

- **三栏离线聊天浏览与虚拟滚动分页**：
  - 在 `src/App.tsx` 将“聊天浏览（`chat`）”接入主导航并切换为全宽全高 `overflow-hidden` 容器（去除外层 `p-6` 与 `max-w-4xl`，避免双滚动条）；左侧保留主导航栏，中左栏为本地会话列表（按最新时间排序、群聊标记、本地头像、可选预览摘要与本地关键字过滤），中右栏为基于 `@tanstack/react-virtual` 的倒序游标分页消息流（动态高度测量与向上翻页 Scroll Anchoring），辅以可选详情侧栏/弹窗。
  - 无激活账号或明文库缺失时提供清晰只读空态并引导跳转“引导与账号（`wizard`）”页；在 `!isDesktopHost()` 浏览器预览模式扩展覆盖全部 16 种消息类型的 `wxid_synthetic_*` 只读合成演示数据。
- **全量 16 种富消息只读渲染与合并转发递归展开**：
  - 后端通过专用脱敏 `ViewerMessageDto` 与采用内部标签（`#[serde(tag = "type", rename_all = "snake_case")]`）的 16 分支 `ViewerMessageContentDto` 向前端输出消息，彻底剥离 `ParsedContent::Image.aes_key`，确保零密钥明文流向 WebView。
  - 完整覆盖 `core-db` 全部 16 种 `MessageKind`：`Text`、`System`、`Quote`、`Link`（仅展示摘要，不自动外连加载远端资源）、`Image`、`Emoji`（仅读本地缓存，缺失降级为元数据卡片）、`Voice`、`Video`、`File`（展示时长/大小/扩展名及 `hardlink.db` 本地只读状态）、`MergedForward`（气泡摘要 + 详情弹窗/侧栏按安全深度上限递归渲染 `ForwardedItem.children` 及深度截断提示）、`RedPacket`/`Transfer`/`Call`/`Location`/`MiniProgram` 只读信息卡片以及 `Unknown`（保留原始类型码与可读摘要降级）。
- **受控二进制 IPC 本地媒体懒解码、分级加载与诚实降级**：
  - 采用 Tauri v2 受控二进制响应（`tauri::ipc::Response`，前端以 `invoke<ArrayBuffer>` 配合 MIME 类型/头像魔数头嗅探构造 `Blob URL`）+ 有界 `Blob URL` 生命周期管理（切换会话/账号或组件卸载时 `URL.revokeObjectURL`）送达本地头像（`head_image.db`）、V1/V2/WxAM 图片及 SILK→WAV 语音；`src-tauri/tauri.conf.json` 仅补充 `media-src 'self' blob: data:`，暂不放开 `assetProtocol`，前端全程不接触本地磁盘绝对路径。
  - 图片按 `variant: "thumb" | "original"` 分级懒解码：消息流卡片默认请求 `"thumb"`（优先本地缩略图，缺失回退原图），大图预览升级请求 `"original"`；前后端均实施有界解码并发限流并按内容 `SHA-256` 去重缓存。离线 V2 图片优先尝试本机 `kvcomm` 派生，缺失时回退已保存 `vault.dpapi` 中的 `v2_media_key`（经样本魔数头验真后缓存于当前会话内存）；WxAM（`wxgf`）原图未配置 `ffmpeg`、头损坏或原图缺失时诚实展示 `FallbackThumbnail`（支持解码本地缩略图）与明确原因，绝不联网微信 CDN；语音点击按需从 `media_*.db` 内存 BLOB 转 24kHz WAV 并提供单实例 `<audio>` 互斥播放。
- **后端只读连接复用、按账号 `ACCOUNT_BUSY` 并发写锁与 `AppError` 公共化**：
  - 优化 `core-db`：`AccountDb` 复用只读 `Connection` / `TableSchema` / `name2id`、`resolve_hardlink_by_md5` 与 `read_voice_silk_blob` 下推 SQL `WHERE` 条件并补充多候选/本地缩略图只读探测、可选读取 `session.db` 预览摘要（向下兼容）。
  - 在 `src-tauri` 抽取公共脱敏 `AppError { code, message, hint }`（完全兼容既有 `SetupErrorDto` 前端契约，并保留 `save_global_config` 的 `Result<GlobalConfig, String>` 既有返回签名），引入短持锁 `ViewerState` 按账号维护 `ACCOUNT_BUSY` 写锁与在途只读请求排空（RAII `AccountReadGuard` / `AccountWriteGuard`），在 `run_initial_decrypt`、`switch_active_account` 或配置变更（`workspace_dir`/`active_account_id`/`ffmpeg_path`）前排空并释放对应 `AccountDb` 连接，防止解密期重建会话或 Windows 文件句柄锁冲突。
  - 在 `GlobalConfig` 预留可选向后兼容字段 `ffmpeg_path: Option<String>`（`#[serde(default)]`，缺省 `None`）供本机显式指定已有 `ffmpeg` 路径测试 WxAM 解帧；绝不自动下载、捆绑或向源码树提交任何 `ffmpeg` 二进制。
- **明确不做的边界**：
  - 不包含独立 `fts.db` CJK 预分词全文检索与跨会话消息搜索页（归属 `add-fts-search`）；
  - 不包含日常一键增量解密同步、增量游标管理与媒体缓存统计清理页（归属 `add-sync-manager`）；
  - 不包含离线 `file://` 分片 HTML 导出、Markdown 与游标 JSON 导出（归属 `add-html-export`、`add-data-export`）；
  - 不包含 CI 下载校验 LGPL `ffmpeg` sidecar 打包（归属 `add-ffmpeg-ci`）与签名自动更新/安装包分发（归属 `add-auto-updater`、`add-release-bundle`）；本切片也不开启 Tauri `assetProtocol` 或实现大视频流式解码播放。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `message-db` 与 `media-decode` 能力域上新增桌面三栏浏览与受控媒体送达契约 -->

### Modified Capabilities

- `message-db`: 新增桌面三栏聊天浏览所需的只读句柄/元数据复用与写前释放约束、`hardlink.db` 与 `media_*.db` 条件下推及缩略图只读探测、可选会话预览摘要，以及跨分片倒序游标分页、16 种富消息只读渲染与 `MergedForward` 递归展示契约
- `media-decode`: 新增桌面端受控二进制 IPC 本地媒体懒解码与送达契约（`tauri::ipc::Response` + 前端 `Blob URL` 生命周期 + CSP `media-src`，不启用 `assetProtocol`）、离线 V2 密钥只读解封复用、可选本机 `ffmpeg_path` 兼容配置，以及 `FallbackThumbnail` 降级呈现与单实例 SILK→WAV 播放契约

## Impact

- **核心层（`crates/`）**：
  - `crates/core-db`：补充只读分片句柄/Schema/`name2id` 缓存复用、`hardlink.db`（按 `md5` SQL 条件下推与多候选/缩略图回退探测）与 `media_*.db`（SQL 条件下推）优化、可选会话摘要字段及合成库单测（零网络依赖、源目录只读）。
  - `crates/core-key`：补充仅只读解封当前账号 `vault.dpapi` 元数据与可选 `Option<OfflineV2MediaKey>` 的内存辅助（复用 `Zeroize + ZeroizeOnDrop` 擦除，供离线无 `db_storage` 场景浏览历史媒体，不触碰 `0x0410` 扫描或 HMAC 写入校验红线）。
  - `crates/core-media`：补充严格按内容哈希与扩展名白名单校验读取 `media-cache/` 的安全辅助与单测（不改 V1/V2/WxAM/SILK 核心解码算法，零网络依赖）。
  - 不触碰 `crates/core-crypto`、`crates/core-export` 及根 `Cargo.toml` Lint 规则。
- **桌面宿主（`src-tauri/`）**：`src-tauri/Cargo.toml` 已包含 `memotrace-core-media` 无需新增外部依赖；新增公共 `error.rs`（`AppError`）与 `viewer.rs`（`ViewerState` 及浏览/媒体 IPC 业务逻辑），扩展 `config.rs`（可选 `ffmpeg_path`）、`setup.rs`（切账号/解密前释放 `ViewerState` 句柄）、`commands.rs`/`lib.rs` 注册浏览命令，并在 `src-tauri/tauri.conf.json` 的 CSP 补充 `media-src 'self' blob: data:`。
- **前端（`src/` & `package.json`）**：在 `package.json` 引入 `@tanstack/react-virtual`；扩展 `src/lib/tauri.ts` 浏览与二进制媒体 IPC 封装及全类型 `wxid_synthetic_*` 演示数据；新增三栏聊天浏览组件族并在 `src/App.tsx` 激活 `chat` 主导航。
- **文档与红线**：实施完成后同步更新 `openspec/README.md` 与根 `README.md` 状态；不修改 `.github/workflows/ci.yml`，严禁提交真实隐私样本或 `ffmpeg` 二进制。
