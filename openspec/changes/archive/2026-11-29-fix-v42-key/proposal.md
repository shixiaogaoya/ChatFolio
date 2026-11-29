# 提案：支持微信 4.1.10+/4.2 raw_enc_key 直解与 Config.Cipher 只读扫描

## Why

Windows 微信 `4.1.10+` 与 `4.2.x` 在登录后会擦除内存中的原始 passphrase，改为在运行期 `com.Tencent.WCDB.Config.Cipher` 对象链中以循环 XOR 混淆形式保存每个数据库独立派生后的 32 字节 `raw_enc_key` 与 16 字节 `salt`（格式为 `x'<64hex_raw_enc_key><32hex_salt>'`）。当前 `core-crypto` 仅支持对密钥执行 256,000 轮 PBKDF2-HMAC-SHA512 派生，`core-key` 扫描器也仅扫描传统明文 `x'...'` 且单区上限 32 MiB 会跳过包含锚点字符串的 `Weixin.dll` `.rdata` 节区（59+ MiB），导致新版微信无法完成只读扫描与解密。

## What Changes

- 在 `crates/core-crypto` 引入 `KeyMode`（`Auto` / `Passphrase` / `RawEncKey`）与 `ResolvedKeyMode`，支持直接以 `raw_enc_key` 执行 2 轮 `mac_key` 派生与 HMAC-SHA512/AES-256-CBC 解密，同时完全兼容旧版 `passphrase`（256,000 轮 PBKDF2）及 `-wal` 帧合并；`KeySet` JSON 扩展可选模式字段并向后兼容无模式声明的旧 JSON。
- 在 `crates/core-key` 的 `scanner.rs` 新增纯 `0x0410`（`PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`）只读的 `ConfigCipherRule` 结构化规则表，内置微信 `4.1.10+`/`4.2` 对象链偏移与 XOR 掩码（含明文兜底），支持 `Weixin.dll` PE `RVA` 快速定位、256 MiB 单区上限与 4 MiB 流式分块扫描，并按 `embedded_salt` 优先逐库验真填充 Per-DB `KeySet`，未覆盖时回退传统扫描；同步扩展 `vault.dpapi` 与外部 `KeyProvider` 协议的 `KeyMode` 往返支持。
- 补齐 `raw_enc_key` 双模式与 `Config.Cipher` 对象链合成单测，并基于本机微信 `4.2.0.13` 与系统 `ffmpeg` 完成 M0 剩余 3 项真机验收。

## Capabilities

### New Capabilities

<!-- 无 -->

### Modified Capabilities

- `sqlcipher-decrypt`: 新增 `raw_enc_key` 直解与 `passphrase` 双模式兼容、首页自动判定及 `KeySet` 密钥模式向后兼容持久化
- `key-provider`: 新增纯 `0x0410` 只读 `Config.Cipher` 对象链规则表扫描、流式分块与新旧版本兼容回退及 `vault.dpapi` 模式保留

## Impact

- 影响范围：`crates/core-crypto`、`crates/core-key`、`crates/cli`。
- 安全与合规：严格维持 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`）最小只读权限与零注入/零调试器代码，核心层零网络依赖，全路径仅输出 8 位 SHA-256 指纹且真隐私与大二进制不入库。
