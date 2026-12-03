# sqlcipher-decrypt Specification

## Purpose

定义微信 4.x SQLCipher 4 加密数据库的统一 `KeySet` 密钥解析、逐库密钥派生、分页与运行期 `-wal` 帧解密合并、基于 `.db` 与 `-wal` 元数据的增量跳过及账号隔离原子落盘规则，确保在不修改原始数据的同时在微信运行期也能同步未 checkpoint 的最新消息。

## Requirements

### Requirement: 源数据库目录严格只读与账号隔离落盘
解密引擎必须（MUST）以只读模式读取微信 `xwechat_files` 下 `db_storage` 的全部加密数据库及同名 `-wal` 文件（含 `contact`、`session`、`message_*`、`media_*`、`head_image`、`hardlink` 等），所有解密后的明文数据库一律写入账号隔离目录 `accounts/<account_id>/db/`，绝不修改或占用原始库写锁。

#### Scenario: 微信运行期间并发执行全库解密
- **WHEN** 微信客户端处于登录运行状态且解密引擎开始批量处理 `db_storage` 下各加密库
- **THEN** 原目录中 `.db` 与 `-wal` 的文件大小、修改时间与锁状态不受影响，明文产物全部生成在 `accounts/<account_id>/db/` 中

### Requirement: 统一 KeySet 入参与 SQLCipher 4 逐库派生解密
解密引擎必须（MUST）支持统一 `KeySet` 入参（同时兼容单主密钥与按库相对路径映射的 Per-DB Key），按优先匹配按库密钥、未命中回退全局主密钥的顺序解析每个库对应的 32 字节密钥；解密时必须（MUST）读取文件头前 16 字节 `salt` 并执行 256,000 轮 PBKDF2-HMAC-SHA512 派生单库密钥，按 4096 字节分页校验 HMAC-SHA512 后执行 AES-256-CBC 解密并写回 `SQLite format 3\0` 文件头。

#### Scenario: 同一账号下使用单主密钥或 Per-DB Key 并发解密
- **WHEN** 传入仅含单主密钥或包含 `db_keys` 按库映射的 `KeySet` 并行解密 `contact.db`、`session.db`、`message_*.db`、`media_*.db`、`head_image.db` 与 `hardlink.db`
- **THEN** 每个库依据各自文件头 `salt` 与解析出的对应密钥正确解密，生成的明文库均可通过 SQLite 校验

### Requirement: 运行期 WAL 增量帧解密与合并
当源库存在有效非空同名 `-wal` 文件时，引擎必须（MUST）按 SQLite WAL 32 字节文件头与 24 字节帧头顺序解析已提交帧，使用同库派生密钥校验每帧 HMAC-SHA512 并解密页负载后按页号覆写合并到临时明文副本中；未提交或校验未通过的尾部半帧不得污染临时副本。

#### Scenario: 微信运行期存在未 checkpoint 的新消息 WAL 帧
- **WHEN** 微信已将新消息写入 `message_0.db-wal` 并提交但尚未执行 checkpoint
- **THEN** 解密引擎将主库与 `-wal` 中的已提交帧依次解密并合并至临时明文库，通过校验并原子替换后目标库可直接读出最新消息

### Requirement: 双元数据增量跳过与原子落盘
引擎必须（MUST）将增量清单写入 `accounts/<account_id>/manifest.json`，同时追踪每个源 `.db` 与同名 `-wal` 文件的大小与修改时间；仅当 `.db` 与 `-wal` 均未发生变化且目标明文库有效时才跳过重复解密；完成解密与 `-wal` 合并的临时文件必须通过 SQLite 文件头与 `PRAGMA quick_check`（或只读冒烟查询）后再原子重命名覆盖目标文件。

#### Scenario: 二次刷新与中途异常中断
- **WHEN** 用户再次执行解密且仅有部分 `message_*.db` 或其 `-wal` 文件发生变更，或解密过程被意外中断
- **THEN** 未变更的库直接跳过，已被破坏的临时文件不会覆盖上次可用的明文数据库副本

### Requirement: raw_enc_key 直解与 passphrase 双模式兼容
`core-crypto` 必须（MUST）支持 `KeyMode`（`Auto`、`Passphrase`、`RawEncKey`）双模式密钥解析：当模式为 `RawEncKey` 时，必须（MUST）跳过 256,000 轮 PBKDF2-HMAC-SHA512 派生，直接将 32 字节密钥作为 `enc_key` 并结合文件头 16 字节 `salt ^ 0x3a` 执行 2 轮 PBKDF2-HMAC-SHA512 派生 `mac_key`；当模式为 `Passphrase` 时保持 256,000 轮派生；当模式为 `Auto` 时必须（MUST）先验证 `RawEncKey`，未通过首页 `HMAC-SHA512` 校验时再回退 `Passphrase` 派生，并将最终解析出的 `DerivedDbKeys` 复用于主库全部数据页与同名 `-wal` 帧解密合并。

#### Scenario: 使用 raw_enc_key 与 Auto 模式解密主库及 -wal 帧
- **WHEN** 为微信 4.1.10+/4.2 风格的加密数据库（含同名已提交 `-wal` 帧）提供 `KeyMode::RawEncKey` 或 `KeyMode::Auto` 的 32 字节原始派生密钥
- **THEN** 引擎跳过或快速完成模式判定后正确解密主库与 `-wal` 已提交帧并通过 SQLite 冒烟校验；若显式指定 `KeyMode::Passphrase` 则必须严格拒绝该 `raw_enc_key` 并保留既有可用副本

### Requirement: KeySet 密钥模式向后兼容持久化
`KeySet` JSON 序列化与反序列化必须（MUST）支持可选 `key_mode`、`master_key_mode` 与 `db_key_modes` 字段以保留主密钥与按库 `db_keys` 的 `KeyMode`；缺少这些字段的历史 JSON 必须（MUST）默认解析为 `Auto` 且不破坏已有反序列化契约，所有调试与错误输出仍仅限 8 位 SHA-256 指纹。

#### Scenario: 混合模式 KeySet 往返与旧版 JSON 兼容
- **WHEN** 解析包含 `RawEncKey` 按库密钥与 `Passphrase` 主密钥的混合 `KeySet` 并执行序列化与反序列化，或解析不含模式字段的旧版 `KeySet` JSON
- **THEN** 混合模式各自保留原始 `KeyMode`，旧版 JSON 全部字段默认 `Auto` 且可正常投入解密，输出文本不包含任何明文密钥字节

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

### Requirement: DecryptManifest 最近同步时间戳向后兼容字段
`DecryptManifest` 必须（MUST）新增可选字段 `last_synced_unix: Option<u64>`（使用 `#[serde(default)]` 反序列化）；当 `decrypt_account` 全部待处理数据库均成功解密并原子落盘 `manifest.json` 时，引擎必须（MUST）自动将该字段更新为当前 Unix 秒级时间戳；反序列化不含 `last_synced_unix` 的旧版 `manifest.json` 时必须（MUST）兼容并默认解析为 `None`。

#### Scenario: 成功解密落盘更新 last_synced_unix 且兼容旧版清单 JSON
- **WHEN** `decrypt_account` 成功完成全部源数据库与 `-wal` 合并落盘，以及加载一份不包含 `last_synced_unix` 字段的历史 `manifest.json`
- **THEN** 成功落盘后的 `manifest.json` 自动记录 `last_synced_unix: Some(ts)`，旧版清单 JSON 无报错反序列化为 `last_synced_unix: None`

### Requirement: 纯只读账户增量同步差异预检接口
`core-crypto` 必须（MUST）提供纯只读 `inspect_account_sync_diff(options)` 返回 `SyncDiffPreview { total_source_dbs, unchanged_dbs, changed_dbs: Vec<SyncDbDiffItem>, pending_wal_dbs, manifest_exists, last_synced_unix }`（含 `NewDb`、`TargetMissing`、`DbModified`、`WalModified`、`DbAndWalModified` 原因）；该接口必须（MUST）仅比对源 `.db`/`-wal` 元数据、`manifest.json` 与 `accounts/<account_id>/db/` 文件，不创建/修改文件、不加锁且不要求密钥，并支撑 `chatfolio-cli decrypt --dry-run`。

#### Scenario: 无密钥只读预检精确识别新增、目标缺失与主库/WAL 变更
- **WHEN** 在不提供任何密钥的情况下调用 `inspect_account_sync_diff`（或运行 `chatfolio-cli decrypt --dry-run`）检查包含未变更库、新增库、目标明文库缺失、`db` 修改、`-wal` 修改及双修改的 `db_storage` 目录
- **THEN** 接口准确返回总源库数、未变更数、待合并 `-wal` 数、`manifest_exists`、`last_synced_unix` 与逐库 `SyncDiffReason`，且源目录、目标 `db/` 目录及 `manifest.json` 均保持未创建/未修改状态

### Requirement: 增量同步重叠校验、保险库复验与失败保护已有可用副本
桌面端增量同步流程必须（MUST）先执行 `ensure_no_workspace_overlap` 路径重叠校验，再通过 `load_and_verify_vault` 复验 `vault.dpapi` 后调用 `decrypt_account`（源目录严格只读，合并运行期已提交 `-wal` 帧）；若发生 `SourceModifiedDuringDecrypt`、保险库校验失败或单库解密校验失败，系统必须（MUST）中止替换并确保不覆盖既有可用明文库或旧 `fts.db`。

#### Scenario: 同步期间源库并发写入触发 SourceModifiedDuringDecrypt 或保险库失效时保护既有副本
- **WHEN** 在已有可用明文库与 `fts.db` 的账号上发起增量同步，并在过程中触发 `vault.dpapi` 校验失败或源库并发修改导致 `SourceModifiedDuringDecrypt`
- **THEN** 后端立即中止并保留上次已验证可用的 `accounts/<account_id>/db/` 明文库及既有 `fts.db` 完整可用，不产生半成品覆盖

### Requirement: DecryptManifest WAL 状态基线向后兼容字段
`ManifestEntry` MUST 新增可选 `#[serde(default)]` 字段记录 WAL 状态基线，包括 `wal_salt1`、`wal_salt2`、`wal_committed_frames`、`wal_last_csum`、`target_byte_len` 与 `target_change_counter`；反序列化缺失上述字段的旧版 `manifest.json` 时 MUST 默认解析为 `None` 并安全触发一次整库解密以补齐基线，绝不报错中断。

#### Scenario: 兼容旧版 manifest.json 并在全库解密后补齐 WAL 基线
- **WHEN** 加载一份不包含 `wal_salt1`、`wal_committed_frames` 或 `target_change_counter` 字段的历史 `manifest.json` 并执行增量同步
- **THEN** 旧版清单无报错反序列化并将新增基线字段设为 `None`，发动机自动回退整库解密并在原子落盘后将完整 WAL 与目标库基线写回 `manifest.json`

### Requirement: WAL-only 增量帧解析与快路径直补
当源 `.db` 元数据未变、同名 `-wal` 头部 `(salt1, salt2)` 与清单一致、累加校验和连续衔接至历史已提交帧且新提交帧数严格增长，同时目标明文库字节数与 `SQLite` `change_counter` 与清单匹配时，引擎 MUST 仅解密新增已提交 WAL 帧并按页号直补目标明文库；对仅 `-wal` 追加写入且 `salt` 未变的并发检测，允许 `after_wal_len >= before_wal_len` 提交。

#### Scenario: 源库未 checkpoint 且仅 -wal 追加已提交帧时命中快路径
- **WHEN** 源 `.db` 大小与时间戳不变，`-wal` 在原有 `(salt1, salt2)` 与校验和链末尾追加了新的已提交事务帧
- **THEN** 引擎跳过主 `.db` 全页重解，仅校验并解密新增已提交帧后直补目标明文库并更新清单，新消息立即可被只读查询读出

### Requirement: 快路径前置失配自动回退与并发截断保护
当源 `.db` 发生变化（如微信执行 checkpoint）、`-wal` 发生重启截断或 `(salt1, salt2)` 变更、目标明文库字节数或 `change_counter` 与清单不一致、或新增帧校验失败时，引擎 MUST 自动回退至完整原子解密路径；若准备期间检测到源 `.db` 变更或 `-wal` 盐值重置/缩小，MUST 返回 `SourceModifiedDuringDecrypt` 并保留既有可用明文库。

#### Scenario: WAL 重置或源库 checkpoint 时自动回退整库原子解密
- **WHEN** 微信对源库执行 checkpoint 或截断重置 `-wal` 导致 `(salt1, salt2)` 或校验和链断开
- **THEN** 引擎放弃 WAL 快路径并自动回退至 `.tmp` 整库解密、冒烟校验与原子替换，原有可用明文库在校验通过前保持不受影响

### Requirement: 崩断安全回滚日志 .cfpatch 与启动自愈恢复
快路径覆写目标明文库前 MUST 在同目录以排他 `.cfpatch.tmp` 原子写入带魔数与 SHA-256 校验的 `<target_db>.cfpatch`（记录受影响旧页、`original_page_count` 与 `original_target_len`）；覆写新页并落盘后 MUST 通过轻量只读校验（16 字节魔数、长度、表数与 `schema_version`）再删除 `.cfpatch`；引擎 MUST 提供 `recover_pending_wal_patches` 供同步与打开库前自动回放未完成 `.cfpatch` 并清理残缺 `.cfpatch.tmp`。

#### Scenario: 覆写中途异常中断后通过 .cfpatch 恢复至更新前状态
- **WHEN** 快路径在生成 `.cfpatch` 并写入部分新页后意外中断，随后重新打开账号只读库或再次发起同步
- **THEN** `recover_pending_wal_patches` 校验 `.cfpatch` SHA-256 后按记录回放旧页并截断回 `original_target_len`，目标库完整恢复到更新前状态且清除 `.cfpatch`，源 `db_storage` 全程未写入

### Requirement: 两阶段锁外准备提交接口与派生密钥缓存
`core-crypto` MUST 提供实现 `ZeroizeOnDrop` 的 `DerivedDbKeyCache`（按 `(rel_path, salt)` 缓存派生密钥并仅输出脱敏条目数）及两阶段接口 `prepare_account_sync`（支持在写锁外准备 `WalFastPatch` 或 `FullTempSwap`，支持 `filter_rel_paths` 与 `allow_missing_keys` 报告 `missing_key_dbs`，未提交 `Drop` 自动清理 `.tmp`）与 `commit_prepared_account_sync`；`DecryptSummary` 与 `chatfolio-cli decrypt` MUST 输出 `wal_fast_patched` 计数。

#### Scenario: 锁外准备后按 allow_missing_keys 放行并复用密钥缓存
- **WHEN** 在写锁外携带 `DerivedDbKeyCache` 与 `allow_missing_keys = true` 调用 `prepare_account_sync` 处理含未知 Per-DB 新分片的目录
- **THEN** 已知分片复⽤缓存密钥完成增量准备并在短时写锁内提交，`missing_key_dbs` 报告未覆盖新分片而不阻塞已知分片更新，未提交弃用产物在析构时自动清除残留 `.tmp`
