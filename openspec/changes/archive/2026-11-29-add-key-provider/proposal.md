# 提案：实现只读密钥获取、DPAPI 保险库与扩展协议

## Why

微信 4.1.11+ 改变了进程内存中的密钥形态，且不同账号或离线备份目录可能使用单主密钥或按库独立密钥（Per-DB Key）；在手动导入离线 `xwechat_files` 目录时，还可能缺少本机 `kvcomm` 统计文件而需要离线 V2 图片密钥兜底。同时申请过高的进程权限容易触发杀软误报，内置 DLL 注入或调试器代码也会带来较高的合规与维护风险。因此需要建立一套以只读内存扫描为主、基于统一 `KeySet` 建模、严格逐库 HMAC 验真、账号隔离 DPAPI 加密存储并支持标准外部 CLI 扩展的分级密钥获取层。

## What Changes

- 在 `crates/core-key` 统一采用 `KeySet` 密钥集合抽象，同时兼容单主密钥、按库独立密钥映射（Per-DB Key）以及可选保存/手动填入离线 V2 图片密钥（`v2_media_key`）。
- 实现 Windows 最小权限（`PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`）只读进程扫描器，定位 `Weixin.dll` 特征并提取候选密钥。
- 接入 `core-crypto` 首页 PBKDF2 与 HMAC-SHA512 验真闸门，对只读扫描、手动导入与外部 CLI 三条路径产出的 `KeySet` 全局键或各按库密钥对照对应真实库首页逐一自检；全密钥字段严格脱敏（日志/错误/界面仅允许 8 位 SHA-256 指纹）。
- 实现账号隔离的 Windows DPAPI（`CryptProtectData` CurrentUser）本地加密保险库 `accounts/<account_id>/vault.dpapi`，支持本机多账号切换与手动指定离线 `xwechat_files` 目录导入。
- 实现 `ManualKeyProvider` 与扫描顶层工作目录 `providers/*/provider.json`（及安装目录）的外部 CLI 扩展协议（`stdin`/`stdout` JSON 兼容返回单 `key_hex`、`db_keys` 映射表及可选离线 `v2_media_key`），并在 `memotrace-cli` 提供 `scan-key` 探针。

## Capabilities

### New Capabilities

- `key-provider`: `KeySet` 统一密钥抽象、最小权限只读内存扫描、逐库 HMAC 验真闸门、账号隔离 DPAPI 保险库（支持多账号与离线目录导入）与外部 `providers/` CLI 协议

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-key`（依赖 `crates/core-crypto`）、`crates/cli`。
- 安全边界：主仓库严格保持 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 与零远程注入/调试器代码，所有扩展均通过本地进程 `stdin`/`stdout` JSON 协议解耦，严禁通过命令行参数传递密钥。
