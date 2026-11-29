# 提案：实现 SQLCipher 4 并行增量解密

## Why

微信 PC 4.x 采用定制 SQLCipher 4（每库独立 16B `salt` + 256,000 轮 PBKDF2-HMAC-SHA512 + 每页 80B HMAC-SHA512/IV）加密所有本地数据库；微信运行期产生的新消息还会先写入同名 `-wal` 预写日志，尚未 checkpoint 到主库中。同时不同场景下需要同时兼容单主密钥与按库独立密钥（Per-DB Key）两种形态。如果全量阻塞式重复解密十余个分片库，耗时极长且存在中断损坏风险，因此需要在 `core-crypto` 打通高速、只读、支持 `-wal` 帧合并且可增量续传的解密内核。

## What Changes

- 在 `crates/core-crypto` 定义统一 `KeySet` 密钥抽象（同时兼容单主密钥与按库相对路径映射的 Per-DB Key），实现逐库密钥派生与 4096 字节分页 HMAC-SHA512 校验 + AES-256-CBC 解密。
- 覆盖 `db_storage` 下全部需要解密的加密库（含 `contact`、`session`、`message_*`、`media_*`、`head_image`、`hardlink` 等），明文产物统一写入账号隔离目录 `accounts/<account_id>/db/`。
- 纳入运行期 `-wal` 增量帧解密与合并流程：检测到有效非空 `-wal` 时按 SQLite WAL 32 字节文件头与 24 字节帧头顺序解析已提交帧，解密每页并覆写合并到临时明文副本中，通过 SQLite 文件头与 `PRAGMA quick_check` / 只读冒烟查询后再原子重命名覆盖目标库。
- 引入 `rayon` 多库并行调度与 `accounts/<account_id>/manifest.json` 增量清单，同时追踪每个源 `.db` 与同名 `-wal` 文件的大小与修改时间。
- 提供纯代码合成 SQLCipher 4 加密库与 `-wal` 帧测试工厂，并在 `memotrace-cli` 暴露支持传入单键或 `KeySet` 配置的 `decrypt` 探针子命令。

## Capabilities

### New Capabilities

- `sqlcipher-decrypt`: 基于 `KeySet` 的 SQLCipher 4 逐库 PBKDF2-HMAC-SHA512 派生、AES-256-CBC 分页与运行期 `-wal` 帧解密合并、基于 `.db`/`-wal` 元数据的增量跳过和账号隔离原子落盘

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-crypto`、`crates/cli`。
- 前置/依赖：支持从命令行或配置文件直接传入单键或 `KeySet` 先验证解密链路，待 `add-key-provider` 落地后无缝对接；不处理进程内存扫描（由 `add-key-provider` 负责）或业务 SQL 查询（由 `add-message-db` 负责）。
