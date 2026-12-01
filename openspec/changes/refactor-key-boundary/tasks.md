# Tasks

## 1. 核心密钥模型扩展（`crates/core-crypto`）

- [ ] 1.1 在 `crates/core-crypto/src/key.rs` 新增严格脱敏且实现 `Zeroize + ZeroizeOnDrop` 的 `OfflineEmoticonKey`（16 字节 AES-128-CBC 密钥与 8 位 SHA-256 指纹），扩展 `KeySet` 增加向后兼容字段 `emoticon_key: Option<OfflineEmoticonKey>`，支持 `KeySet::from_json_str` 解析 `emoticon_key` / `emoticon_key_hex` 并在 `lib.rs` 导出
- [ ] 1.2 在 `crates/core-crypto` 补充 `OfflineEmoticonKey` 脱敏、`Debug`/`Display` 零泄露及新旧 `KeySet` JSON 往返单元测试，运行 `cargo test -p chatfolio-core-crypto` 通过

## 2. 剥离内置进程扫描与扩展外部协议（`crates/core-key`）

- [ ] 2.1 删除 `crates/core-key/src/scanner.rs` 与 `lib.rs` 全部内存/PE 扫描导出，移除 `model.rs` 的 `MIN_PROCESS_READ_ACCESS`，并从 `crates/core-key/Cargo.toml` 删去 `goblin` 及进程读取/调试相关 `windows-sys` features
- [ ] 2.2 精简 `crates/core-key/src/win32_ffi.rs`，彻底删除 `ProcessMemoryReader`、`enumerate_processes_by_name`、`find_module_in_process` 与全部 `OpenProcess`/`ReadProcessMemory`/`VirtualQueryEx`/`CreateToolhelp32Snapshot` FFI，仅保留 `DPAPI`、`ProcessTreeJob` 与控制台无回显输入
- [ ] 2.3 扩展 `vault.rs`（`AccountSourceKind::PlaintextImport`、保留 `LocalProcess` 反序列化兼容、可选 `emoticon_key_hex` 与 `read_vault_metadata_and_media_keys`）、`manual.rs` 与 `external.rs`（`provider.json` 响应支持可选 `emoticon_key`），并更新 `crates/core-key/tests/key_provider_integration.rs` 后运行 `cargo test -p chatfolio-core-key` 通过

## 3. 离线表情密钥验真兜底（`crates/core-media`）

- [ ] 3.1 在 `crates/core-media/src/emoji.rs` 新增 `resolve_and_verify_emoticon_key_with_offline`（无本机 `kvcomm` 时回退 `OfflineEmoticonKey` 并强制经样本明文魔数头 `PNG/GIF/JPEG/WEBP/BMP/WxAM` 校验绑定）
- [ ] 3.2 在 `crates/core-media` 补充离线表情密钥验真成功与错误密钥样本拒绝单元测试，运行 `cargo test -p chatfolio-core-media` 通过

## 4. CLI 密钥子命令重构（`crates/cli`）

- [ ] 4.1 将 `crates/cli/src/cmd_scan_key.rs` 重构为 `cmd_key.rs`（`chatfolio-cli key` 支持 `--manual-key-stdin`、`--keyset-stdin`、`--provider <id> --confirm-provider`、`--list-providers`、`--load-vault`），对旧 `scan-key` 参数返回明确迁出提示与非零退出码，同步更新 `doctor` 文案与 `crates/cli/tests/cli_e2e.rs` 并运行 `cargo test -p chatfolio-cli` 通过

## 5. 桌面宿主明文直导与密钥边界收敛（`src-tauri/`）

- [ ] 5.1 移除 `src-tauri/src/lib.rs`、`commands.rs` 与 `setup.rs` 中的 `scan_account_key`、`cancel_key_scan` 命令，移除 `SetupErrorDto` 扫描错误码并补充明文导入错误码 `PLAINTEXT_DB_INVALID`
- [ ] 5.2 在 `src-tauri/src/setup.rs` 实现 `import_plaintext_account`（校验可读 `SQLite format 3\0` 核心库、拦截符号链接与工作区/源目录重叠、在 `ViewerState::acquire_write_guard` 保护下隔离复制至 `accounts/<account_id>/db/` 并标注 `plaintext_import`），同步在 `sync.rs` 识别 `plaintext_import` 状态并返回只读重新导入提示
- [ ] 5.3 扩展 `import_manual_key`、`run_external_key_provider`、`VaultSummaryDto`（新增 `emoticon_key_fingerprint`）及 `viewer.rs` / `export.rs` 联调 `read_vault_metadata_and_media_keys` 并在任务结束擦除内存密钥；补全单测后运行 `cargo test -p chatfolio-app` 通过

## 6. 前端三入口向导与同步提示改造（`src/`）

- [ ] 6.1 更新 `src/lib/tauri.ts`、`src/components/SetupWizardPanel.tsx`、`src/components/sync/SyncManagerWorkspace.tsx` 及 `src/lib/synthetic*Demo.ts`，移除进程扫 Key UI 与进度条，落地「明文库直连导入 / 手填或 JSON 密钥 / 外部 `providers/` 插件」三入口中立引导并补全可选表情密钥输入框，通过 `npm run typecheck` 与 `npm run build`

## 7. 红线审计升级与文档中立化（`scripts/ci/` & Docs）

- [ ] 7.1 升级 `scripts/ci/audit_redlines.py` 与 `scripts/ci/test_audit_redlines.py`，在全仓生产代码禁止 `OpenProcess`、`ReadProcessMemory`、`VirtualQueryEx`、`CreateToolhelp32Snapshot`，并运行 `python -B -m unittest discover -s scripts/ci -p "test_*.py" -v` 与 `python -B scripts/ci/audit_redlines.py` 通过
- [ ] 7.2 同步更新 `AGENTS.md` 红线 #3、`openspec/config.yaml`、`docs/architecture.md` 与 `README.md` 去除进程内存扫 Key 描述并确保无任何外部提取工具导流

## 8. 综合门禁验证与真机人工验收留痕

- [ ] 8.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`python -B scripts/ci/audit_redlines.py`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`npm run typecheck`、`npm run build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p chatfolio-cli -- doctor` 全部通过
- [ ] 8.2 【需 Windows 真机人工验收】在 Windows 桌面端实测已解密明文库目录直连导入进入浏览/检索/导出，以及外部 `providers/*/provider.json` 返回含 `emoticon_key` 响应并离线渲染自定义表情（未实测不得勾选）
