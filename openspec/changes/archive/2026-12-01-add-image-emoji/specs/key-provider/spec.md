## Purpose

规范 `key-provider` 在本地无 `kvcomm` 统计目录场景下对离线表情包 AES-128 密钥的导入、外部协议解析、DPAPI 持久化与指纹脱敏能力。

## ADDED Requirements

### Requirement: Offline emoticon key support and DPAPI persistence
`core-crypto` 与 `core-key` SHALL 支持在 `KeySet`、手动导入、外部 `KeyProvider` JSON 协议与 `vault.dpapi` 中可选携带 16 字节 `OfflineEmoticonKey`（`emoticon_key`），且 MUST NOT 在日志、报错或前端 DTO 中回显明文密钥字节或完整十六进制串。

#### Scenario: Round-trip emoticon key through DPAPI vault
- **WHEN** 用户或外部提供方导入包含有效 32 位十六进制 `emoticon_key` 的 `KeySet` 并写入账号 `vault.dpapi`
- **THEN** 重新从工作区读取离线媒体密钥时 MUST 还原相同的 16 字节 `OfflineEmoticonKey` 与 8 位 SHA-256 指纹，且向后兼容仅包含 `v2_media_key` 的旧版 `vault.dpapi` 载荷

#### Scenario: Redacted formatting and zeroization
- **WHEN** 通过 `Debug`、`Display` 或向导摘要 DTO 输出 `OfflineEmoticonKey`
- **THEN** 仅输出脱敏后的 8 位 SHA-256 指纹，且密钥载体在释放时 MUST 擦除内存中的明文副本
