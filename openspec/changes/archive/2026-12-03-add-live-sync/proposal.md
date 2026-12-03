# 提案：实现微信本机账号实时自动同步与聊天界面无感刷新

## Why

完成 `add-wal-fastsync` 后，底层已具备毫秒级 WAL 增量快路径与两阶段锁外准备能力，但当前桌面端仍需用户手动切至“增量同步”工作台点击按钮才会同步新消息，且刷新会触发全量媒体池清空、语音中断与灯箱关闭。为让微信 PC 4.x 收到新消息后在应用内自动、低干扰地即时上屏，本切片构建默认开启的被动只读监听调度引擎、非侵入瞬时切换守卫与聊天界面增量无感刷新闭环。

## What Changes

- **`src-tauri/src/config.rs` 全局配置向后兼容扩展**：
  - 在 `GlobalConfig` 新增持久化字段 `live_sync_enabled: bool`（通过 `#[serde(default = "default_true")]` 反序列化，历史配置缺省视为 `true`），确保应用启动后对符合条件的新老本机账号默认开启实时同步，同时支持界面一键暂停/恢复并持久保存。
- **`src-tauri/src/viewer.rs` 非侵入式实时切换守卫**：
  - 新增不销毁 `video_streams` 令牌的 `try_acquire_live_swap_guard(account_id)`：若同账号正在执行手动同步/首次解密/缓存清理（`busy_accounts` 忙碌）则直接返回 `Ok(None)` 自动让步，否则等待在途只读 DB 请求归零、关闭并释放 `ViewerSession` 连接句柄后执行瞬时切换，确保正在播放的本地视频不断流。
- **`src-tauri/src/live_sync.rs` 被动只读监听、防抖单飞与延迟 FTS 引擎**：
  - 仅在 `src-tauri` 层引入安全 Rust 文件监听 `notify`（Windows `ReadDirectoryChangesW`），叠加轻量元数据兜底轮询（应对 NTFS 句柄常开时 `mtime` 更新延迟），仅聚焦核心聊天库（`session/session.db`、`message/message_*.db`、`contact/contact.db`、`hardlink/hardlink.db`、`media/media_*.db` 及对应 `-wal`）。
  - 实现防抖（默认 `800ms`）、单飞合并（single-flight）与 `SourceModifiedDuringDecrypt` 有界指数退避重试；锁外调用 `prepare_account_sync`（启用 `allow_missing_keys` 放行已知分片并标记 `missing_key_dbs`），复用 `DerivedDbKeyCache` 并在暂停、切号、切换工作区或应用退出时立即 `clear()` 擦除。
  - 自动评估账号资格：仅具备 `vault.dpapi`、非 `OfflineDirectory`、非 `plaintext_import`、源 `db_storage` 存在且通过路径重叠校验的本机账号自动进入 `watching`；离线目录/明文直导进入 `unsupported_source`，源目录缺失进入 `source_unavailable`，Per-DB 新分片缺失密钥进入 `needs_rescan`。
  - 与 `fts.db` 更新解耦：消息落盘后立刻推送 `sync:live-updated` 给前端上屏，FTS 增量追加延迟合并（默认静默 `15s` 后异步追平，遇 `FTS_INDEX_BUSY` / `ACCOUNT_BUSY` 安全延期）。
- **`src-tauri/src/{commands.rs, lib.rs, setup.rs, sync.rs}` IPC 与生命周期集成**：
  - 新增 `get_live_sync_status`、`set_live_sync_enabled`、`trigger_live_sync_now` 3 个 IPC 命令及 `sync:live-status`、`sync:live-updated` 事件；在启动（`.setup`）、`switch_active_account`、`save_global_config`、`run_initial_decrypt`、`run_incremental_sync` 与应用退出钩子联动管理监听状态。
- **`src/` 前端无感增量刷新与「同步管理」收口 UI**：
  - 将 `App.tsx` 主导航与 `SyncManagerWorkspace` 由「增量同步」更名为「同步管理」：顶部主区域重构为**实时同步总控卡**（一键暂停/恢复、监听状态、最近自动同步时间与新分片缺 Key 诊断提示），原手动增量刷新收束为同卡片内的次级按钮 **「立即全库同步」**，并保留折叠高级区（强制全量重解、FTS 全量重建）、逐库变更明细及下方媒体缓存治理。
  - 在 `ChatViewerWorkspace` 顶栏提供轻量实时同步状态胶囊与一键暂停/恢复开关（遇到 `needs_rescan` 等异常状态时点击直跳「同步管理」页处理）。
  - `ChatViewerWorkspace` 监听 `sync:live-updated`：原地更新 `SessionListPane`（保留选中态、搜索词、头像缓存与滚动位置，对非当前激活的新消息会话展示轻量新消息提示点），并对当前打开会话按末尾消息游标增量调用 `getSessionMessagesAround(before: 0, after: N)` 去重追加新消息，**绝不清空 `BlobUrlPool`、不停止语音播放、不关闭图片灯箱/视频播放器/详情弹窗**；短时遇到 `ACCOUNT_BUSY` 时静默退避 150ms 重试。
  - 结合 `MessageStreamPane` 的 `isNearBottom` 状态：在底部且无未加载更新页时自动滚底，翻看历史时保持视口锚点不动并浮现「↓ 有 N 条新消息」跳转胶囊；新消息关联的本地 `.dat` 媒体若短暂未落盘支持延迟轻量重试；`!isDesktopHost()` 浏览器预览模式降级为 `wxid_synthetic_*` 合成状态与模拟来信演示。
- **明确不做的边界**：
  - 严禁向微信 `xwechat_files` 写入或注入进程；不支持通过 ChatFolio 向微信发送/回复消息（单向只读备份浏览）。
  - 不包含系统托盘后台常驻、开机自启与 Windows 桌面弹窗通知（可留待后续独立切片）。

## Capabilities

### New Capabilities

- `live-sync`: 微信本机账号自动监听调度、两阶段非侵入切换与延迟 FTS 合并、实时同步控制 IPC 及前端聊天窗口无感增量刷新契约

### Modified Capabilities

<!-- 无：所有跨切片复用的底层 WAL 快路径与恢复契约均已在 `add-wal-fastsync` 中定义于 `sqlcipher-decrypt` -->

## Impact

- **`src-tauri`**：`Cargo.toml` 新增 `notify` 依赖（仅限桌面宿主层，严格隔离于 `crates/core-*` 之外）；新增 `src-tauri/src/live_sync.rs`，更新 `config.rs`、`viewer.rs`、`setup.rs`、`sync.rs`、`commands.rs` 与 `lib.rs` 并补充集成单测。
- **`src/`**：扩展 `src/lib/tauri.ts` 与合成演示模块，更新 `App.tsx`、`ChatViewerWorkspace.tsx`、`MessageStreamPane.tsx`、`SessionListPane.tsx` 与 `SyncManagerWorkspace.tsx`。
- **不触碰模块**：`crates/core-*` 与 `crates/cli` 不引入任何监听或网络依赖。
