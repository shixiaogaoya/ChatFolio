# 任务清单：init-tauri-shell

## 1. OpenSpec 规范与索引同步

- [x] 1.1 创建 `openspec/changes/init-tauri-shell/.openspec.yaml`（设置 `skip_specs: true`）、`proposal.md`、`design.md` 与 `tasks.md`
- [x] 1.2 同步更新 `openspec/README.md` 与 `README.md` 路线图中的 `init-tauri-shell` 链接与“进行中”状态，并通过 `npx --yes @fission-ai/openspec validate --all --strict --no-interactive`

## 2. 前端工程骨架（React + Vite + Tailwind v4 + shadcn/ui）

- [x] 2.1 初始化根目录前端配置（`package.json`、`package-lock.json`、`index.html`、`vite.config.ts`、`tsconfig.json`、`tsconfig.node.json`、`components.json`），确保脚本包含 `dev`、`typecheck`、`build`、`tauri`
- [x] 2.2 实现 `src/lib/tauri.ts`（封装 4 个 Tauri v2 IPC 命令并在浏览器环境通过 `isTauri()` 安全降级）与 `src/lib/utils.ts`、`src/index.css`
- [x] 2.3 实现 `src/components/ui/` 基础组件（`button`、`card`、`badge`、`input`、`separator`、`switch`）与 `src/App.tsx` 桌面壳层页面（工作区配置编辑、M0 核心底座状态展示及 M1–M3 规划切片占位）

## 3. Tauri v2 宿主与双层配置持久化

- [x] 3.1 更新根 `Cargo.toml`（仅追加 `"src-tauri"` 成员）并初始化 `src-tauri/Cargo.toml`（继承 `[lints] workspace = true`、零网络依赖）、`build.rs`、`tauri.conf.json`（离线 CSP）、`capabilities/default.json`（仅 `core:default`）与合规轻量的 `icons/` 资源
- [x] 3.2 实现 `src-tauri/src/config.rs`（`GlobalConfig`、`bootstrap.json` + `<workspace_dir>/config.json` 双层定位、排他临时文件原子落盘、`xwechat_files`/`db_storage` 路径红线校验）及完整单元测试
- [x] 3.3 实现 `src-tauri/src/commands.rs`、`lib.rs` 与 `main.rs`（暴露 `get_app_shell_status`、`get_default_workspace_dir`、`load_global_config`、`save_global_config`，严格零 `unwrap`/`expect`/`unsafe`）

## 4. CI 工作流前端接入

- [x] 4.1 更新 `.github/workflows/ci.yml`：在 `openspec-and-policy` 增加 `npm ci`、`npm run typecheck` 与 `npm run build`；在 `rust-windows` 前置 Node.js 22、`npm ci` 与 `npm run build` 确保 `../dist` 就绪

## 5. 本地全量验证、真机运行与远端 CI 触发

- [x] 5.1 本地执行 `npm run typecheck`、`npm run build`、`npx --yes @fission-ai/openspec validate --all --strict --no-interactive`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `python -B scripts/ci/audit_redlines.py` 全部通过
- [x] 5.2 Windows 本机启动 Tauri 桌面壳层（`npm run tauri dev` 或构建产物）实测窗口渲染、M0 状态读取、`config.json` 持久化与 `xwechat_files` 路径红线拦截
- [x] 5.3 推送至 GitHub 仓库并确认远端 GitHub Actions CI（`openspec-and-policy` 与 `rust-windows`）双 Job 均绿色通过（CI Run #46238207019）
