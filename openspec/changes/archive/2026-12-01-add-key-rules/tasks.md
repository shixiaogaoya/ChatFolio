# 任务清单：`add-key-rules`

## 1. 外置 JSON 规则表与脱敏版本诊断（`core-key`）
- [x] 在 `crates/core-key/src/error.rs` 与 `crates/core-key/src/rules.rs` 实现 `ExternalKeyRulePack` 解析校验、优先级加载合入 `load_effective_scan_rules` 及 `VS_FIXEDFILEINFO` 脱敏版本/PE 特征诊断
- [x] 在 `crates/core-key/tests/key_provider_integration.rs` 补充规则覆盖、非法规则拦截、外置规则端到端扫描验真及 PE 版本诊断单测

## 2. CLI `doctor`、`scan-key` 与 `import-plaintext`（`cli`）
- [x] 扩展 `crates/cli/src/main.rs`（`doctor` 支持 `--workspace`/`--rules`/`--weixin-dll`/`--json`）与 `crates/cli/src/cmd_scan_key.rs`（`--rules`）
- [x] 新增 `crates/cli/src/cmd_import_plaintext.rs` 实现明文 SQLite 目录直导并补充 `crates/cli/tests/cli_e2e.rs` 端到端测试

## 3. 桌面宿主规则诊断、明文直导与全工作区联动（`src-tauri`）
- [x] 在 `src-tauri/src/{setup.rs, viewer.rs, export.rs, sync.rs, commands.rs, lib.rs}` 接入外置规则加载、`get_key_rules_diagnostics`、`import_plaintext_db_dir` 与 `plaintext_import.json` 兼容联动并补充集成测试

## 4. 前端引导向导 UI（`src/`）
- [x] 更新 `src/lib/tauri.ts` 与 `src/components/SetupWizardPanel.tsx`，接入规则诊断面板、明文直导按钮/表单与 `plaintext_import` 状态提示

## 5. 全量验收与归档
- [x] 运行 OpenSpec 校验、红线审计、`scripts/ci` Python 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用真实微信 PC 4.x+ 进程测试 `doctor`/向导诊断版本探测，以及从外部已解密明文目录直导并浏览、导出聊天记录
