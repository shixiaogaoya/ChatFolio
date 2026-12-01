# 技术设计：`add-key-rules`

## 1. 外置 JSON 规则包模型与优先级合并（`core-key`）

1. **`ExternalKeyRulePack` (`schema_version = 1`)**：
   - 文件大小上限 `MAX_RULE_FILE_BYTES = 256 * 1024`，拒绝符号链接；`pack_id` 与各规则 `name` 非空且不超过 64 字符（排除路径分隔符与控制字符）。
   - `config_cipher_rules` 支持 `anchor_string` 或 `anchor_hex`（二选一非空）、偏移边界 `<= 0x10000`、`max_blob_len` 在 `1..=65536`、`xor_masks_hex` 允许 `""` 表示无混淆兜底且单条掩码 `<= 1024` 字节。
   - `pe_rules` 支持空格分隔十六进制及 `??` 单字节通配符（`pattern_hex`）或 ASCII 字面串（`pattern_ascii`）。
   - `memory_markers` 支持 `marker_ascii` / `marker_hex`、`key_offset` 限定 `[-4096, 4096]`、`encoding` 枚举 `raw32 | ascii_hex64`。
2. **加载顺序与去重策略**：
   - 按 `BuiltIn < InstallDir/key-rules < Workspace/key-rules < Explicit` 顺序叠加，相同规则 `name` 由高优先级覆盖，高优先级新增规则排在低优先级之前，使新版本兼容规则优先命中。
   - 显式传入 `--rules` 失败立即返回 `KeyError::InvalidRulePack`（码 `INVALID_RULE_PACK`）；工作区或安装目录中的损坏文件记入 `LoadedRuleSetReport.warnings`，不影响其余合法规则包与内置规则。

## 2. 纯 Rust 脱敏版本与 PE 特征探测诊断

- 新增 `extract_pe_file_version(pe_bytes)`：借助 `goblin::pe::PE::parse` 定位 `.rsrc` 节区切片并在纯安全 Rust 中匹配 `VS_FIXEDFILEINFO` 魔数 `0xFEEF04BD`（小端字节序 `[0xBD, 0x04, 0xEF, 0xFE]`）及 `dwStrucVersion == 0x0001_0000`，提取 `"{major}.{minor}.{build}.{rev}"`；支持 `version_matches_range` 处理 `"4.2.x"` 通配范围。
- `probe_wechat_runtime_diagnostics(rules, pe_path_override)` 若未传 `pe_path_override`，仅通过 `0x0410` 枚举进程与 `Weixin.dll` 模块并读取字节调用 `diagnose_pe_bytes`，返回的 `WechatRuntimeDiagnostics` 仅含脱敏 `status`、`process_count`、`is_64bit`、8 位 `pe_fingerprint`、`detected_version`、命中规则名与中文提示，绝不包含任何磁盘路径或敏感信息。

## 3. 明文 SQLite 目录直导与工作区兼容联动

- `accounts/<account_id>/plaintext_import.json` 记录 `schema_version`、`account_id`、`wxid`、`imported_at_unix`、`imported_db_count`、脱敏来源标记与可选 `source_account_dir`（媒体源目录只读关联）。
- 直导前获取账号排他守卫（`FtsDecryptGuard` + `AccountWriteGuard`），校验源 `db_dir` 与工作区不重叠、无 `..`/符号链接，递归检查 `.db` 均以 `SQLite format 3\0` 开头且至少包含 1 个微信核心表（`session.db`、`contact.db`、`message*.db` 或 `biz_message*.db`），64 KiB 分块流式原子复制并校验不写入源目录。
- `viewer.rs`、`export.rs`、`sync.rs`、`setup.rs` 在缺失 `vault.dpapi` 时平滑回退读取 `plaintext_import.json`，使直导账号无需密钥即可完整浏览、构建 `fts.db` 与执行离线导出。
