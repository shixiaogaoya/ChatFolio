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
