# 提案：实现 WAL-only 增量快路径、崩断保护与两阶段锁外预解密

## Why

当前 `crates/core-crypto` 在源 `.db` 未发生 checkpoint、仅同名 `-wal` 文件追加少数事务帧时，仍会重读并全页解密整个主 `.db` 且执行全库 `PRAGMA quick_check`；当单分片 `message_*.db` 达到数百 MB 乃至 GB 级时，每次增量同步都会消耗数秒并触发大量磁盘重写，也更容易在微信持续写盘时命中 `SourceModifiedDuringDecrypt`。同时，`src-tauri/src/sync.rs` 全程持有 `FtsState` 与 `ViewerState` 排他锁进行解密，导致浏览与媒体读取频繁阻塞。本切片为上层实时同步与日常刷新提供毫秒级 WAL 增量快路径、崩断安全回滚日志与两阶段锁外准备底座。

## What Changes

- **`crates/core-crypto` 扩展 WAL 状态基线与只读增量帧解析**：
  - 扩展 `ManifestEntry`，新增向后兼容的可选字段 `wal_salt1`、`wal_salt2`、`wal_committed_frames`、`wal_last_csum`、`target_byte_len` 与 `target_change_counter`（使用 `#[serde(default)]` 反序列化，兼容历史 `manifest.json`）。
  - 在 `wal.rs` 新增 `parse_wal_delta_frames` 与 `WalDeltaPlan`，在源 `.db` 元数据未变、WAL `(salt1, salt2)` 连续且累加校验和与历史已提交帧精确衔接时，仅解密新增已提交帧与受影响页；任意前置条件不满足或校验异常时自动无缝回退整库原子解密。
  - 优化仅 `-wal` 追加写入场景的并发校验语义：当源 `.db` 未变、WAL `(salt1, salt2)` 未变且 `after_wal_len >= before_wal_len` 时允许完成快路径提交，仅在源 `.db` 变化、WAL 重置/截断或盐值变更时返回 `SourceModifiedDuringDecrypt`。
- **`crates/core-crypto` 新增 `.cfpatch` 崩断安全回滚日志与启动自愈恢复**：
  - 新增 `patch.rs`，在快路径覆写目标明文库前，于同一工作区目录以排他 `.cfpatch.tmp` + `sync_all` + 原子 `rename` 落盘带魔数与 SHA-256 校验的 `<target_db>.cfpatch`（记录受影响旧页、原始页数与 `original_target_len`）。
  - 覆写新页并 `set_len` + `sync_all` 后执行轻量只读冒烟校验（16 字节 `SQLite` 魔数、长度校验、`SELECT count(*) FROM sqlite_master`、`PRAGMA schema_version`），通过后删除 `.cfpatch` 并原子保存 `manifest.json`；任一步失败立即回滚并清除 `.cfpatch`。
  - 暴露 `recover_pending_wal_patches(target_db_dir)`，供桌面端打开账号只读库与同步执行前自动回放未完成 `.cfpatch` 并清理残缺 `.cfpatch.tmp`，确保 `accounts/<account_id>/db/*.db` 始终为独立完整的明文 SQLite 文件。
- **`crates/core-crypto` 新增 `DerivedDbKeyCache` 与两阶段锁外准备/提交接口**：
  - 新增 `DerivedDbKeyCache`（实现 `ZeroizeOnDrop`、`clear()` 及仅输出条目数的脱敏 `Debug`），按 `(rel_path, salt)` 缓存单库 `DerivedDbKeys`，在 `Passphrase` 模式下避免重复执行 256,000 轮 PBKDF2-HMAC-SHA512。
  - 新增 `prepare_account_sync`（在写锁外只读准备 `WalFastPatch` 或已校验 `FullTempSwap`，支持 `filter_rel_paths` 范围过滤与 `allow_missing_keys` 宽容报告 `missing_key_dbs`）与 `commit_prepared_account_sync`（在短时排他锁内提交并原子更新 `manifest.json`），未提交 `PreparedAccountSync` 在 `Drop` 时自动清理残留 `.tmp`。
  - `DecryptSummary` 与 `crates/cli` 的 `decrypt` 命令输出补充脱敏的 `wal_fast_patched` 计数。
- **`src-tauri` 接入自愈恢复与两阶段快路径**：
  - `ViewerState` 打开账号明文库前与 `sync.rs` 增量同步前执行 `recover_pending_wal_patches`。
  - `sync.rs` 在 `force_full_decrypt == false` 时将保险库校验与 `prepare_account_sync` 移出写锁窗口，仅在提交瞬间获取固定锁序守卫执行 `commit_prepared_account_sync`，保持既有 IPC DTO 与 `sync:progress` 契约完全兼容。
- **明确不做的边界**：
  - 不引入文件系统监听（`notify`）、定时调度、开机自启或前端无感实时刷新 UI（全部划归下一切片 `add-live-sync`）。
  - 不采用工作区伴随 `-wal`/`-shm` 文件方案，不修改 `core-db` 的 `SQLITE_OPEN_READ_ONLY` 只读打开契约。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `sqlcipher-decrypt` 能力域上增量扩展 WAL-only 快路径、崩断保护与两阶段锁外预解密契约 -->

### Modified Capabilities

- `sqlcipher-decrypt`：新增 `ManifestEntry` WAL 状态基线向后兼容字段、WAL-only 增量帧快路径直补与自动回退、`.cfpatch` 崩断回滚日志与 `recover_pending_wal_patches` 启动自愈恢复、以及 `DerivedDbKeyCache` 与两阶段 `prepare_account_sync` / `commit_prepared_account_sync` 契约

## Impact

- **`crates/core-crypto`**：扩展 `pipeline.rs`、`wal.rs`、`cipher.rs`、`lib.rs`，新增 `patch.rs` 并补充完备单元测试；严格保持零网络依赖。
- **`crates/cli`**：扩展 `cmd_decrypt.rs` 展示 `wal_fast_patched` 统计。
- **`src-tauri`**：更新 `viewer.rs` 与 `sync.rs` 接入启动恢复与两阶段同步路径，补充锁外准备与崩断恢复集成测试。
- **不触碰模块**：`crates/core-key`、`crates/core-db`、`crates/core-media`、`crates/core-export`、`src/` 前端与根 `Cargo.toml` Lint 规则均保持不变。
