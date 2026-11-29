# 设计：Tauri v2 桌面壳层与工作区配置基座

## 上下文与约束

- 工程已具备 6-crate Rust Workspace（MSRV `1.88`，目标平台 `x86_64-pc-windows-msvc`）与双 Job CI 基线（`.github/workflows/ci.yml`）；根 `Cargo.toml` 强制启用 `unsafe_code = "deny"`、`unwrap_used = "deny"` 与 `expect_used = "deny"`。
- 本切片仅搭建桌面壳层、前端骨架、工作区全局配置持久化与 M0 状态探针，遵循 `AGENTS.md` 红线：**核心层与桌面壳层当前零联网**、**严禁写入或锁定微信 `xwechat_files` / `db_storage` 目录**、**不向 Git 提交 `node_modules/`、`dist/` 或超大文件**（受 `scripts/ci/audit_redlines.py` 单文件 512 KiB 与 lockfile 2 MiB 门禁约束）。
- 本地工作目录与全局配置布局须严格对齐 `openspec/README.md` 定义的 `workspace/config.json` 规范。

## 模块边界

1. **前端骨架层（`src/` 与根目录前端配置）**：
   - 采用 React 19 + TypeScript（`strict: true`）+ Vite 6 + Tailwind CSS v4（`@tailwindcss/vite`）+ shadcn/ui 约定组件（`button`、`card`、`badge`、`input`、`separator`、`switch`），配置 `package.json` 中的 `dev`（`vite --port 1420 --strictPort`）、`typecheck`（`tsc --noEmit`）、`build`（`tsc --noEmit && vite build`）与 `tauri` 脚本。
   - `src/lib/tauri.ts` 作为唯一 IPC 适配层封装 `@tauri-apps/api/core` 的 `invoke`；当检测到非 Tauri 浏览器环境（`!isTauri()`）时安全降级为只读演示数据并在界面显著标示，避免前端预览报错。
   - `src/App.tsx` 提供“桌面概览 / 工作区设置”和“M0 核心底座状态”视图，并对 M1–M3 后续规划切片保留明确标注的只读占位导航。
2. **Tauri v2 宿主层（`src-tauri/`）**：
   - `src-tauri/Cargo.toml` 声明 `[lints] workspace = true` 继承全部 Workspace 静态约束，仅依赖 `tauri`（v2）、`serde`、`serde_json` 及 5 个 `memotrace-core-*` crate，不引入任何 HTTP/网络 crate 或 `tauri-plugin-updater`。
   - `src-tauri/tauri.conf.json` 配置 `productName: "MemoTrace"`、`version: "0.1.0"`、`identifier: "io.github.shixiaogaoya.memotrace"`、单主窗口（1200×800，最小 960×640）、`frontendDist: "../dist"` 及严格本地离线 CSP（仅允许 `'self'` / `data:` / `blob:` / `asset:`，禁 `http:`/`https:` 外域）。
   - `src-tauri/capabilities/default.json` 遵循最小权限原则，仅授予 `core:default`；`src-tauri/icons/` 放置合规轻量的 PNG 与含 32×32 RGBA 帧的 ICO 图标。
   - `src-tauri/src/{main.rs,lib.rs,commands.rs,config.rs}` 分离入口装配、命令导出与配置存储逻辑。
3. **CI 适配层（`.github/workflows/ci.yml`）**：
   - `openspec-and-policy`（`ubuntu-latest`）：在既有 OpenSpec 与红线审计流程中增加 `npm ci`、`npm run typecheck` 与 `npm run build`，确保 Linux 环境下前端类型与打包同样受控。
   - `rust-windows`（`windows-latest`）：在 `cargo clippy` 之前新增 `actions/setup-node@v4`（Node 22）、`npm ci` 与 `npm run build`，保证 `tauri-build` 编译期校验 `../dist` 时前端产物已就绪。

## IPC 契约

`src-tauri/src/commands.rs` 与 `src/lib/tauri.ts` 保持字段级一一对应：

- **`get_app_shell_status() -> Result<AppShellStatus, String>`**：
  - 返回桌面壳层与 M0 状态快照：`app_version`（应用版本）、`platform`（运行平台）、`default_workspace_dir`（默认工作目录）、`active_config_path`（当前生效 `config.json` 路径）与 `core_capabilities`（列出 `core-crypto`、`core-key`、`core-db`、`core-media`、`core-export` 5 个核心模块的 `module`、`status`、`detail` 就绪信息）。
- **`get_default_workspace_dir() -> Result<String, String>`**：
  - 返回当前用户的默认工作目录路径（优先 `%LOCALAPPDATA%\MemoTrace\workspace`，缺失时基于 `USERPROFILE` 回退）。
- **`load_global_config() -> Result<GlobalConfig, String>`**：
  - 解析指针定位生效的 `<workspace_dir>/config.json`；若配置文件尚不存在则生成默认 `GlobalConfig` 并原子写入后返回。
- **`save_global_config(config: GlobalConfig) -> Result<GlobalConfig, String>`**：
  - 校验 `workspace_dir` 合法性后原子写入 `<workspace_dir>/config.json`，并同步更新指针文件中的生效路径，返回规范化后的 `GlobalConfig`。

`GlobalConfig` 统一数据结构：
- `schema_version: u32`（默认 `1`）
- `workspace_dir: String`（工作区根目录绝对路径）
- `active_account_id: Option<String>`（当前选中账号 ID，默认 `null`）
- `update_check_enabled: bool`（默认 `false`）
- `proxy_url: Option<String>`（可选代理地址，供后续切片读取）
- `theme: "system" | "light" | "dark"`（默认 `"system"`）

## 配置双层定位、原子落盘与路径红线

1. **双层定位机制**：
   - **引导指针（`<app_local_data>\MemoTrace\bootstrap.json`）**：仅记录当前生效的 `workspace_dir`，解决用户将工作目录迁移至自定义磁盘后桌面端重启找不到 `config.json` 的问题。
   - **业务配置（`<workspace_dir>/config.json`）**：作为 `GlobalConfig` 的唯一权威持久化文件，与账号数据共同隔离在工作目录下。
2. **原子落盘流程**：
   - 写入 `bootstrap.json` 与 `config.json` 均先确保父目录存在，再通过 `OpenOptions::create_new` 在同目录创建排他临时文件，执行 `write_all` 与 `sync_all` 刷盘，最后通过 `fs::rename` 原子替换目标文件。写入或落盘任一步骤失败时清理临时文件并返回错误，不破坏既有可用配置文件。
3. **路径红线守卫**：
   - 保存或切换 `workspace_dir` 前进行路径规范化与逐段检查：拒绝空路径、相对路径，以及任何指向或落入包含 `xwechat_files` 或 `db_storage` 路径段（大小写不敏感）的目录，从配置入口阻断工作区写入微信源数据目录的风险。

## 错误恢复与合规隔离

- **畸形配置显式报错**：`bootstrap.json` 或 `config.json` 内容损坏无法反序列化时，显式返回包含文件路径与解析原因的错误提示，不静默以默认值覆盖用户配置。
- **零越权与零网络**：`src-tauri` 禁止引入 HTTP 客户端；前端禁止使用 `fetch` 等外连调用；`App.tsx` 仅编辑并保存本地配置，不发起进程扫描、数据库读取或网络请求。
- **产物与体积控制**：构建产物 `dist/` 与依赖 `node_modules/` 不进入 Git；图标资源由纯 Python 脚本在本地一次性生成并校验单文件体积远低于 512 KiB，不留临时生成脚本进仓库。
