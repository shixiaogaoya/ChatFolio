# 提案：初始化 Tauri v2 桌面壳层与前端骨架

## Why

M0 核心底座的 5 个功能切片与 `init-ci` 质量门禁均已归档，6-crate 纯离线 Rust Workspace 与 `memotrace-cli` 已具备数据库解密、密钥管理、消息解析、媒体解码与离线导出的基础能力。在进入 M1 向导与 M2 聊天浏览等交互功能前，需要先建立轻量的 Tauri v2 Windows 桌面宿主、现代 React 前端工程骨架、隔离于微信原目录的双层工作区配置持久化机制，以及前后端联动与 CI 前端构建门禁，为后续 M1–M4 桌面功能切片提供可运行、可验证的统一壳层基座。

## What Changes

- **Tauri v2 Windows 宿主工程（`src-tauri/`）**：
  - 将 `src-tauri` 接入根 `Cargo.toml` Workspace，严格继承 `[workspace.lints]`（`unsafe_code = "deny"`、`unwrap_used = "deny"`、`expect_used = "deny"`）。
  - 配置单主窗口（`MemoTrace`）、本地离线 CSP 策略（禁止 `http:`/`https:` 外部域）、仅授予 `core:default` 的 `capabilities/default.json` 以及轻量合规的图标资源 `icons/`。
  - 引入 5 个 M0 核心 crate，不引入任何 HTTP 客户端或外连插件。
- **React 前端工程骨架（`src/`）**：
  - 在仓库根目录引入 React 19 + TypeScript（`strict: true`）+ Vite 6 + Tailwind CSS v4 + shadcn/ui 工程配置与基础 UI 组件。
  - 构建简洁清晰的简体中文桌面壳层界面（左侧导航栏 + 顶部状态栏 + 主内容区），包含“桌面概览 / 工作区设置”与“M0 核心底座状态”视图，并为后续 M1/M2/M3 切片保留明确标注规划状态的占位入口。
  - 通过 `@tauri-apps/api/core` 对接后端 IPC，并在纯浏览器非 Tauri 环境经 `isTauri()` 安全降级为只读演示状态。
- **双层工作区配置持久化与路径红线守卫**：
  - 通过 `%LOCALAPPDATA%\MemoTrace\bootstrap.json` 指针定位当前生效的 `workspace_dir`（默认 `%LOCALAPPDATA%\MemoTrace\workspace`），并将 `GlobalConfig` 持久化至 `<workspace_dir>/config.json`。
  - 使用排他临时文件写入 + `sync_all` + `fs::rename` 原子落盘，覆盖失败不破坏原配置；对 `workspace_dir` 实施规范化路径校验，严禁空路径、相对路径及指向或落入微信 `xwechat_files` / `db_storage` 目录。
- **M0 核心层状态 IPC 探针**：
  - 暴露 `get_app_shell_status`、`get_default_workspace_dir`、`load_global_config`、`save_global_config` 四个命令，联通桌面端与 M0 核心层状态自检及配置读写。
- **CI 前端检查与构建接入**：
  - 扩展 `.github/workflows/ci.yml`：在 `openspec-and-policy`（`ubuntu-latest`）增加前端依赖安装、`typecheck` 与 `build`；在 `rust-windows`（`windows-latest`）前置 Node.js 22 与前端构建，确保 `src-tauri` 编译所需的 `../dist` 目录就绪。
- **明确不做的边界**：
  - 不包含 `add-setup-wizard` 切片的本机多账号识别、只读扫 Key、离线 `xwechat_files` 目录导入或数据库解密向导；
  - 不包含 `add-chat-viewer`、`add-fts-search`、`add-sync-manager` 的聊天浏览、全文检索与增量刷新功能；
  - 不包含 `add-ffmpeg-ci` 的裁剪版 `ffmpeg` sidecar 下载打包，以及 `add-auto-updater` 的 `tauri-plugin-updater` / minisign 联网更新与 `add-release-bundle` 安装包发布。

## Capabilities

### New Capabilities

<!-- 无：init-tauri-shell 为桌面壳层与工程骨架初始化切片，不新增业务能力域（对应能力域为 "—"），不创建 specs/ 目录。 -->

### Modified Capabilities

<!-- 无 -->

## Impact

- **新增文件**：根目录前端工程配置（`package.json`、`package-lock.json`、`index.html`、`vite.config.ts`、`tsconfig.json`、`tsconfig.node.json`、`components.json`）、`src/**` 前端源码、`src-tauri/**` Tauri v2 宿主与图标资源、`openspec/changes/init-tauri-shell/` 规范文档。
- **修改文件**：根 `Cargo.toml`（仅 `[workspace] members` 追加 `"src-tauri"`）、`Cargo.lock`、`.github/workflows/ci.yml`、`openspec/README.md` 与 `README.md` 索引行。
- **合规边界**：`node_modules/` 与 `dist/` 维持 `.gitignore` 忽略不入库；`src-tauri` 与 `src` 严禁引入外部联网代码或 `unwrap`/`expect`/`unsafe`；不触碰任何已有 `crates/core-*` 业务逻辑。
