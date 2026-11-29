# 设计：引导向导、多账号切换与首次解密集成

## 上下文与约束

- 依托 `init-tauri-shell` 建立的 Tauri v2 宿主与 `<workspace_dir>/config.json` 持久化机制，以及 M0 `memotrace-core-key`、`memotrace-core-crypto`、`memotrace-core-db` 底座能力。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` Lint 约束（`unsafe_code = "deny"`、`unwrap_used = "deny"`、`expect_used = "deny"`）：核心层与桌面壳层零联网；对微信 `xwechat_files` / `db_storage` 源目录严格只读；进程扫 Key 仅使用 `0x0410`（`PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`）；日志、错误信息与 IPC 负载严禁出现密钥明文或真实隐私样本。
- 所有耗时阻塞操作（进程扫描、DPAPI 读写、目录遍历、全库并行解密）在 Tauri 命令入口统一经 `tauri::async_runtime::spawn_blocking` 调度，避免阻塞桌面 UI 主线程。

## 模块边界

1. **Tauri 后端引导层（`src-tauri/`）**：
   - `src-tauri/Cargo.toml`：仅新增 `zeroize = "1.8"`（维持 `[lints] workspace = true`，零网络库与 `tauri-plugin-updater`）。
   - `src-tauri/src/setup.rs`：封装账号发现与排序、外部扩展清单扫描、三通道密钥获取与逐库 HMAC 验真入库、`vault.dpapi` 核验摘要、工作目录重叠守卫、首次并行解密、账号激活切换及 `SetupErrorDto` 错误映射。
   - `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs`：声明并注册 8 个异步 IPC 命令，将同步阻塞逻辑委派给 `spawn_blocking`。
2. **React 前端引导层（`src/`）**：
   - `src/lib/tauri.ts`：定义与后端精确对齐的 TypeScript DTO、`SetupErrorDto` 解析器 `parseSetupError` 与 8 个 `invoke` 封装；在非 Tauri 纯浏览器预览模式（`!isTauri()`）下安全降级为仅含 `wxid_synthetic_*` 前缀的合成只读演示数据。
   - `src/components/ui/textarea.tsx`：沿用 `input.tsx` Tailwind v4 Token 的多行输入基础组件，用于输入 `KeySet` JSON。
   - `src/components/SetupWizardPanel.tsx`：提供“账号来源与多账号切换”、“密钥获取与 DPAPI 保险库（三通道）”、“首次只读解密初始化”及“结构化错误诊断区”四个内聚区块，导入成功后立即清空前端密钥输入 state。
   - `src/App.tsx`：将“引导与账号（`wizard`）”迁入主导航并渲染 `<SetupWizardPanel onAccountActivated={...} />`，激活或切换账号后联动刷新顶部状态栏与“桌面概览”配置视图。

## 8 个 Tauri IPC 命令与 `SetupErrorDto` 契约

Tauri v2 命令参数在前端 `invoke` 时按 camelCase 键传递（如 `{ offlineDir }`、`{ input }`、`{ accountId, dbStorageDir }`、`{ accountId }`），返回体字段保持蛇形命名对齐 Rust `Serialize` 结构：

| 命令名 | 入参 | 返回值 | 职责说明 |
| :--- | :--- | :--- | :--- |
| `discover_setup_accounts` | `offline_dir: Option<String>` | `Result<Vec<SetupAccountItem>, SetupErrorDto>` | 聚合 `core-db` 自动探测、手动离线 `xwechat_files` 目录及 `core-key` 已有保险库账号，按 `is_active` 优先、`latest_activity_unix` 降序、`account_id` 升序排列 |
| `list_external_providers` | 无 | `Result<Vec<ExternalProviderItem>, SetupErrorDto>` | 扫描 `<workspace_dir>/providers/` 与安装目录 `providers/` 下 `*/provider.json` 清单，返回能力支持与超时元信息 |
| `scan_account_key` | `input: ScanAccountKeyInput` | `Result<VaultSummaryDto, SetupErrorDto>` | 经 `ReadOnlyMemoryScanner` 执行纯 `0x0410` 只读扫描并强制逐库 HMAC 验真，落盘 `vault.dpapi` 后返回脱敏指纹摘要 |
| `import_manual_key` | `input: ImportManualKeyInput` | `Result<VaultSummaryDto, SetupErrorDto>` | 接收单主密钥（`master_hex` + `KeyMode` + 可选离线 V2 图片 AES/XOR 密钥）或 `KeySet` JSON，经 `Zeroizing` 包装解析并逐库 HMAC 验真入库 |
| `run_external_key_provider` | `input: RunExternalProviderInput` | `Result<VaultSummaryDto, SetupErrorDto>` | 校验 `confirmed == true` 后拉起指定外部 `KeyProvider`（`stdin`/`stdout` JSON），逐库 HMAC 验真入库并返回摘要 |
| `inspect_account_vault` | `account_id: String, db_storage_dir: Option<String>` | `Result<Option<VaultSummaryDto>, SetupErrorDto>` | 保险库不存在返回 `null`；存在则调用 `load_and_verify_vault` 复验并返回脱敏摘要 |
| `run_initial_decrypt` | `input: RunInitialDecryptInput` | `Result<DecryptRunSummaryDto, SetupErrorDto>` | 校验工作目录与 `db_storage_dir` 不重叠，复验 `vault.dpapi` 后并行解密（支持 `force_full` 与 `-wal` 合并），成功后原子更新 `config.json` 中 `active_account_id` |
| `switch_active_account` | `account_id: String` | `Result<GlobalConfig, SetupErrorDto>` | 校验 `account_id` 合法性并原子更新 `<workspace_dir>/config.json` 中的 `active_account_id` |

核心 DTO 字段边界：
- **`SetupAccountItem`**：`account_id`、`wxid`、`display_name`、`source_kind`（`auto_default` | `auto_registry` | `auto_config` | `manual_offline` | `vault_only`）、`source_account_dir`、`db_storage_dir`、`has_source_db_storage`、`has_vault`、`has_decrypted_db`、`is_active`、`latest_activity_unix`、`decrypted_db_count`。
- **`ExternalProviderItem`**：`id`、`name`、`version`、`description`、`source`（`workspace` | `install_dir`）、`timeout_secs`、`supports_per_db_keys`、`supports_v2_media_key`。
- **`VaultSummaryDto`**：`account_id`、`source_kind`、`master_fingerprint`（8 位 SHA-256 指纹）、`per_db_key_count`、`has_v2_media_key`、`v2_media_fingerprint`（8 位 SHA-256 指纹）、`verified_dbs`、`anchor_db`、`saved_at_unix`。
- **`DecryptRunSummaryDto`**：`account_id`、`target_db_dir`、`manifest_path`、`total_found`、`decrypted`、`skipped`、`wal_dbs_merged`、`wal_frames_applied`、`entries`（每项含 `relative_path`、`skipped`、`page_count`、`wal_frames_applied`）。
- **`SetupErrorDto`**：`{ code: String, message: String, hint: String }`，统一覆盖：
  - `core-key` 诊断码：`SCAN_NOT_FOUND`、`HMAC_VERIFY_FAILED`、`PROCESS_NOT_FOUND`、`PROCESS_OPEN_FAILED`、`INVALID_KEY_FORMAT`、`CONFIRMATION_REQUIRED`、`PROVIDER_NOT_FOUND`、`PROVIDER_TIMEOUT`、`VAULT_NOT_FOUND`、`VAULT_INVALIDATED`；
  - `core-crypto` / `core-db` 与参数/路径守卫诊断码：`CRYPTO_ERROR`、`WORKSPACE_OVERLAP`、`INVALID_ARGUMENT`。

## 明文内存擦除与安全隔离

1. **后端 `Zeroizing` 生命周期**：`import_manual_key` 接收的 `secret_payload` 及可选 `offline_v2_key_hex`、`offline_v2_xor_hex` 在进入解析前立即转入 `zeroize::Zeroizing<String>`，解析与 HMAC 验真完成后随作用域退出自动覆写擦除，且任何 `Result::Err` 分支均不拼接原始密钥字节到 `SetupErrorDto.message` 或 `hint`。
2. **前端输入遮罩与即时清理**：单主密钥输入框使用 `type="password"` 遮罩渲染；无论导入成功后返回 `VaultSummaryDto` 还是切换账号，前端立即将 `secretPayload` 与 V2 密钥输入框 state 重置为空字符串 `""`，避免敏感文本长期滞留组件内存。
3. **目录重叠与原子更新保护**：`run_initial_decrypt` 将 `<workspace_dir>` 与 `db_storage_dir` 规范化后校验互不包含、不相等（违者返回 `WORKSPACE_OVERLAP`）；若解密或冒烟校验失败，立即返回 `SetupErrorDto` 且绝不修改 `config.json` 中的 `active_account_id`。
