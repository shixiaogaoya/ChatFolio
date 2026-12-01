## Purpose

规范 `key-provider` 能力域的可外置 JSON 扫 Key 规则表、只读脱敏微信 4.x+ 版本与 PE 特征探测诊断，以及已解密明文 SQLite 目录直导互补入口。

## ADDED Requirements

### Requirement: External JSON ConfigCipherRule and scan rule packs
`core-key` MUST 支持从 `<workspace>/key-rules/*.json`、`<install_dir>/key-rules/*.json` 与显式 `--rules <file-or-dir>` 路径加载符合 `schema_version = 1` 的外置 JSON 规则包（`ExternalKeyRulePack`），严格校验文件非符号链接、体积上限、锚点、偏移边界、`max_blob_len`、`xor_masks_hex` 及十六进制/通配符格式；多来源规则 MUST 按 `Explicit > Workspace > InstallDir > BuiltIn` 优先级以规则名去重覆盖并前置高优先级新规则，自动扫描目录内损坏的单个文件 MUST 记为非致命告警而不阻断内置规则。

#### Scenario: Load external rule pack overriding built-in offsets and reject malformed explicit packs
- **WHEN** 在 `<workspace>/key-rules/` 放置包含自定义 `ConfigCipherRule` 的合法规则包与一个格式损坏的 JSON 文件，或向显式 `load_rule_pack_from_file` 传入越界偏移/`schema_version != 1` 规则包
- **THEN** 有效规则包优先覆盖同名内置规则并被只读扫描器用于解出 `raw_enc_key` 与通过数据库首页 HMAC 验真，目录内坏文件仅产生明确告警，而显式加载非法规则包返回 `INVALID_RULE_PACK` 错误

### Requirement: Sanitized WeChat 4.x version and PE rule diagnostics
`core-key` MUST 提供只读脱敏微信 4.x+ 运行时与 PE 特征诊断能力（`diagnose_pe_bytes` 与 `probe_wechat_runtime_diagnostics`），纯安全解析 PE `.rsrc` 中的 `VS_FIXEDFILEINFO` 提取版本号，输出 8 位 PE `SHA-256` 指纹、命中规则名与兼容 `ConfigCipherRule` 列表；`chatfolio-cli doctor` 与桌面引导向导诊断接口 MUST 严禁回显本地绝对路径、用户名、PID 明细或任何密钥字节。

#### Scenario: Diagnose PE version and rule compatibility with strict redaction
- **WHEN** 针对包含 `.rsrc` `VS_FIXEDFILEINFO`（例如 `4.2.1.18`）与特征锚点的合成 PE 或运行中微信进程执行 `diagnose_pe_bytes` / `chatfolio-cli doctor --json` / `get_key_rules_diagnostics`
- **THEN** 返回准确的脱敏版本号、8 位 PE 指纹、兼容规则提示与已加载规则包汇总，且任何文本与 JSON 输出均不含路径敏感段与明文密钥

### Requirement: Direct import of pre-decrypted plaintext SQLite directory
系统 MUST 通过 `chatfolio-cli import-plaintext` 与桌面端 `import_plaintext_db_dir` 提供“已解密明文 SQLite 目录直导”互补入口：在导入前以只读方式逐一校验源 `.db` 文件具备 `SQLite format 3\0` 魔数且可读、拒绝包含加密 SQLCipher 4 库或与工作区重叠的目录、要求至少存在 1 个微信核心表库，并在账号排他锁保护下以 64 KiB 流式原子复制到 `accounts/<account_id>/db/` 并落盘 `plaintext_import.json`；直导账号在无 `vault.dpapi` 时 MUST 正常兼容浏览、检索、同步概览与离线导出。

#### Scenario: Import valid plaintext SQLite directory cleanly and reject encrypted or overlapping dirs
- **WHEN** 导入合法合成微信明文数据库目录（随后通过 `discover_setup_accounts`、`viewer` 与 `export` 读取），或传入未解密 SQLCipher 4 库目录 / 与工作区重叠目录
- **THEN** 合法明文库以 `plaintext_import` 来源无缝纳入账号列表并可读可导出且源目录未被修改，而加密库与重叠目录被明确错误码拦截
