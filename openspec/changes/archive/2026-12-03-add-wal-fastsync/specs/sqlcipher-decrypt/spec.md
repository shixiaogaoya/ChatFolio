# Spec Delta: WAL-only 增量快路径、崩断保护与两阶段锁外预解密（sqlcipher-decrypt）

## ADDED Requirements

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
