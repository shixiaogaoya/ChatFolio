# 任务清单：add-sync-manager

## 1. OpenSpec 规范检查与文档对齐

- [x] 1.1 起草 `openspec/changes/add-sync-manager/{.openspec.yaml,proposal.md,design.md,tasks.md}` 及 3 份增量 spec（`specs/{sqlcipher-decrypt,message-db,media-decode}/spec.md`，仅含 `## ADDED Requirements`），运行 `npx --yes @fission-ai/openspec validate add-sync-manager --strict --no-interactive` 确认 0 错误
- [x] 1.2 实施阶段同步更新 `openspec/README.md` 与根 `README.md` 中 `add-sync-manager` 状态与链接，并通过全量 OpenSpec 严格校验

## 2. `crates/core-crypto` 增量差异预检与同步时间戳

- [x] 2.1 在 `crates/core-crypto/src/pipeline.rs` 为 `DecryptManifest` 新增向后兼容可选字段 `last_synced_unix: Option<u64>`（`#[serde(default)]`），在 `decrypt_account` 全部库成功落盘时自动写入，旧版无该字段 JSON 默认反序列化为 `None`
- [x] 2.2 新增纯只读预检类型 `SyncDiffReason`（`NewDb | TargetMissing | DbModified | WalModified | DbAndWalModified`）、`SyncDbDiffItem`、`SyncDiffPreview` 与函数 `inspect_account_sync_diff(options)`（在 `lib.rs` 导出），只读比对 `source_db_storage` 下 `.db`/`-wal` 元数据与 `manifest.json` 及 `accounts/<account_id>/db/` 现存文件，不创建/修改文件且不要求密钥
- [x] 2.3 在 `crates/core-crypto` 补充单元测试：验证旧版 `DecryptManifest` 兼容反序列化、`inspect_account_sync_diff` 5 类变更原因识别与零写入语义、以及 `SourceModifiedDuringDecrypt` 时保留既有可用明文库不被覆盖，通过 `cargo test -p memotrace-core-crypto`

## 3. `crates/core-media` 账号媒体缓存只读统计与安全清理

- [x] 3.1 在 `crates/core-media/src/cache.rs` 新增 `MediaCacheStats`、`MediaCacheCleanScope`（`All | ImagesOnly | AudioOnly | TempFilesOnly`）、`MediaCacheCleanOptions`（含 `older_than_days` 与 `dry_run`）、`MediaCacheCleanReport`，并在 `lib.rs` 导出
- [x] 3.2 实现 `AccountMediaCache::inspect_stats`（目录不存在时安全返回全 0 且不强建目录）与 `AccountMediaCache::clean_cache`：仅遍历 `cache_dir` 顶层条目，逐项 `fs::symlink_metadata` 严格跳过符号链接/重解析点与子目录（计入 `skipped_files` 绝不跟随删除外部目标），二次规范化校验确认位于 `cache_dir` 内部，绝不触碰 `xwechat_files`、`db/`、`vault.dpapi` 与 `fts.db`
- [x] 3.3 在 `crates/core-media` 补充单元测试（空/不存在目录归零、分类统计、按类型/`older_than_days`/`dry_run` 清理、符号链接与子目录跳过拦截、外部文件零触碰），通过 `cargo test -p memotrace-core-media`

## 4. `crates/cli` 命令行增量预检与缓存治理

- [x] 4.1 扩展 `crates/cli/src/cmd_decrypt.rs` 支持 `--dry-run`（不要求密钥入参，调用 `inspect_account_sync_diff` 并输出逐库变更与待合并 `-wal` 预检摘要）
- [x] 4.2 扩展 `crates/cli/src/cmd_decode_media.rs` 支持 `--cache-stats` 与 `--cache-clean <all|images|audio|temp> [--older-than-days <days>] [--dry-run]`，通过 `cargo test -p memotrace-cli`

## 5. Tauri v2 同步编排、固定锁序协同与 React 工作台（`src-tauri/` & `src/`）

- [x] 5.1 新增 `src-tauri/src/sync.rs`，实现 `get_sync_overview`、`run_incremental_sync`、`get_media_cache_stats`、`clean_media_cache` 逻辑：严格遵循“先获取 `FtsState` 排他锁，再获取 `ViewerState::acquire_write_guard` 排空在途浏览/检索请求并关闭只读句柄”的固定锁序；同步阶段先校验 `ensure_no_workspace_overlap`，再经 `load_and_verify_vault` + `decrypt_account` 并按需联动 `update_fts` / `rebuild_fts`，推送 `sync:progress`（`verifying_vault` → `decrypting_dbs` → `updating_fts` → `completed`）；支持 `source_available: false` 离线态查看概览、更新 FTS 与统计清理缓存；清理缓存前获取 `ViewerState::acquire_write_guard`
- [x] 5.2 在 `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs` 注册上述 4 个 `spawn_blocking` 命令，并在 `src-tauri` 补充集成单测（覆盖固定锁序防重入 `ACCOUNT_BUSY`、`SourceModifiedDuringDecrypt` / 保险库失效不覆盖旧明文库与 `fts.db`、`source_available: false` 降级能力、缓存清理写守卫与安全边界），通过 `cargo test -p memotrace-app`
- [x] 5.3 扩展 `src/lib/tauri.ts` 与纯浏览器合成演示模块（对齐 4 个命令 DTO、`sync:progress` 监听及 `!isDesktopHost()` `wxid_synthetic_*` 演示状态），新增 `src/components/sync/SyncManagerWorkspace.tsx`（状态概览卡片、一键增量刷新+高级全量重解、逐库变更列表、FTS 联动摘要与跳转、媒体缓存分类统计与带二次确认清理），并在 `src/App.tsx` 将 `sync` 升入 `PRIMARY_NAV`（仅保留 `export` 在 `PLANNED_NAV`）且联动 `workspaceRefreshNonce`

## 6. 本地门禁校验与真机人工验收

- [x] 6.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过
- [ ] 6.2 在 Windows 桌面窗口实测日常一键增量同步（含 WAL 合并与 FTS 联动）与媒体缓存清理（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 6 节检查（真机未实测项按项目留痕规范如实保留未勾选状态）后，执行 `npx --yes @fission-ai/openspec archive add-sync-manager` 归档并合入主规范。
