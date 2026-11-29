# 任务清单：add-setup-wizard

## 1. OpenSpec 规范与索引同步

- [x] 1.1 创建 `openspec/changes/add-setup-wizard/.openspec.yaml`、`proposal.md`、`design.md`、`tasks.md` 及 `specs/{key-provider,sqlcipher-decrypt}/spec.md`（不设 `skip_specs: true`，delta spec 不含 `## Purpose`）
- [x] 1.2 更新 `openspec/README.md` 与根 `README.md` 中的 `add-setup-wizard` 链接与状态，并通过 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`

## 2. Tauri v2 后端引导向导与单元测试（`src-tauri/`）

- [x] 2.1 在 `src-tauri/Cargo.toml` 补充 `zeroize = "1.8"` 并保持 `[lints] workspace = true` 与零网络依赖
- [x] 2.2 实现 `src-tauri/src/setup.rs`：多账号聚合探测与排序、外部 `providers/` 清单扫描、三通道密钥获取（`0x0410` 只读扫描 / `Zeroizing` 手动导入 / 须 `confirmed == true` 的外部扩展）与逐库 HMAC 验真入库、`vault.dpapi` 复验摘要、工作目录重叠守卫、首次并行解密（含 `-wal` 合并统计与成功后更新 `active_account_id`）及 `SetupErrorDto` 脱敏诊断映射
- [x] 2.3 在 `src-tauri/src/commands.rs` 与 `src-tauri/src/lib.rs` 注册 8 个 `spawn_blocking` 异步引导命令，并在 `src-tauri/src/setup.rs` 补全基于 `memotrace_core_crypto::test_support` 与 `tempfile` 的单元测试（覆盖错键拦截、未确认拦截、目录重叠拦截、解密激活与零明文泄漏检查）

## 3. React 前端引导向导与 IPC 对接（`src/`）

- [x] 3.1 扩展 `src/lib/tauri.ts` 对接 8 个 Tauri v2 命令与 `SetupErrorDto` 解析，并为 `!isTauri()` 浏览器模式提供仅使用 `wxid_synthetic_*` 前缀的合成演示数据
- [x] 3.2 新增 `src/components/ui/textarea.tsx` 与 `src/components/SetupWizardPanel.tsx`（账号探测/离线目录导入/切换、三通道密钥获取与保险库指纹摘要、手动密钥输入遮罩与提交后清空 state、外部扩展显式确认勾选、首次解密统计与结构化错误诊断卡）
- [x] 3.3 更新 `src/App.tsx`：将“引导与账号”接入主导航并渲染 `SetupWizardPanel`，在账号切换或解密激活后同步刷新全局配置与壳层状态

## 4. 本地静态检查、单测与红线门禁验证

- [x] 4.1 本地执行 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`npm run typecheck`、`npm run build`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`python -B scripts/ci/audit_redlines.py`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor` 全部通过

## 5. 本机窗口实测与远端 CI 验证

- [ ] 5.1 Windows 本机启动 Tauri 桌面窗口（`npm run tauri dev` 或构建产物），实测本机多账号探测/切换、手动指定离线 `xwechat_files` 目录导入、三通道密钥入库（含错误密钥拦截诊断）、首次只读并行解密及状态持久化
- [ ] 5.2 推送至 GitHub 仓库并确认远端 GitHub Actions CI（`openspec-and-policy` 与 `rust-windows`）双 Job 均绿色通过
