# 任务清单：add-wal-fastsync

## 1. OpenSpec 规范对齐与索引同步

- [x] 1.1 在实施完成后更新 `openspec/README.md` 与根 `README.md` 中 `add-wal-fastsync` 状态与说明，并运行 `npx --yes @fission-ai/openspec validate add-wal-fastsync --strict --no-interactive` 确认 0 错误

## 2. `crates/core-crypto` 清单基线与 WAL 增量帧解析

- [x] 2.1 在 `crates/core-crypto/src/pipeline.rs` 为 `ManifestEntry` 新增可选 `#[serde(default)]` 字段（`wal_salt1`、`wal_salt2`、`wal_committed_frames`、`wal_last_csum`、`target_byte_len`、`target_change_counter`）并补充旧版 `manifest.json` 兼容反序列化单测，验证 `cargo test -p chatfolio-core-crypto` 通过
- [x] 2.2 在 `crates/core-crypto/src/wal.rs` 实现 `parse_wal_delta_frames` 与校验和连续性检测，覆盖“连续追加仅解增量帧”“salt 更换/截断回退 `ResetNeeded`”及“尾部未提交半帧忽略”单元测试，验证 `cargo test -p chatfolio-core-crypto` 通过

## 3. `crates/core-crypto` `.cfpatch` 崩断回滚日志与启动自愈恢复

- [x] 3.1 新增 `crates/core-crypto/src/patch.rs`（并在 `lib.rs` 导出），实现 `<target_db>.cfpatch` 排他 `.cfpatch.tmp` + `sync_all` + 原子落盘（含魔数与 SHA-256 校验）、目标库页级覆写、轻量只读冒烟校验（16 字节魔数、长度、表数与 `PRAGMA schema_version`）以及 `recover_pending_wal_patches(target_db_dir)` 启动恢复
- [x] 3.2 在 `crates/core-crypto` 补充崩溃回滚集成单测：模拟写 `.cfpatch.tmp` 中断、覆写部分页后中断、校验失败自动回滚及多次连续追加后回放旧页，确认恢复后目标库与更新前字节一致且源 `db_storage` 零写入，通过 `cargo test -p chatfolio-core-crypto`

## 4. `crates/core-crypto` 派生密钥缓存与两阶段锁外准备提交接口

- [x] 4.1 在 `crates/core-crypto/src/cipher.rs` 新增实现 `ZeroizeOnDrop` 与脱敏 `Debug` 的 `DerivedDbKeyCache`（按 `(rel_path, salt)` 缓存派生密钥与 `clear()`），补充单测验证命中复用与 `Debug` 输出不含密钥明文
- [x] 4.2 在 `crates/core-crypto/src/pipeline.rs` 实现 `SyncPrepareOptions`、`PreparedAccountSync`（`Drop` 自动清理未提交 `.tmp`）、`prepare_account_sync` 与 `commit_prepared_account_sync`，支持 `filter_rel_paths`、`allow_missing_keys` 报告 `missing_key_dbs` 及仅 `-wal` 追加期 `after_wal_len >= before_wal_len` 并发容忍；在 `DecryptSummary` 新增 `wal_fast_patched` 计数并令 `decrypt_account` 复用该流水线，通过 `cargo test -p chatfolio-core-crypto`

## 5. `crates/cli` 与 `src-tauri` 接入及并发验证

- [x] 5.1 扩展 `crates/cli/src/cmd_decrypt.rs` 输出 `wal_fast_patched` 统计，并验证 `cargo test -p chatfolio-cli` 通过
- [x] 5.2 更新 `src-tauri/src/viewer.rs`（打开账号只读库前调用 `recover_pending_wal_patches`）与 `src-tauri/src/sync.rs`（`force_full_decrypt == false` 时启用两阶段锁外 `prepare_account_sync` 与固定锁序内 `commit_prepared_account_sync`），补充集成单测验证既有 `SyncOverviewDto`/`IncrementalSyncReportDto` 契约、`SourceModifiedDuringDecrypt` 保护与崩断自愈，通过 `cargo test -p chatfolio-app`

## 6. 本地门禁校验与真机人工验收

- [x] 6.1 运行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p chatfolio-cli -- doctor` 全部通过
- [ ] 6.2 在 Windows 桌面端针对真实微信 4.x 大库触发增量同步，实测仅 `-wal` 追加场景的快路径命中耗时与结果一致性（需真机人工验收）

## Workflow follow-up

- 验收通过并完成第 6 节检查（真机未实测项如实保留 `[ ]` 留痕）后，执行 `npx --yes @fission-ai/openspec archive add-wal-fastsync` 归档并合入主规范。
