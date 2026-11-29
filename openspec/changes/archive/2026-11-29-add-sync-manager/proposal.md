# 提案：实现日常一键增量同步编排与媒体缓存统计清理

## Why

M1 引导向导与 M2 前两个切片（`add-chat-viewer`、`add-fts-search`）已分别交付首次并行解密、三栏聊天浏览与独立 `fts.db` 全文检索，但用户在日常使用微信 4.x 后，仍缺乏一个统一的“增量同步与缓存管理”工作台：每次更新本地备份只能回到引导向导重走首次流程，无法在解密前只读预览源 `.db` 与 `-wal` 变化、无法将“保险库复验 → 增量解密合并 WAL → 增量更新 FTS 索引 → 刷新浏览会话”编排为单次无锁冲突的流水线，也缺乏针对 `accounts/<account_id>/media-cache/` 的分类占用统计与安全清理能力。本切片作为 M2 浏览检索阶段的收尾切片，交付完整的增量同步管理与媒体缓存治理闭环。

## What Changes

- **`crates/core-crypto` 增量差异预检与同步时间持久化**：
  - 扩展 `DecryptManifest` 增加向后兼容的可选字段 `last_synced_unix: Option<u64>`（`decrypt_account` 成功落盘时自动写入，旧版无该字段 JSON 默认反序列化为 `None`）。
  - 新增纯只读预检接口 `inspect_account_sync_diff(options)`，返回 `SyncDiffPreview { total_source_dbs, unchanged_dbs, changed_dbs: Vec<SyncDbDiffItem>, pending_wal_dbs, manifest_exists, last_synced_unix }`（变更原因枚举涵盖 `NewDb | TargetMissing | DbModified | WalModified | DbAndWalModified`）；仅比对 `source_db_storage` 下 `.db`/`-wal` 元数据与 `manifest.json` 及 `accounts/<account_id>/db/` 现存文件，不修改任何文件且不要求密钥。
  - 同步写入前校验工作目录重叠、复验 `vault.dpapi` 并调用 `decrypt_account`（源目录严格只读、合并已提交 `-wal` 帧）；遇到 `SourceModifiedDuringDecrypt` 或保险库校验失败时绝不覆盖既有可用明文库或旧 `fts.db`。
- **`crates/core-media` 账号媒体缓存只读统计与安全清理**：
  - 新增 `AccountMediaCache::inspect_stats`（返回 `MediaCacheStats`，目录不存在时安全返回全 0 而不强建目录）与 `AccountMediaCache::clean_cache`（入参 `MediaCacheCleanOptions { scope: All | ImagesOnly | AudioOnly | TempFilesOnly, older_than_days, dry_run }`，返回 `MediaCacheCleanReport`）。
  - 严格限定安全边界：仅遍历 `cache_dir` 顶层条目，逐项调用 `fs::symlink_metadata` 严格跳过符号链接/重解析点与子目录（计入 `skipped_files` 绝不跟随删除外部目标），并对删除目标执行二次规范化校验确认位于 `cache_dir` 内部，绝不触碰 `xwechat_files`、`db/`、`vault.dpapi` 或 `fts.db`。
- **`crates/cli` 命令行预检与缓存治理扩展**：
  - 扩展 `memotrace-cli decrypt --dry-run`，在不要求输入密钥的情况下执行 `inspect_account_sync_diff` 并输出增量变更预检摘要。
  - 扩展 `memotrace-cli decode-media` 新增 `--cache-stats` 与 `--cache-clean <all|images|audio|temp> [--dry-run]`（可选 `--older-than-days`），支持离线查看与安全清理账号 `media-cache/`。
- **`src-tauri/` 增量同步流水线、固定锁序协同与 4 个 IPC 命令**：
  - 编排日常同步流水线：按固定锁序 **先获取 `FtsState` 排他锁，再获取 `ViewerState::acquire_write_guard` 排空所有在途浏览与检索只读请求并关闭只读数据库句柄**，随后依次执行 `ensure_no_workspace_overlap`、`load_and_verify_vault`、`decrypt_account` 及可选 FTS 索引游标增量追加或全量重建（`update_fts` / `rebuild_fts`），并经 `sync:progress` 事件推送阶段进度（`verifying_vault` → `decrypting_dbs` → `updating_fts` → `completed`）。
  - 媒体缓存清理执行前获取 `ViewerState::acquire_write_guard` 防止与在途懒解码/读取发生竞争；离线导入或源目录暂不可用时（`source_available: false`）仍允许查看同步概览、只读触发 FTS 索引更新与媒体缓存统计清理，并给出清晰状态提示。
  - 新增 4 个 `spawn_blocking` Tauri 命令：`get_sync_overview`、`run_incremental_sync`、`get_media_cache_stats`、`clean_media_cache`。
- **`src/` React 增量同步工作台、主导航激活与刷新联动**：
  - 新增 `SyncManagerWorkspace`，提供账号同步状态概览卡片（含 `source_available: false` 离线提示）、一键增量刷新与高级全量重解入口、逐库变更列表（含待合并 WAL 提示）、FTS 联动摘要与跳转、媒体缓存分类统计及带二次确认弹窗的按范围清理，以及 `!isDesktopHost()` 下的 `wxid_synthetic_*` 合成演示数据。
  - 在 `src/App.tsx` 中将 `sync` 迁入 `PRIMARY_NAV`（仅保留 `export` 在 `PLANNED_NAV`），并在同步完成或缓存清理后递增 `workspaceRefreshNonce` 联动刷新聊天浏览与全文检索视图。
- **明确不做的边界**：
  - 不包含 M3 离线归档导出（`add-html-export`、`add-data-export`）；
  - 不包含 M4 构建期 `ffmpeg` 下载注入、签名自动更新与安装包打包（`add-ffmpeg-ci`、`add-auto-updater`、`add-release-bundle`）。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `sqlcipher-decrypt`、`message-db`、`media-decode` 三个能力域上增量扩展日常同步编排与媒体缓存治理契约 -->

### Modified Capabilities

- `sqlcipher-decrypt`：新增 `DecryptManifest.last_synced_unix` 向后兼容持久化、纯只读 `inspect_account_sync_diff` 增量差异预检契约（`SyncDiffPreview` 与 5 类变更原因）及同步期失败不覆盖既有可用明文库与 `fts.db` 保护契约
- `message-db`：新增增量同步联动可选 `fts.db` 更新（`update_fts` / `rebuild_fts`）、`FtsState` 先行加锁后 `ViewerState::acquire_write_guard` 排空只读请求的固定锁序契约，以及 `source_available: false` 离线态只读概览/FTS/缓存治理可用契约
- `media-decode`：新增 `AccountMediaCache::inspect_stats`（目录不存在安全归零）与 `AccountMediaCache::clean_cache`（分类范围、`older_than_days`、`dry_run`、顶层 `symlink_metadata` 跳过符号链接/子目录与二次规范化边界校验）及清理前持有 `ViewerState::acquire_write_guard` 防竞争契约

## Impact

- **核心层（`crates/`）**：
  - `crates/core-crypto`：扩展 `DecryptManifest` 与 `pipeline.rs`（新增 `SyncDiffPreview`、`SyncDbDiffItem`、`SyncDiffReason`、`inspect_account_sync_diff`）并补充单元测试；保持零网络依赖。
  - `crates/core-media`：扩展 `cache.rs`（新增 `MediaCacheStats`、`MediaCacheCleanScope`、`MediaCacheCleanOptions`、`MediaCacheCleanReport`、`inspect_stats`、`clean_cache`）并补充符号链接/边界安全单元测试。
  - `crates/cli`：扩展 `cmd_decrypt.rs`（`--dry-run`）与 `cmd_decode_media.rs`（`--cache-stats`、`--cache-clean`、`--dry-run`）。
  - 不触碰 `crates/core-key`、`crates/core-db`（复用既有 `AccountDb` / `FtsIndex` 接口）、`crates/core-export` 及根 `Cargo.toml` Lint 规则。
- **桌面宿主（`src-tauri/`）**：新增 `sync.rs`（`get_sync_overview`、`run_incremental_sync`、`get_media_cache_stats`、`clean_media_cache` 逻辑与集成单测），扩展 `commands.rs` 与 `lib.rs` 注册 4 个 `spawn_blocking` 命令，协调 `FtsState`、`ViewerState` 与 `setup.rs` 既有守卫。
- **前端（`src/`）**：扩展 `src/lib/tauri.ts` 与合成演示模块（4 个命令 DTO、`sync:progress` 监听及 `!isDesktopHost()` `wxid_synthetic_*` 演示数据）；新增 `src/components/sync/SyncManagerWorkspace.tsx`；扩展 `src/App.tsx`（将 `sync` 升入 `PRIMARY_NAV`，仅留 `export` 在 `PLANNED_NAV`，并联动 `workspaceRefreshNonce`）。
- **文档与红线**：切片实施验收后同步更新 `openspec/README.md` 与根 `README.md`，通过严格 OpenSpec 校验、红线审计及全量静态检查与单测。
