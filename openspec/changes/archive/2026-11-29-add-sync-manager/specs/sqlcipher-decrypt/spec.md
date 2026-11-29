# Spec Delta: 日常增量差异预检、同步时间记录与异常保护（sqlcipher-decrypt）

## ADDED Requirements

### Requirement: DecryptManifest 最近同步时间戳向后兼容字段
`DecryptManifest` 必须（MUST）新增可选字段 `last_synced_unix: Option<u64>`（使用 `#[serde(default)]` 反序列化）；当 `decrypt_account` 全部待处理数据库均成功解密并原子落盘 `manifest.json` 时，引擎必须（MUST）自动将该字段更新为当前 Unix 秒级时间戳；反序列化不含 `last_synced_unix` 的旧版 `manifest.json` 时必须（MUST）兼容并默认解析为 `None`。

#### Scenario: 成功解密落盘更新 last_synced_unix 且兼容旧版清单 JSON
- **WHEN** `decrypt_account` 成功完成全部源数据库与 `-wal` 合并落盘，以及加载一份不包含 `last_synced_unix` 字段的历史 `manifest.json`
- **THEN** 成功落盘后的 `manifest.json` 自动记录 `last_synced_unix: Some(ts)`，旧版清单 JSON 无报错反序列化为 `last_synced_unix: None`

### Requirement: 纯只读账户增量同步差异预检接口
`core-crypto` 必须（MUST）提供纯只读 `inspect_account_sync_diff(options)` 返回 `SyncDiffPreview { total_source_dbs, unchanged_dbs, changed_dbs: Vec<SyncDbDiffItem>, pending_wal_dbs, manifest_exists, last_synced_unix }`（含 `NewDb`、`TargetMissing`、`DbModified`、`WalModified`、`DbAndWalModified` 原因）；该接口必须（MUST）仅比对源 `.db`/`-wal` 元数据、`manifest.json` 与 `accounts/<account_id>/db/` 文件，不创建/修改文件、不加锁且不要求密钥，并支撑 `memotrace-cli decrypt --dry-run`。

#### Scenario: 无密钥只读预检精确识别新增、目标缺失与主库/WAL 变更
- **WHEN** 在不提供任何密钥的情况下调用 `inspect_account_sync_diff`（或运行 `memotrace-cli decrypt --dry-run`）检查包含未变更库、新增库、目标明文库缺失、`db` 修改、`-wal` 修改及双修改的 `db_storage` 目录
- **THEN** 接口准确返回总源库数、未变更数、待合并 `-wal` 数、`manifest_exists`、`last_synced_unix` 与逐库 `SyncDiffReason`，且源目录、目标 `db/` 目录及 `manifest.json` 均保持未创建/未修改状态

### Requirement: 增量同步重叠校验、保险库复验与失败保护已有可用副本
桌面端增量同步流程必须（MUST）先执行 `ensure_no_workspace_overlap` 路径重叠校验，再通过 `load_and_verify_vault` 复验 `vault.dpapi` 后调用 `decrypt_account`（源目录严格只读，合并运行期已提交 `-wal` 帧）；若发生 `SourceModifiedDuringDecrypt`、保险库校验失败或单库解密校验失败，系统必须（MUST）中止替换并确保不覆盖既有可用明文库或旧 `fts.db`。

#### Scenario: 同步期间源库并发写入触发 SourceModifiedDuringDecrypt 或保险库失效时保护既有副本
- **WHEN** 在已有可用明文库与 `fts.db` 的账号上发起增量同步，并在过程中触发 `vault.dpapi` 校验失败或源库并发修改导致 `SourceModifiedDuringDecrypt`
- **THEN** 后端立即中止并保留上次已验证可用的 `accounts/<account_id>/db/` 明文库及既有 `fts.db` 完整可用，不产生半成品覆盖
