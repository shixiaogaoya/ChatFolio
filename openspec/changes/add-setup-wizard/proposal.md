# 提案：实现初始化引导向导、多账号切换与离线目录导入

## Why

`init-tauri-shell` 已完成 Tauri v2 桌面宿主骨架与 `<workspace_dir>/config.json` 持久化，但用户仍无法在桌面端完成初始化配置闭环：缺少对本机微信多账号的自动探测与切换、手动指定离线 `xwechat_files` 目录导入、三通道密钥获取与逐库 HMAC 验真入库（`vault.dpapi`），以及首次只读并行解密与脱敏错误诊断。在进入 M2 聊天浏览与全文检索前，需要补齐 `add-setup-wizard` 小切片，将 M0 `core-key` / `core-crypto` / `core-db` 能力安全接入桌面端引导流程。

## What Changes

- **本机多账号探测、离线目录导入与账号切换**：
  - 聚合本机微信自动探测（默认路径/注册表/配置）、手动指定离线 `xwechat_files` 目录探测以及工作区已有 `vault.dpapi` 账号，按激活状态与最近活跃时间排序呈现。
  - 支持在引导页切换 `active_account_id` 并原子持久化到 `<workspace_dir>/config.json`。
- **三通道密钥获取与强制逐库 HMAC 验真入库**：
  - 通道 A（纯 `0x0410` 只读扫描）：以 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION` 扫描运行期微信进程内存，严禁高权限句柄或注入代码。
  - 通道 B（手动导入）：支持 64 位十六进制单主密钥（可选 `auto` / `raw_enc_key` / `passphrase` 模式及可选离线 V2 图片 AES 密钥/XOR 字节）或 `KeySet` JSON 导入，后端以 `zeroize::Zeroizing` 驻留内存并于校验后擦除，前端提交成功后立即清空输入状态。
  - 通道 C（外部 `providers/` CLI 扩展）：列举工作目录与安装目录 `providers/*/provider.json`，强制校验用户显式勾选确认（`confirmed == true`）后通过 `stdin`/`stdout` JSON 协议执行。
  - 所有通道产出的密钥均须通过逐库 `HMAC-SHA512` 验真后写入账号隔离的 `accounts/<account_id>/vault.dpapi`，前端仅接收 8 位 SHA-256 指纹与脱敏元数据。
- **首次只读并行解密与结构化错误诊断**：
  - 解密前校验 `<workspace_dir>` 与源 `db_storage` 目录不重叠，基于 `vault.dpapi` 复验执行账号隔离并行解密（支持 `force_full` 选项与运行期 `-wal` 帧合并），返回脱敏汇总并在成功后原子更新 `active_account_id`。
  - 统一将后端及核心库错误映射为脱敏结构化 `SetupErrorDto { code, message, hint }`，便于前端直接展示可执行排查建议。
- **明确不做的边界**：
  - 不包含 M2 聊天记录浏览界面（`add-chat-viewer`）、独立 `fts.db` 预分词全文检索（`add-fts-search`）与日常增量同步管理页（`add-sync-manager`）；
  - 不包含 M3 离线导出（`add-html-export`、`add-data-export`）及 M4 `ffmpeg` sidecar / 自动更新 / 安装包分发。

## Capabilities

### New Capabilities

<!-- 无：本切片扩展既有 `key-provider` 与 `sqlcipher-decrypt` 能力域的桌面引导集成契约 -->

### Modified Capabilities

- `key-provider`: 新增桌面引导向导的本机多账号探测与切换、离线 `xwechat_files` 目录导入、三通道密钥获取（`0x0410` 只读扫描 / 手动导入 / 须显式确认的外部 `providers/`）强制 HMAC 验真入库及脱敏指纹/`SetupErrorDto` 返回契约
- `sqlcipher-decrypt`: 新增引导初始化阶段的工作目录重叠校验、基于 `vault.dpapi` 复验的账号隔离并行解密（含 `-wal` 合并统计）、脱敏汇总返回与成功后原子更新 `config.json` 中 `active_account_id` 的契约

## Impact

- **后端（`src-tauri/`）**：`src-tauri/Cargo.toml` 补充 `zeroize = "1.8"`（不引入任何 HTTP/updater 依赖），新增 `src-tauri/src/setup.rs`，扩展 `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs` 注册 8 个引导向导命令及单元测试。
- **前端（`src/`）**：扩展 `src/lib/tauri.ts`（8 个 IPC 封装、非 Tauri 浏览器合成演示数据及 `parseSetupError`），新增 `src/components/ui/textarea.tsx` 与 `src/components/SetupWizardPanel.tsx`，并在 `src/App.tsx` 启用“引导与账号”主导航入口。
- **文档索引**：更新 `openspec/README.md` 与根 `README.md` 中 `add-setup-wizard` 进度与链接；不触碰 `crates/core-*`、`.github/workflows/ci.yml` 与根 `Cargo.toml`。
