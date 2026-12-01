# Spec Delta

## REMOVED Requirements

### Requirement: 最小权限只读内存扫描
**Reason**: 为降低公开主仓面临的 DMCA §1201 反规避合规风险，将目标进程内存读取能力从公开主仓物理剥离。
**Migration**: 通过已解密明文 SQLite 目录直连导入、手动导入密钥，或按厂商中立的 `providers/*/provider.json` 标准协议接入本地外部 `KeyProvider`。

### Requirement: 纯 0x0410 只读 Config.Cipher 对象链规则表扫描
**Reason**: 移除公开主仓内针对特定客户端内存结构偏移与 XOR 掩码的硬编码规则表。
**Migration**: 公开主仓仅保留通用 `SQLCipher 4` 逐库验真与解密，按库密钥或偏移解析统一经手动导入或外部 `providers/` 插件接入。

### Requirement: 新旧扫描路径优先与兼容回退及全路径强验真
**Reason**: 公开主仓不再保留内置进程内存扫描回退路径，逐库 `HMAC-SHA512` 强验真闸门并入统一 `KeySet` 验真流程。
**Migration**: 手动导入与外部 `KeyProvider` 两条路径的 `KeyMode`（`Auto` / `Passphrase` / `RawEncKey`）均继续经过 `verify_keyset_against_db_storage` 强制验真。

## MODIFIED Requirements

### Requirement: 统一 KeySet 抽象与逐库首页 HMAC 验真闸门
密钥获取层必须（MUST）统一以 `KeySet` 抽象返回结果，同时兼容单主密钥、按库独立密钥映射（Per-DB Key）、可选离线 V2 图片密钥（`v2_media_key`）及可选离线表情密钥（`emoticon_key`）；手动导入与外部 `KeyProvider` 产出的数据库密钥在被接受或落盘前，必须（MUST）通过 `core-crypto` 对对应真实数据库首页完成 PBKDF2 与 HMAC-SHA512 校验，并向后兼容历史 JSON 与旧版 `vault.dpapi`。

#### Scenario: 扫描命中过渡态伪密钥或手填不匹配的按库密钥
- **WHEN** `KeySet` 中的全局主密钥或某项按库 `db_keys` 未能通过对应真实库首页 HMAC-SHA512 校验
- **THEN** `KeyProvider` 必须丢弃该候选并返回明确错误码，绝不将该密钥写入本地保险库或用于全库解密

#### Scenario: 向后兼容历史保险库并验真含表情密钥的 KeySet
- **WHEN** 加载不含 `emoticon_key` 的历史 JSON/旧版 `vault.dpapi`，或提交包含可选 `emoticon_key` 的新 `KeySet`
- **THEN** 历史数据无损兼容加载，新 `KeySet` 对全部数据库密钥完成首页校验后保留可选离线表情密钥

### Requirement: 外部 KeyProvider 本地 CLI 标准协议
系统必须（MUST）支持扫描顶层工作目录 `providers/*/provider.json`（及安装目录）下的厂商中立外部可选 CLI 扩展，通过 `stdin`/`stdout` JSON 协议传递上下文并兼容接收单 `key_hex`、`db_keys`、`v2_media_key` 与可选 `emoticon_key`（严禁命令行传密钥或敏感路径），且公开主仓不得内置、预置或链接任何第三方密钥提取工具。

#### Scenario: 通过外部扩展获取单主密钥或 Per-DB Key 映射
- **WHEN** 用户显式触发已安装的外部 `KeyProvider` 且该扩展在超时内于标准输出返回合法 `key_hex` 或 `db_keys`（及可选 `v2_media_key`）
- **THEN** 主程序对其中的数据库密钥执行逐库首页 HMAC 校验，通过后纳入对应账号的 `vault.dpapi` 并继续后续流程

#### Scenario: 通过外部扩展获取含可选表情密钥的 KeySet
- **WHEN** 用户显式确认触发已安装的外部 `KeyProvider` 且该扩展返回同时包含 `emoticon_key` 与数据库密钥的响应
- **THEN** 主程序完成数据库密钥首页校验并将 `emoticon_key` 一并加密存入对应账号的 `vault.dpapi`

### Requirement: 三通道密钥获取与强制逐库 HMAC 验真入库
引导向导必须（MUST）在后台线程提供三条合规数据接入通道：已解密明文 SQLite 目录直连导入（`import_plaintext_account`）、手动导入密钥（`import_manual_key`，含 `KeyMode` 与可选 `v2_media_key` / `emoticon_key` 或 `KeySet` JSON）及外部扩展（`run_external_key_provider`），并移除 `scan_account_key` 与 `cancel_key_scan`；所有密钥路径均必须（MUST）通过逐库 `HMAC-SHA512` 验真后写入 `vault.dpapi`，后端擦除明文且前端提交后清空输入。

#### Scenario: 通过纯 0x0410 扫描或手动导入密钥并附加离线 V2 图片密钥
- **WHEN** 用户通过手动导入提交合法单主密钥（含可选离线 V2 图片 AES 密钥/XOR 字节）或 `KeySet` JSON，或检查旧进程扫描命令是否已下线
- **THEN** 手动导入完成逐库首页 `HMAC-SHA512` 验真并加密存入 `accounts/<account_id>/vault.dpapi` 后清空前端与后端内存明文；`scan_account_key` 与 `cancel_key_scan` 不再暴露

#### Scenario: 通过明文目录直导与手动附加表情密钥完成初始化
- **WHEN** 用户通过手动导入附加可选离线 `emoticon_key` 或通过 `import_plaintext_account` 直连明文 SQLite 目录
- **THEN** 手动密钥经逐库校验写入 `vault.dpapi` 含表情密钥指纹；明文目录无需保险库即可完成工作区导入

### Requirement: 密钥明文零回传与结构化脱敏诊断码
向导全部 IPC 响应必须（MUST）严禁回传密钥明文：`VaultSummaryDto` 仅暴露 8 位 SHA-256 指纹（`master_fingerprint`、`v2_media_fingerprint`、`emoticon_key_fingerprint`）、数量与已验真库路径；任意环节失败（含明文目录校验、手动导入或外部扩展失败）均必须（MUST）映射为脱敏 `SetupErrorDto { code, message, hint }`，不得在诊断文本中泄漏明文密钥。

#### Scenario: 验真失败或扫描未命中时返回脱敏 SetupErrorDto
- **WHEN** 手动密钥未通过数据库首页 `HMAC-SHA512` 校验，或格式校验、明文目录校验、外部扩展执行失败
- **THEN** 后端拒绝入库并返回含明确错误码（如 `HMAC_VERIFY_FAILED`、`INVALID_KEY_FORMAT`、`PLAINTEXT_DB_INVALID`）、中文原因与排查建议的 `SetupErrorDto`，不含任何明文密钥字节

#### Scenario: 成功保存含表情密钥的保险库仅返回脱敏指纹
- **WHEN** 引导向导或 `inspect_account_vault` 返回包含可选离线表情密钥的 `VaultSummaryDto`
- **THEN** 响应仅包含 `master_fingerprint`、`v2_media_fingerprint` 与 `emoticon_key_fingerprint` 等 8 位摘要字段，绝不回传明文密钥

## ADDED Requirements

### Requirement: 公开主仓零进程内存读取与静态审计守卫
公开主仓生产代码（`crates/` 与 `src-tauri/`）必须（MUST）完全禁止调用进程内存读取与模块枚举 API（`OpenProcess`、`ReadProcessMemory`、`VirtualQueryEx`、`CreateToolhelp32Snapshot`）、禁止保留 `goblin` PE 逆向扫描依赖或硬编码目标进程偏移与 XOR 掩码，并由 `scripts/ci/audit_redlines.py` 自动审计阻断。

#### Scenario: 生产代码引入进程读取 API 或逆向偏移常量时审计拦截
- **WHEN** 在 `crates/` 或 `src-tauri/` 非测试生产代码中引入 `OpenProcess`、`ReadProcessMemory`、`VirtualQueryEx` 或 `CreateToolhelp32Snapshot` 并运行红线审计脚本
- **THEN** `audit_redlines.py` 立即检出违规位置并返回非零退出码阻断 CI

### Requirement: 已解密明文 SQLite 目录直连导入
桌面引导后端必须（MUST）提供 `import_plaintext_account` 命令，支持用户选择已解密的明文 SQLite 目录（校验包含可读 `SQLite format 3\0` 文件头的核心库、禁止与工作区或源目录重叠并隔离符号链接），将副本原子写入 `accounts/<account_id>/db/` 并标注来源 `plaintext_import`，无需 `vault.dpapi` 即可只读浏览、FTS 检索与离线导出，并在增量同步页提示需重新导入更新。

#### Scenario: 成功导入合法明文 SQLite 目录并拦截重叠路径
- **WHEN** 用户指定合法已解密明文库目录，或传入与当前工作区重叠的非法目录执行 `import_plaintext_account`
- **THEN** 合法目录被隔离复制到 `accounts/<account_id>/db/` 且更新 `active_account_id`；重叠路径或未解密密文库被立即拦截并返回 `WORKSPACE_OVERLAP` 或 `PLAINTEXT_DB_INVALID`
