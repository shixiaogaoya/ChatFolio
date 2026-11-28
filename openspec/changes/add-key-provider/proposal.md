# 提案：实现只读密钥获取、DPAPI 保险库与扩展协议

## Why

微信 4.1.11+ 改变了进程内存中的密钥形态，旧式十六进制字面量扫描已失效；同时申请过高的进程权限容易触发杀软误报，而直接内置 DLL 注入或调试器代码又会带来较高的合规与维护风险。因此需要建立一套以只读内存扫描为主、严格 HMAC 自检、DPAPI 本地安全缓存并支持标准外部 CLI 扩展的分级密钥获取层。

## What Changes

- 在 `crates/core-key` 实现 Windows 最小权限（`PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`）只读进程扫描器，定位 `Weixin.dll` 特征并提取主密钥。
- 接入 `core-crypto` 首页 HMAC 当场自检，剔除登录过渡态伪密钥；强化 `KeyHex` 脱敏与 Windows DPAPI 本地加密缓存。
- 实现 `ManualKeyProvider` 与 `providers/` 目录外部 CLI 扩展协议，并在 `memotrace-cli` 提供 `scan-key` 探针。

## Capabilities

### New Capabilities

- `key-provider`: 只读内存扫描、HMAC 当场自检、手动 Key 导入、DPAPI 本地缓存与外部 `providers/` CLI 协议接口定义

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-key`（依赖 `crates/core-crypto`）、`crates/cli`。
- 安全边界：主仓库严格零远程注入与调试器代码，所有扩展均通过本地进程 `stdin`/`stdout` JSON 协议解耦。
