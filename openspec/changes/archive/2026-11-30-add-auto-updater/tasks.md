# 任务清单：add-auto-updater

## 1. OpenSpec 规范草案与索引同步

- [x] 1.1 起草 `openspec/changes/add-auto-updater/{.openspec.yaml,proposal.md,design.md,tasks.md}` 与新建能力域规范 `specs/updater/spec.md`（遵守中文规范与五条红线），并通过 `npx --yes @fission-ai/openspec validate add-auto-updater --strict --no-interactive`
- [x] 1.2 同步更新 `openspec/README.md`（将 `add-ffmpeg-ci` 标为 `已归档（含未实测留痕）`，将 `add-auto-updater` 链入并标为 `进行中`）并通过全量 OpenSpec 严格校验

## 2. 桌面宿主 `tauri-plugin-updater` 集成与离线单测（`src-tauri`）

- [x] 2.1 在 `src-tauri/Cargo.toml` 添加 `tauri-plugin-updater = "2"`（保持 `crates/core-*` 绝对零网络与基础 `src-tauri/tauri.conf.json` 不含 `createUpdaterArtifacts`），在 `src-tauri/src/error.rs` 补充脱敏 `UPDATER_*` 错误构造函数
- [x] 2.2 新建 `src-tauri/src/updater.rs` 实现 `UpdaterState`、精确 DTO 契约、minisign 公钥/端点解析与未配置安全降级、`proxy_url` 协议校验与凭据脱敏、并发锁与取消标志、便携模式检测（`.memotrace-portable` 常规非符号链接文件），并在 `commands.rs` 与 `lib.rs` 注册插件及 4 个 IPC 命令（`get_updater_status`、`check_for_updates`、`download_and_install_update`、`cancel_update_download`）
- [x] 2.3 在 `src-tauri/src/updater.rs` 补充离线单元测试（开关关闭零网络、公钥缺失/占位符/格式校验、代理协议与凭据脱敏、并发锁与取消标志、便携模式拦截），通过 `cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p memotrace-app` 与 `python -B scripts/ci/audit_redlines.py`

## 3. 前端设置页更新面板与静默启动检查（`src/`）

- [x] 3.1 更新 `src/lib/tauri.ts` 新增与后端对齐的更新 DTO 类型、4 个 IPC 命令封装、`listenUpdateProgress`（监听 `"updater://progress"`）及非桌面浏览器只读演示模式本地 mock（零外连）
- [x] 3.2 新建 `src/components/settings/UpdaterSection.tsx` 并接入 `src/App.tsx`（展示版本、公钥状态、代理脱敏摘要、便携提醒、纯文本安全更新说明且禁用 `dangerouslySetInnerHTML`、下载进度条与取消；仅在 `isTauriRuntime() && config.update_check_enabled === true` 首次启动静默检查一次），通过 `npm run typecheck` 与 `npm run build`

## 4. 本地全量门禁与需真实签名 Release 实测项

- [x] 4.1 本地执行全量门禁：`npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`python -B scripts/ci/audit_redlines.py`、`python -B -m unittest discover -s scripts/ci -p "test_*.py" -v`、`npm run typecheck`、`npm run build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo run -p memotrace-cli -- doctor`
- [ ] 4.2 需真实签名 Release 端到端下载安装实测：注入正式 minisign 公钥并发布真实签名 `latest.json` 与安装包后，在 Windows 真机实测通过代理检查更新、下载进度、minisign 验签拦截与通过、NSIS 静默升级及便携目录 `.memotrace-portable` 安装拦截（待实测留痕：需真实签名 Release 产物与 Windows 真机环境）

## Workflow follow-up

- 待第 1–3 节与 4.1 全量本地门禁通过且独立审查 `LGTM` 后（4.2 真机真实签名 Release 实测项按项目留痕规范如实保留未勾选状态），执行 `npx --yes @fission-ai/openspec archive add-auto-updater` 归档合入 `openspec/specs/updater/spec.md`。
