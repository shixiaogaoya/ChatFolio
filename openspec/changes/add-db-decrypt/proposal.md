# 提案：实现 SQLCipher 4 并行增量解密

## Why

微信 PC 4.x 采用定制 SQLCipher 4（每库独立 16B `salt` + 256,000 轮 PBKDF2-HMAC-SHA512 + 每页 80B HMAC-SHA512/IV）加密所有本地数据库。如果全量阻塞式重复解密大账号十余个分片库，耗时极长且存在中断损坏风险，因此需要先在 `core-crypto` 打通高速、只读且可增量续传的解密内核。

## What Changes

- 在 `crates/core-crypto` 实现单库密钥派生与 4096 字节分页 HMAC-SHA512 校验 + AES-256-CBC 解密。
- 引入 `rayon` 多库并行调度、基于源文件大小与 `mtime` 的增量跳过以及“临时文件 + 原子替换 + SQLite 冒烟查询”机制。
- 提供纯代码合成 SQLCipher 4 加密库测试工厂，并在 `memotrace-cli` 暴露 `decrypt` 探针子命令。

## Capabilities

### New Capabilities

- `sqlcipher-decrypt`: SQLCipher 4 逐库 PBKDF2-HMAC-SHA512 派生、AES-256-CBC 分页解密、基于大小与修改时间的增量跳过和原子落盘

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-crypto`、`crates/cli`。
- 前置/依赖：支持从命令行或测试向量直接传入 64 位 Hex 密钥先验证解密链路，待 `add-key-provider` 落地后无缝对接。
