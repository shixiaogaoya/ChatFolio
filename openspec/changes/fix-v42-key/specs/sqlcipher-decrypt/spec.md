# Spec Delta: 数据库增量解密双模式兼容（sqlcipher-decrypt）

## Purpose

扩展 `sqlcipher-decrypt` 能力域以同时支持微信 4.1.10+/4.2 运行期提取的已派生 `raw_enc_key` 直解与传统 `passphrase`（256,000 轮 PBKDF2）双模式解密，并在 `KeySet` 持久化中向后兼容保留密钥模式。

## ADDED Requirements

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
