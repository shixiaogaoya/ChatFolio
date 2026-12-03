# 设计：微信本机账号实时自动同步与聊天界面无感刷新

## Context

本设计承接 `add-wal-fastsync` 交付的两阶段锁外准备接口（`prepare_account_sync` / `commit_prepared_account_sync`）、`.cfpatch` 自愈保护与 `DerivedDbKeyCache`，在其上构建面向桌面端的被动只读实时监听与无感浏览刷新链路（动机见 `proposal.md` - `Why`）。系统红线约束：
1. `notify` 文件监听依赖仅允许引入 `src-tauri/Cargo.toml`，严禁污染 `crates/core-*`。
2. 微信 `xwechat_files` 目录全程严格只读，绝不加写锁、不注入进程。
3. 所有状态 DTO、IPC 事件与前端状态严禁包含任何密钥明文或未经脱敏的敏感凭据。

## Goals / Non-Goals

**Goals:**
- 本机账号启动后默认进入受控实时监听，低延迟捕获 `session.db` / `message_*.db` 及其 `-wal` 变化并在前端无感呈现新消息。
- 后台实时同步不与手动同步/媒体清理争锁、不销毁活跃视频流令牌，也不清空正在浏览的媒体池、语音播放与灯箱弹窗。
- 在高频连发写入、NTFS 元数据延迟、Per-DB 新分片缺 Key 及新媒体文件晚到等边界下保持稳定自愈。

**Non-Goals:**
- 不实现系统托盘常驻、开机自启与 Windows 桌面弹窗通知。
- 不实现向微信端发送消息等写入行为。

## Decisions

### 1. 监听拓扑：Windows `ReadDirectoryChangesW` 驱动 + 轻量元数据兜底轮询

- **选定方案**：在 `src-tauri/src/live_sync.rs` 构建 `LiveSyncManager`（托管于 `app.manage`），通过 `notify::RecommendedWatcher` 监听当前本机激活账号 `db_storage` 目录（只关注核心目录/文件名 `session`、`message`、`contact`、`hardlink`、`media` 的 `.db` 与 `-wal` 变更，忽略检索/日志等无关文件变化），同时配合轻量周期性元数据兜底巡检（例如每 4–5 秒调用一次纯只读的 `fs::metadata` 对比或 `inspect_account_sync_diff` 轻量比对），用于弥补 Windows NTFS 在微信句柄常开时偶发丢失或延迟推送修改事件的场景。
- **替代方案及放弃原因**：纯 `notify` 监听在微信长期保持文件句柄打开并仅写文件缓存区时可能偶发延迟；纯高频 500ms 轮询则会带来无谓持续磁盘遍历。两者结合既能保持亚秒级响应，又能保证最终一致性。
- **防抖、单飞与退避策略**：
  - 收到首个变更信号后开启防抖窗口（默认 `800ms`，连续写入重置计时器并设最大等待上限 `2500ms` 防饿死），到期后进入单飞（single-flight）执行槽；执行期间新到达的信号仅置位 `dirty = true`，当前轮次结束后立即衔接下一轮。
  - 若 `prepare_account_sync` 命中 `SourceModifiedDuringDecrypt`，按有界指数退避（如 `400ms → 800ms → 1600ms → 3000ms`）重调度；连续失败达到上限后回落正常监听与兜底巡检并在状态中标记简要脱敏警告，绝不覆盖既有可用明文库。

### 2. 非侵入式并发协同：保活 `video_streams` 与锁让步策略

- **新增 `ViewerState::try_acquire_live_swap_guard(account_id)`**：
  - 与 `acquire_write_guard`（手动全量/增量解密与清理缓存使用）相比，`try_acquire_live_swap_guard` 在进入时检查 `busy_accounts.contains(account_id)`，若已有手动任务占锁则立即返回 `Ok(None)` 让步；
  - 获取 `busy_accounts` 标志并等待 `active_readers` 归零后，仅关闭并移除 `ViewerSession` 中的 `AccountDb` 连接句柄，**显式保留 `video_streams` 令牌注册表**，使正在播放本地 MP4 视频的 `<video>` 流请求不受影响；同时释放守卫前保持与既有写守卫一致的不变式（不打破 `FtsState -> ViewerState` 锁序）。
- **两阶段流水线与密钥缓存作用域**：
  - `LiveSyncSessionCache` 在内存持有 `DerivedDbKeyCache`（`ZeroizeOnDrop`），以及上次验证通过的脱敏 `VaultMetadata` 路径信息。常规已有分片的 WAL 增量准备直接命中缓存中的 `DerivedDbKeys`，彻底免除 256,000 轮 PBKDF2 重复开销与重复解封 `vault.dpapi`；仅当缓存未命中（如首次启动或发现新分片）时才临时调用 `load_and_verify_vault` 并立即释放临时 `KeySet`。
  - 当用户点击暂停、切换激活账号、修改 `workspace_dir` 或触发 `RunEvent::Exit` 退出应用时，立即取消在途任务、丢弃 `notify` Watcher 并显式 `clear()` 擦除 `DerivedDbKeyCache`。

### 3. 解耦 `fts.db` 更新：消息先上屏，索引延迟合并追平

- **选定方案**：`live_sync` 提交明文库更新后不立即触发 `fts.db` 写入，而是立即推送 `sync:live-updated` 给前端让消息在聊天窗口秒级呈现；同时刷新一个延迟合并定时器（如静默 `15s` 无新消息到达且距上次建索引超过冷却期时，发起一次只读 `sync_fts_index(rebuild: false)` 增量追加）。
- **替代方案及放弃原因**：若每条微信消息都立刻同步写入 `fts.db`，不仅要反复获取 `FtsState` 排他守卫阻塞用户实时搜索，还会因频繁写入放大盘上 WAL。延迟合并使高频聊天场景下多次消息合并为一次低成本批量追加；若触发时恰逢用户正在检索或手动同步（`FTS_INDEX_BUSY` / `ACCOUNT_BUSY`），安全顺延至下一窗口重试。

### 4. 账号适用性状态机与生命周期钩子

- 状态枚举 `LiveSyncStateKind`：`watching` | `syncing` | `paused` | `unsupported_source` | `source_unavailable` | `needs_rescan` | `error`。
- 资格判定函数 `evaluate_live_sync_eligibility` 检查：
  1. `GlobalConfig.live_sync_enabled == false` → `paused`；
  2. 账号不存在 `vault.dpapi`（含 `plaintext_import`）或 `source_kind == AccountSourceKind::OfflineDirectory` → `unsupported_source`；
  3. 源 `db_storage` 目录不可读或路径校验不通过（`ensure_no_workspace_overlap`） → `source_unavailable`；
  4. 其余本机关联账号（`LocalProcess`、`ManualImport`、`ExternalProvider` 且 `db_storage` 存在可读） → `watching`。
- 生命周期联动的 4 个入口：Tauri `.setup` 启动初始化、配置变更（`save_global_config` / `switch_active_account`）、向导或手动同步完成（`run_initial_decrypt` / `run_incremental_sync`）与 `RunEvent::Exit` 优雅停机。

### 5. 前端信息架构收口与无感增量刷新（`App`、`SyncManagerWorkspace` & `ChatViewerWorkspace`）

- **「同步管理」主导航与总控兜底收口**：
  - `App.tsx` 侧边栏 `PRIMARY_NAV` 将原「增量同步」更名为「同步管理」，避免与实时同步割裂成两套并列入口；
  - `ChatViewerWorkspace` 顶栏仅保留轻量实时同步状态胶囊与一键暂停/恢复开关，遇 `needs_rescan` / `error` / `source_unavailable` 等异常状态时点击直跳「同步管理」页；
  - `SyncManagerWorkspace` 顶部重构为**实时同步总控卡**（显示实时监听状态、一键暂停开关与最近同步时间戳），将原手动增量同步收束为同卡片次级按钮 **「立即全库同步」**（覆盖附属库全库同步、暂停期间手动刷新及离线目录刷新），下方保留折叠高级区（强制全量重解与 FTS 全量重建）、逐库变更明细及媒体缓存统计清理。
- **`sync:live-updated` 增量消费逻辑**：
  - 仅在 `event.account_id === activeAccountId` 时触发刷新；当发生短时提交窗口撞车返回 `ACCOUNT_BUSY` 时，前端静默退避约 `150ms` 重试最多 2 次，避免一闪而过的报错横幅。
  - **会话列表原地刷新**：调用 `listViewerSessions(null)` 原地合并新会话状态（保留 `selectedSessionId`、`searchQuery`、`avatarPool` 与列表滚动位置），为非当前选中且摘要/最后时间发生更新的会话打上轻量“未读新同步提示点”（切换查看该会话后清除）。
  - **当前会话尾游标增量追加**：若 `messagesRef.current` 非空，取最后一条消息作为 `anchor` 调用 `getSessionMessagesAround({ session_id, anchor, before: 0, after: 50 })`，按 `getViewerMessageKey` 去重后追加到 `messages` 末尾（若当前会话原本为空或刚建立首条消息则回退拉取首页），**全程保留 `messageMediaPool`、`voiceState` 播放进度、`activeLightboxId`、`activeVideoMessage` 与 `detailModal`**；仅当本次变更涉及 `contact.db` 映射变化时更新会话展示名称，不粗暴清空整个媒体池。
  - **智能滚动与提示胶囊**：若 `MessageStreamPane` 当前处于 `isNearBottom && !hasNewer`，新消息追加后自动吸底；若用户正在向上翻看历史或查看锚点上下文，则保持 `scrollTop` 不动并展示「↓ 有 N 条新消息」胶囊（点击后跳转最新并清除计数）。
  - **新到媒体温和重试**：刚写入的微信图片或语音消息有时 `.dat` 文件或缩略图晚几十到数百毫秒落盘；对于最新同步消息的 `MEDIA_NOT_FOUND` 瞬态未就绪，前端标记短时可重试状态并在短暂延迟后允许自动再试一次或保留手动点击重试。

## Risks / Trade-offs

- **[Risk] 微信将大量消息跨分片一次性 checkpoint 或切换到全新 `message_N.db` 分片** → **Mitigation**：单库失配由 `add-wal-fastsync` 自动无缝回退整库原子解密；遇到微信 4.2 Per-DB Key 新建分片缺密钥时，`allow_missing_keys = true` 保证旧分片照常实时更新，同时状态切至 `needs_rescan` 提示用户一键重扫 Key。
- **[Risk] 用户在配置向导或切换目录时更改 `workspace_dir` 或触发手动清理** → **Mitigation**：`save_global_config` 与 `switch_active_account` 显式通知 `LiveSyncManager::reconfigure()` 停止旧路径监听并擦除缓存；`run_incremental_sync` / `clean_media_cache` 仍通过 `busy_accounts` 占优，实时同步自动让步。
- **[Risk] 纯浏览器预览模式与桌面事件契约漂移** → **Mitigation**：在 `src/lib/tauri.ts` 共享同一组 `LiveSyncStatusDto` / `LiveSyncUpdatedEventDto` 类型定义，并在 `!isDesktopHost()` 模式下提供基于 `wxid_synthetic_*` 的合成“模拟收到新消息”演示触发器与状态切换。
