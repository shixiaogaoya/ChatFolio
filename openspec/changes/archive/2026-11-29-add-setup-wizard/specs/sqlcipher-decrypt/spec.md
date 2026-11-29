# Spec Delta: 桌面引导向导首次并行解密与激活契约（sqlcipher-decrypt）

## ADDED Requirements

### Requirement: 引导初始化阶段工作目录重叠校验与基于 vault.dpapi 复验的并行解密
桌面引导执行 `run_initial_decrypt` 时，后端必须（MUST）先对当前 `<workspace_dir>` 与源 `db_storage_dir` 执行路径规范化重叠校验，若两者相等或存在父子包含关系则立即拒绝并返回 `WORKSPACE_OVERLAP`；通过校验后必须（MUST）加载 `accounts/<account_id>/vault.dpapi` 并对照真实库首页执行 `load_and_verify_vault` 复验，随后在 `spawn_blocking` 工作线程中调用 `decrypt_account` 将全部明文数据库写入账号隔离目录 `accounts/<account_id>/db/`（支持 `force_full` 跳过增量清单全量重解，并合并运行期已提交 `-wal` 帧），全程保持微信源目录只读。

#### Scenario: 工作目录与源 db_storage 目录重叠时拒绝解密
- **WHEN** 用户发起首次解密且配置的 `<workspace_dir>` 与源 `db_storage_dir` 重叠或互为父子目录
- **THEN** 后端立即中止操作并返回 `code = "WORKSPACE_OVERLAP"` 的 `SetupErrorDto`，不对源目录或工作目录写入任何解密文件

#### Scenario: 基于已验真保险库完成首次并行解密与 WAL 合并
- **WHEN** 用户为已完成 `vault.dpapi` 入库的账号触发 `run_initial_decrypt` 且源库包含未 checkpoint 的 `-wal` 帧
- **THEN** 后端复验保险库后并行解密全部库并合并 `-wal` 已提交帧至 `accounts/<account_id>/db/`，源 `db_storage` 保持只读不变

### Requirement: 脱敏解密汇总返回与激活账号原子持久化
首次解密成功完成后，后端必须（MUST）返回不含任何密钥明文的 `DecryptRunSummaryDto`（包含 `account_id`、`target_db_dir`、`manifest_path`、`total_found`、`decrypted`、`skipped`、`wal_dbs_merged`、`wal_frames_applied` 及逐库 `entries` 明细），并自动将 `<workspace_dir>/config.json` 中的 `active_account_id` 原子更新为当前账号；若解密或保险库复验失败，则必须（MUST）保持原有 `active_account_id` 不变并返回结构化 `SetupErrorDto`。

#### Scenario: 首次解密成功后返回脱敏汇总并原子更新 active_account_id
- **WHEN** `run_initial_decrypt` 完成全部源数据库解密与 SQLite 冒烟校验
- **THEN** 后端返回包含 `wal_dbs_merged` 与 `wal_frames_applied` 在内的脱敏 `DecryptRunSummaryDto`，并将 `<workspace_dir>/config.json` 的 `active_account_id` 原子更新为该 `account_id`

#### Scenario: 解密失败时不更新 active_account_id 并返回结构化诊断
- **WHEN** `vault.dpapi` 缺失/失效或某源数据库解密校验失败导致 `run_initial_decrypt` 返回错误
- **THEN** `<workspace_dir>/config.json` 中原有的 `active_account_id` 保持不变，前端收到对应 `SetupErrorDto`（如 `VAULT_NOT_FOUND`、`VAULT_INVALIDATED` 或 `CRYPTO_ERROR`）
