# 设计：三栏离线聊天浏览器与受控媒体懒加载

## 上下文与约束

- 承接 `add-setup-wizard` 落盘的 `<workspace_dir>/config.json`、`accounts/<account_id>/db/` 明文库与 `vault.dpapi`，并复用 M0 `memotrace-core-db`、`memotrace-core-media` 与 `memotrace-core-key`（业务动机与“不做”边界见 `proposal.md`）。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` 强约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 零网络依赖；前端 CSP 禁止放开 `http:`/`https:` 图片或媒体源，外链卡片绝不自动请求远端资源。
  2. 微信 `xwechat_files` / `source_account_dir` 严格只读，SQLite 明文库统一 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = true`，所有解码产物仅写入 `accounts/<account_id>/media-cache/`。
  3. 本切片不涉及进程扫描，不改动 `core-key` `0x0410` 权限边界。
  4. 严禁真实 `wxid`、密钥、`.db`/`.dat`/`.silk` 或 `ffmpeg.exe` 进入仓库；测试与浏览器预览模式一律使用代码合成样本与 `wxid_synthetic_*` 前缀。
  5. `ffmpeg_path` 仅允许读取用户显式配置的本机路径（未配置时传 `None` 诚实走 `FallbackThumbnail`），不自动下载或捆绑二进制。
- 所有 SQLite 查询、DPAPI 解封、文件 I/O 与媒体转码均经 `tauri::async_runtime::spawn_blocking` 执行，不阻塞桌面 UI 主线程。

## 模块边界与数据流

### 1. 核心层最小扩展（`crates/`）

- **`crates/core-db`（只读复用与条件下推）**：
  - **只读连接与元数据复用**：保留 `AccountDb` 既有公开接口与 `Clone` 能力，在内部引入 `Arc<Mutex<ShardHandleCache>>` 缓存各分片已打开的只读 `Connection`（`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = true`）、`TableSchema` 与 `name2id` 映射（打开/复用前核验分片清单一致），并提供显式 `close_connections(&self)` 方法释放全部只读连接句柄。
  - **附属库 SQL 条件下推与缩略图探测**：
    - `hardlink.db`：将 `resolve_hardlink_by_md5` 改为按 `md5` 列 SQL `WHERE` 条件下推替代全表扫描，并新增 `resolve_hardlinks_by_md5(&self, md5: &str) -> Result<Vec<HardlinkAttachment>, DbError>` 返回同 `md5` 多候选（便于区分原图与缩略图）；新增只读辅助 `probe_local_thumbnail_by_md5(&self, md5: &str)` 在 `binding.source_account_dir` 规范化安全边界内探测本地缩略图候选（如 `*_t.dat` 变体，严格防符号链接逃逸与路径穿越）。
    - `media_*.db`：将 `read_voice_silk_blob` 改为按 `session_id`/`local_id`/`server_id` 的 SQL `WHERE` 条件下推，避免整表读取语音 BLOB。
  - **可选会话预览摘要**：为 `ChatSession` 增加向后兼容字段 `#[serde(default)] pub last_message_preview: Option<String>`，读取 `session.db` 时按列存在性可选提取 `summary`/`digest` 文本（缺列返回 `None`）。
- **`crates/core-key`（离线 V2 密钥只读解封辅助）**：
  - 既有 `load_and_verify_vault` 每次均强制校验 `db_storage` 首页且失败会删除保险库，不适用于离线已解密账号的只读媒体浏览；新增只读辅助 `read_vault_metadata_and_v2_key(workspace_dir, account_id)`，仅通过 Windows DPAPI 解封读取脱敏 `VaultMetadata`（用于还原只读 `source_account_dir`）与可选 `Option<OfflineV2MediaKey>`（已实现 `Zeroize + ZeroizeOnDrop`），不暴露数据库主密钥或 Per-DB 密钥，也不执行破坏性删除。
- **`crates/core-media`（安全缓存读取校验）**：
  - 为 `AccountMediaCache` 新增 `read_cached_bytes(&self, cache_key: &str) -> Result<(Vec<u8>, &'static str), MediaError>`：严格校验 `cache_key` 必须符合 `<64位小写hex>.<jpg|png|gif|webp|bmp|wav>` 白名单格式（对齐 `AccountMediaCache` 实际产出后缀，拒绝路径分隔符、`..`、NUL 及其他后缀），仅从当前账号 `media-cache/` 内读取文件字节并返回标准 MIME 类型（`image/jpeg`、`image/png`、`image/gif`、`image/webp`、`image/bmp`、`audio/wav`）。

### 2. 桌面宿主层（`src-tauri/`）

- **公共 `AppError` 抽取（`src-tauri/src/error.rs`）**：将 `setup::SetupErrorDto { code, message, hint }` 抽取为公共 `AppError` 并保留 `pub type SetupErrorDto = AppError;` 向下兼容；新增浏览与媒体诊断码：`ACCOUNT_NOT_ACTIVE`、`DECRYPTED_DB_MISSING`、`ACCOUNT_BUSY`、`SESSION_NOT_FOUND`、`MEDIA_ERROR`、`MEDIA_NOT_FOUND`。
- **可选本机 `ffmpeg_path` 配置与签名兼容（`src-tauri/src/config.rs` & `commands.rs`）**：在 `GlobalConfig` 新增 `#[serde(default)] pub ffmpeg_path: Option<String>`（缺省 `None`，旧版 `config.json` 无损兼容）；保存与加载时校验非空值必须为绝对路径、不含 NUL 且不落入 `xwechat_files`/`db_storage` 路径段。`save_global_config` 保持既有 `Result<GlobalConfig, String>` 返回签名完全兼容，仅当 `workspace_dir`、`active_account_id` 或 `ffmpeg_path` 实际发生变化时触发 `ViewerState` 对应会话失效/释放钩子。
- **短持锁 `ViewerState`、按账号 `ACCOUNT_BUSY` 写锁与在途读排空（`src-tauri/src/viewer.rs` & `setup.rs`）**：
  - 在 `lib.rs` 注册 `ViewerState`，内部以 `Mutex<ViewerStateInner>` + `Condvar` 维护：`session: Option<ViewerSession>`（存 `account_id`、`workspace_dir`、`AccountDb`、`AccountMediaCache`、只读 `Option<PathBuf>` `source_account_dir`、`Option<PathBuf>` `ffmpeg_path`、按需验真缓存 `Option<V2ImageKeySpec>`（`ZeroizeOnDrop`））、按账号隔离的 `busy_accounts: HashSet<String>` 与 `active_readers: HashMap<String, usize>`，并提供 RAII `AccountReadGuard` / `AccountWriteGuard`。
  - **短持锁原则**：`ViewerState` 互斥锁仅在克隆轻量句柄（`AccountDb`、`AccountMediaCache`、`source_account_dir`、`ffmpeg_path`、`Option<V2ImageKeySpec>`）以及增减 `active_readers` / 更新 `busy_accounts` 时短时持有，必须在执行任何 SQLite 查询、文件 I/O、媒体解码或调用 `ffmpeg` 前释放锁；`Drop` 自动递减计数并在归零时 `notify_all()`。
  - **解密前写锁排空与防抢占**：`run_initial_decrypt` 执行前必须先获取目标账号的 `AccountWriteGuard`——若 `busy_accounts` 已包含该 `account_id`，立即拒绝重入并返回 `ACCOUNT_BUSY`；否则将其加入 `busy_accounts`，经 `Condvar` 等待 `active_readers[account_id] == 0`（排空所有在途只读请求），随后调用 `AccountDb::close_connections()` 并 `drop(ViewerSession)`，且整段解密期间持有该写守卫（正常结束或异常退出时由 `Drop` 自动移出 `busy_accounts` 并唤醒等待者）。解密进行中，所有浏览类命令尝试获取 `AccountReadGuard` 时命中 `busy_accounts` 立即返回 `AppError(code = "ACCOUNT_BUSY")`，严禁重建 `ViewerSession` 抢占 Windows 文件锁。
  - **切换账号与配置变更**：`switch_active_account` 及触发 `workspace_dir`/`active_account_id`/`ffmpeg_path` 变化的 `save_global_config` 须显式失效旧 `ViewerSession` 并关闭底层只读连接。
- **后端解码并发限流（`DecodeConcurrencyGuard`）**：基于标准库 `std::sync::{Mutex, Condvar}` 实现无外部依赖的 RAII 有界并发守卫（默认并发上限 `3`），包裹所有图片/WxAM/SILK 缓存未命中解码与 `ffmpeg` 子进程调用，避免快速滚动或大并发触发 CPU/磁盘拥塞。
- **CSP 收紧与媒体放行（`src-tauri/tauri.conf.json`）**：
  - 更新 CSP 为 `"default-src 'self'; img-src 'self' data: blob:; media-src 'self' blob: data:; style-src 'self' 'unsafe-inline'; script-src 'self'"`，补充 `media-src` 以允许前端 `Blob URL` 播放 WAV 音频，同时不开启 `assetProtocol`、不放开任何外部 `http:`/`https:` 源。

### 3. 浏览与媒体 Tauri IPC 契约

延续 `add-setup-wizard` 约定：前端 `invoke` 参数键使用 camelCase，Rust 返回 JSON DTO 字段保持蛇形命名；二进制响应通过 `tauri::ipc::Response` 返回原始字节流，前端通过 `invoke<ArrayBuffer>` 配合 MIME 类型（头像按魔数头嗅探 JPEG/PNG/GIF/WebP/BMP）构造 `Blob URL`。

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `get_viewer_account_context` | 无 | `Result<ViewerAccountContextDto, AppError>` | 获取 `AccountReadGuard` 后校验 `active_account_id` 与明文库存在性，初始化或复用 `ViewerSession`，返回账号摘要、分片数、附属库就绪状态与 `has_ffmpeg_configured`（忙碌账号直接返回 `ACCOUNT_BUSY`） |
| `list_viewer_sessions` | `query: Option<String>` | `Result<Vec<ViewerSessionDto>, AppError>` | 短持锁克隆 `AccountDb` 后返回按 `last_timestamp` 倒序的会话列表（含群标记、本地头像可用标记与可选 `last_message_preview`），支持本地不区分大小写关键字过滤 |
| `get_session_messages` | `input: GetSessionMessagesInput` | `Result<ViewerMessagePageDto, AppError>` | 按 `session_id`、`before: Option<TimelineCursor>` 与有界 `limit`（如 `1..=200`）倒序分页查询并映射为剥离 `aes_key` 的 `Vec<ViewerMessageDto>`、返回 `next_cursor` 与 `has_more` |
| `get_viewer_contact` | `username: String` | `Result<Option<ContactInfo>, AppError>` | 从已复用 `AccountDb` 查询联系人备注/昵称/头像元数据 |
| `get_attachment_metadata` | `md5: String` | `Result<Option<AttachmentMetaDto>, AppError>` | 经 `hardlink.db` SQL 条件下推返回附件相对路径、文件名、字节数与 `exists_locally`（不向前端暴露可任意读取的磁盘绝对路径） |
| `get_contact_avatar` | `username: String` | `Result<tauri::ipc::Response, AppError>` | 从 `head_image.db` 直接读取联系人本地头像原始字节返回（前端 `invoke<ArrayBuffer>` 按魔数头嗅探 MIME 建 `Blob URL`），缺失返回 `MEDIA_NOT_FOUND` |
| `resolve_viewer_image` | `input: ResolveViewerImageInput` | `Result<ResolvedMediaDto, AppError>` | 入参含可选 `md5`、可选 `local_file_stem`（微信 4.x `packed_info_data` 本地文件索引，与 `md5` 至少提供一个）、可选 `timestamp`（辅助定位 `msg/attach/<sess_md5>/<YYYY-MM>/Img/`）、`session_id`、`kind: "image" \| "emoji"` 与 `variant: "thumb" \| "original"`；在 `DecodeConcurrencyGuard` 保护下按需懒解码并命中缓存去重，返回 `{ status, cache_key, mime_type, cache_hit, fallback_reason }` |
| `resolve_viewer_voice` | `input: ResolveViewerVoiceInput` | `Result<ResolvedMediaDto, AppError>` | 在 `DecodeConcurrencyGuard` 保护下优先经 `media_*.db` 条件下推读取 SILK v3 内存 BLOB（缺失回退本地语音文件），进程内直转 24kHz WAV 并命中缓存去重，返回 `cache_key` 与 `mime_type = "audio/wav"` |
| `read_cached_media` | `cache_key: String` | `Result<tauri::ipc::Response, AppError>` | 校验 `<64-hex>.<jpg\|png\|gif\|webp\|bmp\|wav>` 白名单后从当前账号 `media-cache/` 读取二进制字节流返回（前端 `invoke<ArrayBuffer>` 配合 `mime_type` 建 `Blob URL`） |

#### 前端消息 DTO 与 16 分支 `ViewerMessageContentDto` 契约

`get_session_messages` 严禁直接序列化包含 `ParsedContent::Image.aes_key` 的 `RichMessageRecord`；统一在 `src-tauri/src/viewer.rs` 转换为以下脱敏 DTO（Rust 与 TypeScript 严格 1:1 字段对齐）：

- **`ViewerMessagePageDto`**：`{ messages: ViewerMessageDto[], next_cursor: TimelineCursor | null, has_more: boolean }`
- **`ViewerMessageDto`**：
  - `local_id: i64`、`server_id: i64`、`session_id: String`、`sender_id: String`、`sender_name: String`、`is_self: bool`、`timestamp: i64`、`text: String`
  - `shard: String`、`raw_type: i32`、`full_local_type: i64`、`compress_flag: i32`、`was_zstd_compressed: bool`
  - `content: ViewerMessageContentDto`（内部标签 `type` 唯一标识全部 16 种消息类型）
- **`ViewerInfoCardDto`**：`{ category: "red_packet" | "transfer" | "call" | "location" | "mini_program" | "link" | "file" | "emoji" | "unknown", title: string, subtitle: string | null, details: [string, string][] }`
- **`ViewerForwardedItemDto`**：`{ sender_name: string, timestamp_label: string, data_type: number, kind: "text" | "image" | "voice" | "video" | "file" | "link" | "quote" | "merged_forward" | "system" | "emoji" | "red_packet" | "transfer" | "call" | "location" | "mini_program" | "unknown", summary: string, children: ViewerForwardedItemDto[] }`
- **`ViewerMessageContentDto`**（`#[serde(tag = "type", rename_all = "snake_case")]`，彻底剔除 `aes_key`）：

| `type` 标签 | 精确 JSON 字段（snake_case） | 说明与脱敏边界 |
| :--- | :--- | :--- |
| `"text"` | `text: string` | 纯文本正文 |
| `"image"` | `md5: string \| null`, `local_file_stem?: string \| null`, `length: number \| null`, `thumb_length: number \| null` | **严禁包含 `aes_key`**，零密钥流向 WebView；`local_file_stem` 为微信 4.x `packed_info_data` 提取的本地文件索引 stem |
| `"voice"` | `length_ms: number \| null`, `voice_format: number \| null`, `client_msg_id: string \| null` | 语音元数据，播放时按 `session_id`/`local_id`/`server_id` 拉取 |
| `"video"` | `md5: string \| null`, `length: number \| null`, `play_length_sec: number \| null`, `thumb_length: number \| null` | 只读元数据卡片 |
| `"file"` | `file_name: string`, `size_bytes: number \| null`, `ext: string \| null`, `md5: string \| null` | 文件元数据，可按 `md5` 查本地存在状态 |
| `"link"` | `title: string`, `description: string \| null`, `url: string \| null`, `source_name: string \| null`, `card: ViewerInfoCardDto` | 只读展示，不自动请求外链资源 |
| `"quote"` | `text: string`, `quoted_sender: string \| null`, `quoted_content: string`, `quoted_server_id: number \| null`, `quoted_type: number \| null` | 引用消息 |
| `"merged_forward"` | `title: string`, `items: ViewerForwardedItemDto[]`, `truncated_by_depth: boolean` | 合并转发嵌套树与深度截断标记 |
| `"system"` | `text: string` | 系统提示条 |
| `"emoji"` | `md5: string \| null`, `product_id: string \| null`, `local_cache_key: string \| null`, `width: number \| null`, `height: number \| null`, `card: ViewerInfoCardDto` | 仅本地缓存解码，缺失退化为卡片 |
| `"red_packet"` | `card: ViewerInfoCardDto` | 由 `ParsedContent::Card`（`CardCategory::RedPacket`）展开 |
| `"transfer"` | `card: ViewerInfoCardDto` | 由 `ParsedContent::Card`（`CardCategory::Transfer`）展开 |
| `"call"` | `card: ViewerInfoCardDto` | 由 `ParsedContent::Card`（`CardCategory::Call`）展开 |
| `"location"` | `card: ViewerInfoCardDto` | 由 `ParsedContent::Card`（`CardCategory::Location`）展开 |
| `"mini_program"` | `card: ViewerInfoCardDto` | 由 `ParsedContent::Card`（`CardCategory::MiniProgram`）展开 |
| `"unknown"` | `raw_type: number`, `summary: string` | 未知类型或兜底 `CardCategory` 安全降级 |

关键媒体解析与降级链路：
1. **图片分级加载（`variant: "thumb" | "original"`）**：
   - `variant = "thumb"`（消息流气泡默认）：优先通过 `probe_local_thumbnail_by_md5` 与 `resolve_hardlinks_by_md5` 中的缩略图候选定位并解码本地缩略图，缺失时按 `local_file_stem` / `md5` 与 `timestamp` 经 `probe_image_candidates_by_packed_stem` 补齐；若本地无独立缩略图文件，则回退尝试解码原图，避免高频滚动时直接对大原图触发昂贵解帧。
   - `variant = "original"`（用户点击打开大图预览时升级请求）：优先定位原图解码；若为 WxAM（`wxgf`）且未配置 `ffmpeg_path`、容器头损坏或原图缺失，则诚实返回 `FallbackThumbnail`。
2. **动态 V2 密钥解析顺序**：优先复用当前 `ViewerSession` 内已验真 `V2ImageKeySpec` → 若尚未初始化且遇到 V2 容器，先尝试本机 `kvcomm` 目录派生 → 缺失或未命中则调用 `read_vault_metadata_and_v2_key` 提取离线 `Option<OfflineV2MediaKey>` → 强制对当前 V2 `.dat` 样本执行魔数头验真（`resolve_and_verify_v2_key`），验真通过后短持锁回写至 `ViewerSession` 缓存，验真失败则返回明确 `MEDIA_ERROR` 而不产出损坏文件。
3. **WxAM 诚实降级与缩略图解码**：当 `decode_image_file_cached` 返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }` 时，若 `thumbnail_path` 存在且为本地加密 `.dat` 缩略图，后端将其以 `thumbnail_path: None`（防递归）交由 `AccountMediaCache` 解码落盘并作为缩略图 `cache_key` 返回，同时保持 `status = "fallback_thumbnail"` 与完整 `fallback_reason`；若无本地缩略图则返回 `cache_key: None` 供前端展示诚实降级提示。

### 4. React 三栏前端架构（`src/`）

- **主导航与全宽全高容器（`src/App.tsx`）**：将“聊天浏览（`chat`）”迁入 `PRIMARY_NAV`；当 `activeNav === "chat"` 时，右侧 `main` 切换为 `flex-1 min-w-0 h-full overflow-hidden flex`（取消 `overflow-y-auto p-6` 与 `mx-auto max-w-4xl`），将唯一垂直滚动权交给会话列表与虚拟消息流，避免双滚动条。
- **核心组件拆分（`src/components/viewer/`）**：
  - `ChatViewerWorkspace.tsx`：顶层协调容器，负责账号上下文加载、无账号/缺库/`ACCOUNT_BUSY` 空态与提示引导、全局单实例音频控制器、前端有界媒体懒加载并发队列及会话/账号切换时的 `Blob URL` 生命周期回收。
  - `SessionListPane.tsx`：中左栏（固定宽度 `w-72`/`w-80`），提供本地关键字搜索、会话头像懒加载、群聊徽标、时间与可选预览摘要展示；会话数较大时同样启用 `@tanstack/react-virtual`。
  - `MessageStreamPane.tsx`：中右栏（`flex-1 min-w-0 flex flex-col`），顶栏展示会话标题与加载状态，主体基于 `@tanstack/react-virtual` 实现倒序分页反转正序展示与动态高度测量（`getItemKey` 使用 `${msg.shard}:${msg.local_id}:${msg.server_id}`，节点绑定 `measureElement`），顶部接近阈值触发向上加载历史消息，底部在非吸底状态显示“回到底部”按钮。
  - `MessageBubble.tsx` & `MessageCardView.tsx`：按 `ViewerMessageContentDto.type` 16 分支判别联合完整渲染全部消息类型；图片/Emoji 通过 `IntersectionObserver` 进入可视区后入队并发限流器，消息流默认请求 `variant = "thumb"`，语音条绑定单实例播放控制器，链接/卡片严格只读无外连，未知类型保留 `raw_type` 与 `summary`。
  - `MessageDetailModal.tsx`：合并转发递归树弹窗/侧栏（渲染 `ViewerForwardedItemDto.children` 与 `truncated_by_depth` 提示）、图片大图预览（打开时升级请求 `variant = "original"`，清晰展示原图或 `FallbackThumbnail` 降级徽标及原因）与消息技术元数据面板。
- **向上翻页 Scroll Anchoring、并发限流与 `Blob URL` 生命周期**：
  - prepend 历史页前，记录当前视口最顶部可见虚拟项 key 及相对偏移（`anchorStart - scrollTop`），并设置 `isLoadingOlder` 防抖锁；新数据合并后在 `useLayoutEffect` 中按新索引测量位置校正 `scrollTop`，确保可视内容不发生跳动。
  - 前端媒体懒加载队列限制最大并发请求数（默认 `4`），并绑定递增请求代际号（`requestGenerationRef`），切换会话或账号时清空待发队列、丢弃迟到异步响应；通过受控 `BlobUrlPool`（`invoke<ArrayBuffer>` 配合 `mime_type`/头像魔数头嗅探构建 `Blob URL`，维护容量上限）在淘汰、切换会话/账号及组件卸载时统一调用 `URL.revokeObjectURL`，防止 WebView2 内存泄漏。
- **`!isDesktopHost()` 纯浏览器预览模式（`src/lib/tauri.ts`）**：
  - 扩展 `wxid_synthetic_*` 合成会话与消息数据，严格对齐 `ViewerMessageDto` / 16 种 `ViewerMessageContentDto` 契约（含多层 `MergedForward`、合成缩略图与原图预览、`FallbackThumbnail` 降级示例与合成短 WAV 音频），确保 `npm run dev` 在浏览器中亦可直观验收三栏排版、虚拟滚动与富消息交互。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 前端消息 DTO 结构 | **独立脱敏 `ViewerMessageDto` + 16 分支内部标签 `ViewerMessageContentDto`（剥离 `aes_key`）** | **直接暴露 `core-db::RichMessageRecord`**：会向 WebView 泄漏 `ParsedContent::Image.aes_key`，且 `MessageKind::Unknown(i32)` 与 `ParsedContent::Card(InfoCard)` 的默认外部标签 JSON 结构不利于前端单分支类型收窄 |
| 本地媒体送达通道 | **受控二进制 IPC（`tauri::ipc::Response` + 前端 `invoke<ArrayBuffer>` 构 `Blob URL`）+ CSP `media-src 'self' blob: data:`** | **方案 B（Tauri `assetProtocol` + 动态 `scope`）**：用户可动态切换 `workspace_dir`，无法静态限定安全 `scope`，且 Windows WebView2 需在 CSP 放开 `asset.localhost` 本地 HTTP 源；本切片仅承载中小体积头像/图片/WAV，受控二进制 IPC 安全边界最窄、无绝对路径暴露；大视频流式 Range 播放留待后续专项评估 |
| 句柄复用与并发写锁 | **短持锁 `ViewerState` + `AccountDb` 内部 `Arc<Mutex<ShardHandleCache>>` + 按账号 `AccountReadGuard`/`AccountWriteGuard`（`ACCOUNT_BUSY`）** | **仅写前单次 `clear()` 无忙碌状态**：在途读未排空或解密进行中前端再次请求会立即重建 `ViewerSession` 抢占 Windows 文件锁，导致 `core-crypto` 原子替换失败；**长持全局大锁**：会令耗时解码或 SQLite 查询阻塞其他并发请求 |
| 图片加载与并发限流 | **`variant: "thumb" \| "original"` 分级 + 后端 `DecodeConcurrencyGuard(3)` + 前端并发队列 `(4)`** | **消息流直解原图且无并发上限**：快速滚动会同时触发大量大图/WxAM 解码与 `ffmpeg` 子进程，造成 CPU/I/O 抖动 |
| 离线 V2 图片密钥来源 | **优先本机 `kvcomm`，缺失回退只读解封 `vault.dpapi` 的 `Option<OfflineV2MediaKey>` + 样本魔数头校验** | **复用 `load_and_verify_vault`**：离线备份目录不在场时强制校验 `db_storage` 首页会报错甚至删除有效保险库，不符合纯只读浏览场景 |
| 公共错误结构与配置兼容 | **抽取 `AppError`（保留 `SetupErrorDto` 别名），`save_global_config` 保持 `Result<GlobalConfig, String>` 兼容** | **更改既有 `save_global_config` 返回签名**：会不必要地破坏既有配置页与单测调用约定 |

## 风险与权衡

- **[风险] Windows 只读 SQLite 句柄锁死后续解密原子替换或解密期并发重建连接** → **缓解**：通过按账号隔离的 `AccountReadGuard`/`AccountWriteGuard` 在解密前排空在途读、关闭并 `drop` 连接，且解密全程标记 `busy_accounts` 使并发浏览与重入解密立即返回 `ACCOUNT_BUSY`，在 `src-tauri` 单测中覆盖“在途读排空 + 解密期拒绝重入/浏览 + 原子替换成功”闭环。
- **[风险] 图片/头像延迟加载导致虚拟列表高度抖动与 Scroll Anchoring 偏移** → **缓解**：消息流默认仅加载 `"thumb"` 变体并预设固定纵横比占位容器绑定 `measureElement`，prepend 历史消息采用锚点项 `key` 与 `useLayoutEffect` 精确校正 `scrollTop`，并加顶部加载防抖锁。
- **[风险] 快速滚动引发解码风暴与 `Blob URL` 内存增长** → **缓解**：后端 `DecodeConcurrencyGuard(3)` 与前端并发队列 `(4)` 双向限流，切换会话/账号丢弃过期请求，并通过有界 `BlobUrlPool` 在淘汰与卸载时统一 `URL.revokeObjectURL`。
- **[风险] 大视频文件无法在内存二进制 IPC 中流式播放** → **缓解**：明确限定本切片对 `Video` 消息仅展示时长、大小、扩展名与本地存在性只读卡片，不在本切片引入视频解码或宽泛 `assetProtocol`。
