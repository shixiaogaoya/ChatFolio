# Spec Delta: 密钥获取与保险库（key-provider）

## Purpose

定义微信 4.x 数据库主密钥的本地获取、强制自检、DPAPI 安全存储与外部可插拔扩展协议，在保证主仓库零注入代码的前提下稳定拿到可用密钥并严控隐私与杀软误报风险。

## ADDED Requirements

### Requirement: 最小权限只读内存扫描
`core-key` 必须（MUST）仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 权限读取目标 `Weixin.exe` 进程内存，禁止申请 `PROCESS_ALL_ACCESS` 或向用户微信进程写入内存、注入 DLL 或附加调试器。

#### Scenario: 正常扫描已登录的主账号微信进程
- **WHEN** 用户在微信 4.x 已登录状态下触发只读密钥扫描
- **THEN** 扫描器仅以只读句柄定位候选 32 字节主密钥并完成校验，不修改或终止用户正在运行的微信进程

### Requirement: 密钥必须经真实库首页 HMAC 校验后才能返回
所有渠道（只读扫描、手动输入、外部 CLI 扩展）产出的候选密钥在被系统接受或落盘前，必须（MUST）通过 `core-crypto` 对目标账号真实数据库首页完成 PBKDF2 与 HMAC-SHA512 校验。

#### Scenario: 扫描命中登录过渡态伪密钥或手填错误密钥
- **WHEN** 候选密钥未能通过目标数据库首页 HMAC-SHA512 校验
- **THEN** `KeyProvider` 必须丢弃该候选并继续扫描或返回明确错误码，绝不将该密钥写入本地缓存或用于全库解密

### Requirement: 密钥脱敏与 DPAPI 本地加密保存
主密钥缓存必须（MUST）使用 Windows DPAPI（CurrentUser 作用域）加密存储于本地工作目录，日志、错误消息与界面中仅允许显示 SHA-256 指纹前 8 位或脱敏占位符，严禁输出 64 位十六进制明文。

#### Scenario: 打印密钥结构或复用本地缓存密钥
- **WHEN** 调用密钥类型的调试格式化方法或从 DPAPI 缓存加载密钥
- **THEN** 格式化输出仅展示脱敏指纹，且加载后的密钥在投入解密前须再次通过一次目标库首页校验

### Requirement: 外部 KeyProvider 本地 CLI 标准协议
当只读扫描返回 0 命中时，系统必须（MUST）支持加载 `providers/` 目录下的外部可选 CLI 扩展，通过标准输入输出传递 JSON（严禁使用命令行参数传递密钥或路径敏感字段），并受配置超时时间约束。

#### Scenario: 通过外部扩展获取小号主密钥
- **WHEN** 用户显式触发已安装的外部 `KeyProvider` 且该扩展在超时内于标准输出返回合法 `key_hex`
- **THEN** 主程序对其进行 HMAC 校验，通过后正常纳入 DPAPI 保险库并继续后续解密流程
