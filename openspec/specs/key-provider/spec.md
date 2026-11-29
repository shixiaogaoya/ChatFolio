# key-provider Specification

## Purpose

定义微信 4.x 数据库与离线媒体密钥的统一 `KeySet` 建模、本地只读获取、强制逐库自检、账号隔离 DPAPI 安全存储及外部可插拔扩展协议，在保证主仓库最小权限与零注入代码的前提下稳定获取可用密钥并严控隐私风险。

## Requirements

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

### Requirement: 纯 0x0410 只读 Config.Cipher 对象链规则表扫描
`core-key` 必须（MUST）在 `scanner.rs` 提供结构化 `ConfigCipherRule` 规则表（默认内置微信 4.1.10+/4.2 锚点字符串、对象链偏移与 XOR 掩码），并在仅申请 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`）只读权限下通过流式分块与随机只读读取定位 `Config.Cipher` 数据缓冲区、解码出候选 `raw_enc_key` 与可选 `salt`，按 `salt` 优先对照真实数据库首页执行 `HMAC-SHA512` 校验后生成按库 `db_keys`（标记 `KeyMode::RawEncKey`）的 `KeySet`。

#### Scenario: 扫描微信 4.1.10+/4.2 内存对象链并抵御大节区与干扰节点
- **WHEN** 目标进程或内存镜像中存在超过 32 MiB 的只读模块节区、多个包含 XOR 掩码加密 `x'<64hex><32hex>'` 的 `Config.Cipher` 节点以及干扰伪节点
- **THEN** 扫描器在不提升进程访问权限、不注入代码且不漏扫大节区的前提下解出全部有效按库 `raw_enc_key`，通过逐库首页 `HMAC-SHA512` 验真并剔除干扰节点，并在 `vault.dpapi` 往返中保留 `KeyMode::RawEncKey`

### Requirement: 新旧扫描路径优先与兼容回退及全路径强验真
只读扫描器必须（MUST）优先执行 `ConfigCipherRule` 对象链扫描；当未完整覆盖目标库或 0 命中时，必须（MUST）自动回退至传统 `x'...'` 标记与 ASCII 十六进制流式扫描（兼容 `RawEncKey` 与 `Passphrase`），且所有候选密钥在返回或写入 `vault.dpapi` 前必须（MUST）通过 `verify_keyset_against_db_storage` 强制逐库验真闸门。

#### Scenario: 无 Config.Cipher 对象时回退传统扫描与外部协议模式透传
- **WHEN** 运行在仅暴露传统内存 `x'...'` / 原始 32 字节密钥的旧版环境或外部 `KeyProvider` 返回带 `key_mode` / `db_key_modes` 的响应
- **THEN** 扫描器自动回退传统通道提取密钥并保留对应 `KeyMode`，所有密钥均经真实库首页 `HMAC-SHA512` 验真后放行

### Requirement: 桌面引导向导本机多账号探测、离线目录导入与切换
桌面引导后端必须（MUST）通过 `discover_setup_accounts` 只读聚合本机自动探测账号、手动指定离线 `xwechat_files` 目录账号及工作区已有 `vault.dpapi` 账号，按激活状态优先与最近活跃时间降序返回 `SetupAccountItem` 列表，并支持经 `switch_active_account` 校验后原子更新 `<workspace_dir>/config.json` 中的 `active_account_id`。

#### Scenario: 探测本机多账号与手动指定离线 xwechat_files 目录
- **WHEN** 用户在引导向导触发重新探测本机账号或输入存在的离线 `xwechat_files` 路径执行探测
- **THEN** 系统返回包含来源类型、`has_source_db_storage`、`has_vault`、`has_decrypted_db`、`is_active` 与 `decrypted_db_count` 的脱敏候选列表，且不修改源目录

#### Scenario: 切换当前激活账号
- **WHEN** 用户选择合法账号并触发切换为当前账号
- **THEN** 系统校验 `account_id` 合法性并将 `active_account_id` 原子写入 `<workspace_dir>/config.json` 后返回更新后的 `GlobalConfig`

### Requirement: 三通道密钥获取与强制逐库 HMAC 验真入库
引导向导必须在后台线程提供纯 `0x0410` 只读扫 Key（`scan_account_key`）、手动导入（`import_manual_key`，支持单主密钥含 `KeyMode` 与可选离线 V2 图片密钥或 `KeySet` JSON）及外部扩展（`run_external_key_provider`）三条路径；全部数据库密钥均必须（MUST）通过逐库 `HMAC-SHA512` 验真后写入 `vault.dpapi`（支持 `inspect_account_vault` 复验），后端必须（MUST）用 `zeroize::Zeroizing` 擦除明文且前端提交后必须（MUST）立即清空输入状态。

#### Scenario: 通过纯 0x0410 扫描或手动导入密钥并附加离线 V2 图片密钥
- **WHEN** 用户触发只读进程扫描，或通过手动导入提交合法单主密钥（含可选离线 V2 图片 AES 密钥/XOR 字节）或 `KeySet` JSON
- **THEN** 后端完成逐库首页 `HMAC-SHA512` 验真并加密存入 `accounts/<account_id>/vault.dpapi`，擦除后端临时明文与前端输入 state 后返回 `VaultSummaryDto`

### Requirement: 外部 KeyProvider 扩展显式确认闸门
系统必须（MUST）通过 `list_external_providers` 枚举工作目录与安装目录 `providers/*/provider.json` 清单；调用 `run_external_key_provider` 拉起外部扩展前，后端必须（MUST）校验 `confirmed == true`，未获显式确认时严禁启动子进程并返回 `CONFIRMATION_REQUIRED`。

#### Scenario: 未经显式确认触发外部 KeyProvider 被拦截
- **WHEN** 调用 `run_external_key_provider` 时 `confirmed` 为 `false`
- **THEN** 后端不得拉起外部本地程序，立即返回错误码为 `CONFIRMATION_REQUIRED` 的 `SetupErrorDto`

### Requirement: 密钥明文零回传与结构化脱敏诊断码
向导全部 IPC 响应必须（MUST）严禁回传密钥明文：`VaultSummaryDto` 仅暴露 8 位 SHA-256 指纹（`master_fingerprint`、`v2_media_fingerprint`）、数量与已验真库路径；任意环节失败均必须（MUST）映射为脱敏 `SetupErrorDto { code, message, hint }`，不得在诊断文本中泄漏明文密钥。

#### Scenario: 验真失败或扫描未命中时返回脱敏 SetupErrorDto
- **WHEN** 手动密钥未通过数据库首页 `HMAC-SHA512` 校验，或只读扫描、进程打开、格式校验失败
- **THEN** 后端拒绝入库并返回含明确错误码（如 `HMAC_VERIFY_FAILED`、`SCAN_NOT_FOUND`、`INVALID_KEY_FORMAT`）、中文原因与排查建议的 `SetupErrorDto`，不含任何明文密钥字节
