# Spec Delta: 密钥获取与保险库（key-provider）

## Purpose

定义微信 4.x 数据库与离线媒体密钥的统一 `KeySet` 建模、本地只读获取、强制逐库自检、账号隔离 DPAPI 安全存储及外部可插拔扩展协议，在保证主仓库最小权限与零注入代码的前提下稳定获取可用密钥并严控隐私风险。

## ADDED Requirements

### Requirement: 最小权限只读内存扫描
`core-key` 必须（MUST）仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 权限读取目标 `Weixin.exe` 进程内存，禁止申请 `PROCESS_ALL_ACCESS` 或向用户微信进程写入内存、注入 DLL 或附加调试器。

#### Scenario: 正常扫描已登录的主账号微信进程
- **WHEN** 用户在微信 4.x 已登录状态下触发只读密钥扫描
- **THEN** 扫描器仅以只读句柄定位候选 32 字节密钥并完成校验，不修改或终止用户正在运行的微信进程

### Requirement: 统一 KeySet 抽象与逐库首页 HMAC 验真闸门
密钥获取层必须（MUST）统一以 `KeySet` 抽象返回结果，同时兼容单主密钥、按库独立密钥映射（Per-DB Key）及可选离线 V2 图片密钥（`v2_media_key`）；只读扫描、手动导入、外部 CLI 三条路径产出的数据库密钥在被接受或落盘前，必须（MUST）通过 `core-crypto` 对对应真实数据库首页完成 PBKDF2 与 HMAC-SHA512 校验。

#### Scenario: 扫描命中过渡态伪密钥或手填不匹配的按库密钥
- **WHEN** `KeySet` 中的全局主密钥或某项按库 `db_keys` 密钥未能通过对应真实库首页 HMAC-SHA512 校验
- **THEN** `KeyProvider` 必须丢弃该候选并继续扫描或返回明确错误码，绝不将该密钥写入本地保险库或用于全库解密

### Requirement: 全密钥脱敏与账号隔离 DPAPI 保险库
每个账号的 `KeySet` 缓存必须（MUST）使用 Windows DPAPI（CurrentUser 作用域）加密存储于 `accounts/<account_id>/vault.dpapi`，同时支持本机多账号切换与手动指定离线 `xwechat_files` 目录导入；日志、错误消息与界面中对全部密钥字段仅允许显示 8 位 SHA-256 指纹或脱敏占位符，严禁输出明文。

#### Scenario: 多账号隔离保存、离线导入与缓存复用
- **WHEN** 为不同账号或离线导入的 `xwechat_files` 目录保存 `KeySet`（含可选离线 `v2_media_key`），或打印密钥调试信息并从 `vault.dpapi` 加载复用
- **THEN** 各账号保险库相互隔离落盘，调试/错误输出仅展示 8 位 SHA-256 指纹，且加载后的数据库密钥在投入解密前须再次通过对应真实库首页校验

### Requirement: 外部 KeyProvider 本地 CLI 标准协议
当只读扫描返回 0 命中或需要按库独立密钥时，系统必须（MUST）支持扫描顶层工作目录 `providers/*/provider.json`（及安装目录）下的外部可选 CLI 扩展，通过 `stdin`/`stdout` JSON 协议传递上下文并兼容接收单 `key_hex`、`db_keys` 映射表及可选离线 `v2_media_key`（严禁使用命令行参数传递密钥或敏感路径字段），并受配置超时时间约束。

#### Scenario: 通过外部扩展获取单主密钥或 Per-DB Key 映射
- **WHEN** 用户显式触发已安装的外部 `KeyProvider` 且该扩展在超时内于标准输出返回合法 `key_hex` 或 `db_keys`（及可选 `v2_media_key`）
- **THEN** 主程序对其中的数据库密钥执行逐库首页 HMAC 校验，通过后纳入对应账号的 `vault.dpapi` 并继续后续流程
