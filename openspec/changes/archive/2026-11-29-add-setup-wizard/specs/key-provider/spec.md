# Spec Delta: 桌面引导向导多账号与三通道密钥管理（key-provider）

## ADDED Requirements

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
