# 设计：WAL-only 增量快路径、崩断保护与两阶段锁外预解密

## Context

当前增量同步与并发锁机制的约束背景见 `proposal.md` 的 `Why` 与 `openspec/specs/sqlcipher-decrypt/spec.md`。现有约束要求：
1. `crates/core-*` 严格零网络依赖，不引入 `#[allow(unsafe_code)]`，遵守 `unwrap_used = "deny"` / `expect_used = "deny"`。
2. 微信 `xwechat_files` 原目录全程严格只读；工作区 `accounts/<account_id>/db/` 中所有解密后 `.db` 文件必须保持独立完整的单文件明文 SQLite（以兼容 `core-db` 的 `SQLITE_OPEN_READ_ONLY` 打开契约与 Windows 文件句柄行为）。
3. 桌面端 `sync.rs` 必须遵守固定无环锁序：**先 `FtsState` 排他守卫，再 `ViewerState` 写守卫**。

## Goals / Non-Goals

**Goals:**
- 在仅 `-wal` 追加写入时将百 MB~GB 级大库的单次增量解密压缩为只解密新增几页的 O(Δframes) 耗时。
- 保证任意断电、进程崩溃或中途校验失败都不会使 `accounts/<account_id>/db/*.db` 进入半写损坏态。
- 将耗时的密钥派生、文件读取、页面解密与全库校验移出 `ViewerState` 写锁窗口，为上层实时同步提供两阶段非阻塞准备接口与按范围/容错过滤能力。

**Non-Goals:**
- 不在工作区引入伴随明文 `-wal` / `-shm` 文件。
- 不在本切片实现文件系统监听、后台线程调度或前端增量 UI。

## Decisions

### 1. 采用 `<target_db>.cfpatch` 私有回滚日志，放弃工作区伴随 `-wal`/`-shm`

- **选定方案**：保持 `accounts/<account_id>/db/*.db` 为单文件明文 SQLite；快路径直接对已存在的目标明文 `.db` 原地修补受影响页，并在动手前先把原页镜像写入同目录 `<target_db>.cfpatch`。
- **替代方案及放弃原因**：若在工作区写明文伴随 `-wal` 供 `core-db` 读取，需关闭 `SQLITE_OPEN_READ_ONLY` 或面对 Windows `-shm` 共享内存文件锁冲突，且最后一个连接关闭时 SQLite 会自动触发隐式 checkpoint 写入 `db/`，直接破坏 `ViewerState` 只读并发读与原子保护假设。
- **`.cfpatch` 格式与轻量校验**：
  - 采用固定二进制头（8B 魔数 `CFPATCH1`、version、page_size、original_page_count、original_target_len、patch_page_count、payload_sha256）+ 旧页记录列表 `(pgno: u32, old_page_4096: [u8; 4096])`；写入时先写排他 `.cfpatch.tmp` 并 `sync_all`，再 `rename` 成 `.cfpatch`。
  - 快路径覆写完新页并 `set_len` + `sync_all` 后，执行轻量只读冒烟校验（文件头 16 字节魔数、长度 >= 新页数 * 4096 且页对齐、只读打开执行 `SELECT count(*) FROM sqlite_master` 与 `PRAGMA schema_version`，避免全表扫描 B-Tree 导致大库回到秒级）。
- **5 节点崩溃恢复状态机**：
  1. **写 `.cfpatch.tmp` 期间崩溃**：`.cfpatch` 不存在，目标 `.db` 未被触碰，恢复时直接清理残缺 `.cfpatch.tmp`。
  2. **`.cfpatch` 已落盘、覆写目标 `.db` 或轻量校验期间崩溃**：恢复函数 `recover_pending_wal_patches` 校验 `.cfpatch` 魔数与 `payload_sha256` 后逐页恢复旧数据并 `set_len(original_target_len)` + `sync_all`，随后删除 `.cfpatch`。
  3. **校验通过、删除 `.cfpatch` 之前崩溃**：同上回滚至更新前完整状态；`manifest.json` 尚未更新，下次同步将重新安全应用增量。
  4. **删除 `.cfpatch` 之后、更新 `manifest.json` 之前崩溃**：目标 `.db` 已是有效且完整的新状态，但其文件头部偏移 `24..28` 的 SQLite `change_counter` 与字节数已与旧 `manifest.json` 记录的 `target_change_counter` / `target_byte_len` 不一致；下次同步检测到不匹配后自动回退整库原子解密，重新对齐状态。
  5. **`manifest.json` 原子替换完成**：本次提交彻底完成。

### 2. WAL 连续性校验与仅 `-wal` 追加期的并发容忍策略

- **WAL 增量解析（`crates/core-crypto/src/wal.rs`）**：
  - `parse_wal_delta_frames(wal_path, prev_salt1, prev_salt2, prev_committed_frames, prev_last_csum)` 先从偏移 0 验证 WAL 32 字节头与前 `prev_committed_frames` 帧的累加校验和是否精确命中 `prev_last_csum`；只要盐值改变、文件截断或历史帧校验链断开，即刻返回 `WalDeltaResult::ResetNeeded`，触发上层无感回退整库原子解密。
  - 若链条连续且 `total_committed_frames > prev_committed_frames`，仅提取新增已提交帧（同页号多次提交按最后一次覆盖去重）并记录最新 `(last_csum, total_committed_frames, final_db_size_pages)`。
- **追加期并发放行边界**：
  - 原 `decrypt_database_with_label` 要求前后源快照完全一致。对于纯 `-wal` 追加场景，在锁外准备阶段读取并校验过已提交帧的 `(salt1, salt2)` 与校验和后，提交前复核仅要求：源 `.db` 元数据未变、`-wal` 文件头 `(salt1, salt2)` 未变且 `after_wal_len >= before_wal_len`（确保没有发生 checkpoint 或 WAL 重置）。若源 `.db` 发生变化或 WAL 缩小/换盐，则立即报错 `SourceModifiedDuringDecrypt`。

### 3. 两阶段锁外准备（`prepare_account_sync` / `commit_prepared_account_sync`）与密钥缓存

- **模块拆分**：
  - `crates/core-crypto/src/patch.rs`：`.cfpatch` 编解码、原子写入、回滚执行、`recover_pending_wal_patches` 与轻量只读校验。
  - `crates/core-crypto/src/wal.rs`：扩展增量帧解析与校验和续算接口。
  - `crates/core-crypto/src/cipher.rs`：新增 `DerivedDbKeyCache`（内部 `HashMap<(String, [u8; 16]), DerivedDbKeys>`，派生自 `ZeroizeOnDrop`，手写脱敏 `Debug` 仅打印条目数）。
  - `crates/core-crypto/src/pipeline.rs`：新增 `SyncPrepareOptions`、`PreparedAccountSync`（`Drop` 自动删除未提交的 `FullTempSwap` 临时文件）、`prepare_account_sync` 与 `commit_prepared_account_sync`；既有 `decrypt_account` 内部可直接复用相同流水线保持行为一致。
- **两阶段协同数据流（`src-tauri/src/sync.rs` & `viewer.rs`）**：
  1. `ViewerState` 打开账号只读会话前先调用 `recover_pending_wal_patches(&db_dir)` 保证不存在未清理回滚日志。
  2. `sync.rs` 在 `force_full_decrypt == false` 时先于无锁状态执行 `ensure_no_workspace_overlap`、`load_and_verify_vault` 与 `prepare_account_sync`（读取源库与写入 `.tmp` 均不碰目标正式 `.db`）；仅在需要提交变更时按固定锁序获取 `FtsDecryptGuard` → `AccountWriteGuard`，调用 `commit_prepared_account_sync` 完成微秒级 `.cfpatch` 修补或 `.tmp` `rename` 与 `manifest.json` 落盘，调用 `viewer.invalidate_all()` 后立即释锁。
  3. 仅当 `prepare_account_sync` 返回无任何库需要变更时，甚至无需获取排他写锁打断前台浏览。

## Risks / Trade-offs

- **[Risk] 锁外准备期间用户切走账号或触发了手动全量重解，导致 `PreparedAccountSync` 过期** → **Mitigation**：`commit_prepared_account_sync` 在锁内重新比对源库快照与当前 `manifest.json` 基线（以及目标 `change_counter`），若发现已经被其他同步更新或被外部覆盖，安全丢弃过期准备并清理 `.tmp` 而不覆盖更新后的数据。
- **[Risk] 轻量校验未扫描整棵 B-Tree，极端情况下可能漏检跨页逻辑损坏？** → **Mitigation**：每一页在解密阶段均经过 SQLCipher 4 强制的逐页 `HMAC-SHA512` 校验（64 字节 MAC 覆盖页数据与页号），且 WAL 每一帧均通过累加校验和与 SQLite 事务提交边界（`db_size > 0`），密码学完整性已由每页 HMAC 保证，轻量校验仅补充验证 SQLite 文件头、对齐长度与元表可读性。
- **[Risk] 微信 4.2 Per-DB Key 模式下新增聊天分片尚未扫 Key 导致全库同步失败** → **Mitigation**：`SyncPrepareOptions.allow_missing_keys = true` 允许跳过缺少密钥的新增分片并写入 `PreparedAccountSync.missing_key_dbs`，让已有已知分片照常完成快路径同步，上层再温和提示重扫。
