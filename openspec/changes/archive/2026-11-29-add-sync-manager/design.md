# 设计：日常一键增量同步编排与媒体缓存统计清理

## 上下文与约束

- 承接 `add-db-decrypt`（`DecryptAccountOptions`、`DecryptManifest`、`decrypt_account`）、`add-setup-wizard`（`ensure_no_workspace_overlap`、`load_and_verify_vault`）、`add-chat-viewer`（`ViewerState::acquire_write_guard`、`AccountMediaCache`）与 `add-fts-search`（`FtsState`、`FtsIndex` 增量追加与原子全量重建），业务目标与不做边界见 `proposal.md`。
- 严格遵守 `AGENTS.md` 五条红线与根 `Cargo.toml` 强约束（`unsafe_code = "deny"`、`clippy::unwrap_used = "deny"`、`clippy::expect_used = "deny"`、`clippy::pedantic = "warn"`）：
  1. `crates/core-*` 与 `crates/cli` 严格零网络依赖。
  2. 微信 `xwechat_files` 原目录全程严格只读，预检与同步均不写、不锁源目录。
  3. 媒体缓存统计与清理仅作用于 `<workspace_dir>/accounts/<account_id>/media-cache/` 顶层常规文件，绝不跟随符号链接或越界触碰 `db/`、`vault.dpapi`、`fts.db` 或源目录。
  4. Tauri 侧全部预检、解密、FTS 联动与缓存清理均通过 `tauri::async_runtime::spawn_blocking` 执行，不阻塞主线程。

## 模块边界与数据流

### 1. 纯只读增量差异预检与同步时间戳（`crates/core-crypto`）

- **`DecryptManifest` 向后兼容扩展**：
  - 在 `DecryptManifest` 新增可选字段 `#[serde(default, skip_serializing_if = "Option::is_none")] pub last_synced_unix: Option<u64>`。
  - `DecryptManifest::new()` 初始化为 `None`；读取不含该字段的旧版 `manifest.json` 时自动反序列化为 `None`；每次 `decrypt_account` 成功完成且全部源库均无错误时更新为当前 Unix 秒级时间戳并随 `save_atomic` 原子写入（部分失败返回错误前不推进为成功完成态）。
- **纯只读预检 `inspect_account_sync_diff(options: &DecryptAccountOptions) -> Result<SyncDiffPreview, CryptoError>`**：
  - 不创建 `accounts/<account_id>/db/` 目录、不修改 `manifest.json`、不读取密钥或 `KeySet`、不触碰源目录写锁。
  - 复用 `scan_db_storage` 扫描 `source_db_storage` 下全部 `.db` 及其同名 `-wal` 元数据快照，并与只读加载的 `manifest.json`（若不存在则记录 `manifest_exists = false`）及目标明文库头校验 `is_target_sqlite_header_valid` 对比：
    - 清单无记录且目标明文库缺失或无效 → `SyncDiffReason::NewDb`；
    - 清单有记录但目标明文库缺失或 SQLite 文件头无效 → `SyncDiffReason::TargetMissing`；
    - 仅主 `.db` 字节数/时间戳变化 → `SyncDiffReason::DbModified`；
    - 仅 `-wal` 字节数/时间戳变化 → `SyncDiffReason::WalModified`；
    - `.db` 与 `-wal` 均发生变化 → `SyncDiffReason::DbAndWalModified`；
    - 仅当源 `.db`、`-wal` 元数据与清单完全一致且目标明文库头有效时计入 `unchanged_dbs`。
  - 输出 `SyncDiffPreview { total_source_dbs, unchanged_dbs, changed_dbs: Vec<SyncDbDiffItem>, pending_wal_dbs, manifest_exists, last_synced_unix }`，其中 `SyncDbDiffItem` 含 `relative_path`、`reason`、`source_db_bytes`、`source_wal_bytes`、`wal_pending`。
- **异常中断与并发修改保护**：
  - 同步解密阶段如发生 `CryptoError::SourceModifiedDuringDecrypt` 或 `load_and_verify_vault` 失败，既有的 `.tmp` 临时文件写入路径在校验或替换前中止，绝不覆盖 `accounts/<account_id>/db/` 中上次可用的明文副本，也不破坏既有 `fts.db`。

### 2. 账号媒体缓存只读统计与安全清理（`crates/core-media`）

- **数据结构设计（`crates/core-media/src/cache.rs`）**：
  - `MediaCacheCleanScope`：`All | ImagesOnly | AudioOnly | TempFilesOnly`。
  - `MediaCacheStats`：`cache_dir`、`exists`、`total_files`、`total_bytes`、`image_files`、`image_bytes`、`audio_files`、`audio_bytes`、`temp_files`、`temp_bytes`、`other_files`、`other_bytes`、`skipped_entries`。
  - `MediaCacheCleanOptions`：`scope`、`older_than_days: Option<u64>`、`dry_run: bool`。
  - `MediaCacheCleanReport`：`scope`、`dry_run`、`matched_files`、`matched_bytes`、`deleted_files`、`freed_bytes`、`skipped_files`。
- **分类与安全校验边界**：
  - 新增无需强建目录的只读构造/路径检查逻辑（如 `AccountMediaCache::inspect_stats_at(workspace_root, account_id)` 或 `inspect_stats(&self)` 对未创建目录返回 `exists: false` 与全 0 统计，保证纯粹只读）。
  - 分类规则按顶层文件名/扩展名判定：图片（`jpg`、`jpeg`、`png`、`gif`、`webp`、`bmp`）、语音（`wav`）、临时残余文件（`.tmp`、`tmp` 或临时前缀片段）。
  - 遍历 `cache_dir` 时严格**仅扫描一层顶层条目**，对每个条目调用 `fs::symlink_metadata`：
    - 遇到符号链接/Windows 重解析点（`file_type.is_symlink()`）或子目录（`!file_type.is_file()`）立即跳过并累加至 `skipped_entries` / `skipped_files`，绝不递归或跟随外部目标；
    - 执行实际删除前，对 `cache_dir` 与目标条目的规范化父路径做二次校验确认目标确属 `cache_dir` 内部直接子文件，绝不触碰 `xwechat_files`、`db/`、`vault.dpapi` 或 `fts.db`；
    - 当设置 `older_than_days` 时，仅清理最后修改时间早于阈值（`now - older_than_days * 86400`）的匹配文件；`dry_run = true` 时仅计算 `matched_files` / `matched_bytes` 而不执行删除。

### 3. `memotrace-cli` 预检与缓存子命令（`crates/cli`）

- **`memotrace-cli decrypt --dry-run`**：
  - 新增 `--dry-run` 开关；开启 `--dry-run` 时跳过 `--key-stdin` / `--keyset-stdin` / `--use-vault` 必填校验，直接调用 `inspect_account_sync_diff` 并打印结构化增量差异摘要（含总库数、未变更数、逐库变更原因及待合并 `-wal` 数与 `last_synced_unix`），不写入任何磁盘文件。
- **`memotrace-cli decode-media --cache-stats` / `--cache-clean`**：
  - 新增 `--cache-stats`、`--cache-clean <all|images|audio|temp>`、`--older-than-days <N>` 与 `--dry-run` 参数，搭配 `--workspace <dir>` 与 `--account <account_id>` 调用 `AccountMediaCache::inspect_stats` / `clean_cache` 并输出统计或清理结果（保留既有解码参数完全兼容）。

### 4. Tauri 增量同步流水线、固定锁序与 4 个 IPC 命令（`src-tauri/`）

- **固定锁序与无锁冲突协同（`src-tauri/src/sync.rs`）**：
  - 在 `run_incremental_sync` 执行任何写盘动作之前，严格按以下固定顺序获取双锁守卫，与 `setup.rs` 既有路径保持完全一致，从根源消除 AB-BA 死锁与 Windows SQLite 文件锁冲突：
    1. 首先获取 `FtsState` 账号级排他守卫（`fts.acquire_decrypt_guard(&account_id)`）：若目标账号正在建索引或重入解密立即返回 `ACCOUNT_BUSY`，否则阻止新检索并等待在途 `fts.db` 只读查询归零；
    2. 其次获取 `ViewerState::acquire_write_guard(&account_id)`：等待该账号在途聊天浏览与媒体读取请求归零，关闭并释放全部底层 `AccountDb` 只读连接句柄，并在整个同步期内阻止并发浏览请求（返回 `ACCOUNT_BUSY`）。
  - 锁持有阶段内依次执行：
    1. 推送 `sync:progress`（`phase: "verifying_vault"`）→ 调用 `ensure_no_workspace_overlap` 与 `load_and_verify_vault`；
    2. 推送 `sync:progress`（`phase: "decrypting_dbs"`）→ 调用 `decrypt_account`（`force_full` 由入参控制，默认增量跳过，合并 `-wal` 已提交帧），完成后释放明文库写入锁与 `ViewerState` 会话缓存；
    3. 若入参开启 FTS 联动（`update_fts` 或 `rebuild_fts`），推送 `sync:progress`（`phase: "updating_fts"`）→ 在释放上述解密排他守卫后（或按内部协调阶段）调用既有 `FtsIndex` 增量追加或原子全量重建；
    4. 推送 `sync:progress`（`phase: "completed"`）并返回脱敏汇总 DTO。
  - 若源目录暂不可用（离线导入无原始路径，或原目录已卸载/移动），`get_sync_overview` 标注 `source_available: false` 并附清晰提示；此时仍允许用户查看同步概览、只读触发 `fts.db` 增量更新/重建以及执行媒体缓存统计与清理；仅当用户尝试执行依赖源目录的 `run_incremental_sync` 时返回明确的结构化脱敏错误（如 `SOURCE_DIR_MISSING` / `INVALID_SOURCE_DIR`）。
- **媒体缓存清理锁协同**：
  - `clean_media_cache` 在调用 `AccountMediaCache::clean_cache` 前获取目标账号的 `ViewerState::acquire_write_guard(&account_id)`（非 `dry_run` 时必取，或统一取写守卫排空在途媒体读取与懒解码任务），防止删除正在读取或写入的缓存文件引发竞争错误；`get_media_cache_stats` 仅执行只读统计而不强建目录。
- **4 个 `spawn_blocking` IPC 命令**：

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `get_sync_overview` | 无 | `Result<SyncOverviewDto, AppError>` | 校验激活账号并探测 `source_available`、调用 `inspect_account_sync_diff`（源不可用时安全降级返回概览）、汇总本地明文库数、`fts.db` 状态与最近同步时间 |
| `run_incremental_sync` | `input: RunIncrementalSyncInput`（`force_full`、`update_fts`、`rebuild_fts`） | `Result<IncrementalSyncSummaryDto, AppError>` | 依固定锁序持 `FtsState` 排他锁 + `ViewerState` 写守卫执行重叠校验、保险库复验、增量/全量解密与可选 FTS 联动，推送 `sync:progress` 事件 |
| `get_media_cache_stats` | 无 | `Result<MediaCacheStatsDto, AppError>` | 返回当前激活账号 `media-cache/` 分类统计（目录未创建时返回 `exists: false` 与全 0） |
| `clean_media_cache` | `input: CleanMediaCacheInput`（`scope`、`older_than_days`、`dry_run`） | `Result<MediaCacheCleanReportDto, AppError>` | 获取 `ViewerState::acquire_write_guard` 排空在途读取与解码后安全清理顶层匹配缓存并返回报告 |

### 5. React 增量同步工作台与刷新联动（`src/`）

- **主导航升级与刷新联动（`src/App.tsx`）**：
  - 将 `sync`（“增量同步”）从 `PLANNED_NAV` 迁入 `PRIMARY_NAV`，使 `PLANNED_NAV` 仅保留 M3 的 `export`（“离线导出”）。
  - 为 `SyncManagerWorkspace` 传入当前 `activeAccountId`、跳转引导/检索视图回调，以及 `onWorkspaceDataChanged` 回调；当 `run_incremental_sync` 或 `clean_media_cache`（非 `dry_run`）成功完成后递增 `workspaceRefreshNonce`，驱动 `ChatViewerWorkspace` 等下游视图感知最新解密与缓存状态。
- **`SyncManagerWorkspace.tsx`（`src/components/sync/`）**：
  - **状态概览卡片**：展示当前账号、来源类型（本机/离线导入）、`source_available` 状态提示、最近同步时间、已同步库数量、待更新库数量与待合并 `-wal` 数量。
  - **操作区**：主按钮“一键增量刷新”（默认勾选增量联动 FTS 索引），折叠/次要“高级操作”区域提供“全量重解数据库”选项；同步期间订阅 `sync:progress` 展示阶段进度条（校验保险库 → 增量解密数据库 → 更新全文索引 → 已完成）。
  - **逐库变更列表**：展示 `SyncDiffPreview.changed_dbs`（相对路径、变更原因标签、源 `.db` 与 `-wal` 体积、待合并 WAL 标记），无变更时展示清晰空态。
  - **FTS 联动摘要与跳转**：展示 `fts.db` 当前状态、文档数与本次增量追加/重建结果，提供跳转至“全文检索”主视图按钮。
  - **媒体缓存分类统计与二次确认清理**：按图片、语音、临时文件、其他分类展示占用体积与文件数，提供清理范围选择（`All` / `ImagesOnly` / `AudioOnly` / `TempFilesOnly`）、先预演（`dry_run`）查看命中统计，并在执行真实删除前弹出二次确认交互。
  - **纯浏览器预览模式（`!isDesktopHost()`）**：在 `src/lib/tauri.ts` 与合成演示模块中提供仅含 `wxid_synthetic_*` 前缀账号的合成同步差异、阶段进度演示与媒体缓存统计清理状态，确保非 Tauri 环境完整可交互且零真实路径访问。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 增量差异预检是否需要密钥 | **纯只读元数据预检（`inspect_account_sync_diff` 不需要密钥）** | **预检阶段即要求输入密钥或解封 `vault.dpapi`**：在只是打开工作台查看是否有新消息变化时即弹窗/解封 DPAPI 密钥既不必要也增加敏感内存暴露窗口 |
| 双状态加锁顺序 | **严格固定：先 `FtsState` 排他锁 → 后 `ViewerState::acquire_write_guard`** | **由各调用方随意顺序加锁**：若一处先锁 `ViewerState` 再锁 `FtsState`、另一处反序，极易在并发同步与检索时诱发 AB-BA 死锁 |
| 媒体缓存清理防越界策略 | **仅遍历 `cache_dir` 顶层 + `symlink_metadata` 跳过符号链接/子目录 + 二次规范化校验 + `ViewerState` 写守卫** | **使用 `fs::remove_dir_all` 或跟随 `WalkDir` 递归删除**：若缓存目录中存在人工放置的符号链接或外部挂载目录，递归删除可能误删外部数据；不加写守卫则会与在途懒解码竞争 |
| `source_available: false` 离线态处理 | **允许查看概览、触发 FTS 更新与清理媒体缓存，仅拦截源库解密** | **源目录不可用时整体禁用整个同步工作台**：离线导入备份的用户经常在导入后拔除移动硬盘，仍需要管理其已解密库的 FTS 索引与本地媒体缓存 |

## 风险与权衡

- **[风险] `run_incremental_sync` 释放解密锁后到发起 `FtsIndex` 更新的瞬时窗口被并发请求抢占** → **缓解**：保持统一通过 `FtsState`（`begin_indexing` / `acquire_decrypt_guard`）与 `ViewerState` 守卫协调；若用户此时触发了并发切账号或解密，索引阶段诚实返回 `ACCOUNT_BUSY` 提示而不发生数据损坏。
- **[风险] 微信运行期写库导致解密过程中源文件突变** → **缓解**：底层 `decrypt_account` 已在单库校验阶段检测长度/mtime 突变并抛出 `SourceModifiedDuringDecrypt`，结合 `.tmp` 原子替换机制确保既有可用明文库与 `fts.db` 不被半成品覆盖。
- **[风险] 纯浏览器预览模式与桌面宿主状态模型漂移** → **缓解**：在 `src/lib/tauri.ts` 中为 4 个 IPC 命令与 `sync:progress` 共享同一套 TypeScript DTO 定义与 `wxid_synthetic_*` 内存演示状态。
