# 提案：集成 Tauri 签名检查更新、代理脱敏与便携模式保护

## Why

- MemoTrace 桌面端在设置项中已预留 `update_check_enabled`（默认关闭）与 `proxy_url` 配置，但尚未接入真实的签名更新检查、下载安装与进度反馈能力；用户无法在保持本地隐私与可验证完整性的前提下获取新版本。
- 按 `AGENTS.md` 第 1 条红线，更新网络能力必须严格限定在 `src-tauri` 桌面宿主内，绝不允许渗入 `crates/core-*`；同时必须强制启用 minisign 公钥验签，在开发构建或尚未注入正式发布公钥时安全降级而不崩溃、更不得跳过验签。
- 面向免安装便携版（Portable ZIP，同目录含 `.memotrace-portable` 标记文件），自动就地覆写会破坏便携目录结构与权限边界，需要保留只读版本检查能力并显式拦截就地安装。

## What Changes

- **宿主独占 `tauri-plugin-updater` 依赖隔离（`src-tauri/Cargo.toml`）**：
  - 仅在 `src-tauri/Cargo.toml` 引入 `tauri-plugin-updater = "2"`（及必要的 `url` 依赖），`crates/core-*` 保持绝对零网络依赖；基础 `src-tauri/tauri.conf.json` 保持不开启 `createUpdaterArtifacts`，避免本地开发构建依赖发布私钥。
- **桌面宿主更新引擎与安全控制（`src-tauri/src/`）**：
  - 新建 `src-tauri/src/updater.rs` 实现 `UpdaterState`（并发互斥锁防重入 `UPDATER_BUSY`、取消标志 `AtomicBool`、缓存待安装更新）及 4 个 IPC 命令：`get_updater_status`、`check_for_updates`、`download_and_install_update`、`cancel_update_download`，并在检查/下载/验签/安装阶段向前端推送 `"updater://progress"`（`UpdateProgressDto`）事件。
  - **minisign 强制验签与未配置安全降级**：按 `tauri.conf.json` `plugins.updater` → 编译期 `option_env!("MEMOTRACE_UPDATER_PUBKEY")` 优先级解析公钥与端点，拒绝缺失、空值、明显占位符或非法 base64 minisign 格式；未配置时应用正常启动、`configured = false`，手动检查返回 `status = "not_configured"`，安装返回 `UPDATER_NOT_CONFIGURED`，绝不跳过验签。
  - **默认关闭零请求与代理凭据脱敏**：`manual: false` 且 `update_check_enabled == false` 时不发起任何网络请求，直接返回 `status = "disabled"`；`proxy_url` 仅放行 `http`/`https`/`socks5`/`socks5h` 且必须含 host，透传给 `updater_builder().proxy(url)`，向前端展示（`proxy_display`）与所有错误消息一律剥离 `username:password@` 凭据。
  - **便携模式只读检查与安装保护**：通过 `is_portable_mode` / `is_portable_mode_in_dir` 检测可执行同目录常规非符号链接文件 `.memotrace-portable`；便携模式下 `can_auto_install = false`，允许检查更新但调用 `download_and_install_update` 时拦截返回 `UPDATER_PORTABLE_UNSUPPORTED`。
  - 在 `src-tauri/src/error.rs` 新增脱敏 `UPDATER_*` 错误码构造（含 `UPDATER_BUSY`、`UPDATER_NOT_CONFIGURED`、`UPDATER_PORTABLE_UNSUPPORTED`、`UPDATER_SIGNATURE_INVALID`、`UPDATER_CHECK_FAILED`、`UPDATER_DOWNLOAD_FAILED` 等），并在 `commands.rs` 与 `lib.rs` 注册插件、状态与命令。
- **前端更新面板与启动静默检查（`src/`）**：
  - 在 `src/lib/tauri.ts` 新增与后端对齐的 DTO 类型、4 个 IPC 命令封装、`listenUpdateProgress` 及非桌面浏览器只读演示模式本地 mock（零外连）。
  - 新建 `src/components/settings/UpdaterSection.tsx` 并在 `src/App.tsx` 接入：展示当前版本、公钥状态、脱敏代理摘要与便携模式提示，提供“立即检查更新”、“下载并安装”、“取消下载”与进度条；更新说明一律纯文本安全渲染，严禁 `dangerouslySetInnerHTML`；首次配置加载仅当 `isTauriRuntime() && config.update_check_enabled === true` 时静默触发一次 `checkForUpdates({ manual: false })`。
- **明确不做的边界**：
  - 不在基础 `src-tauri/tauri.conf.json` 开启 `createUpdaterArtifacts`，不将任何 minisign 私钥写入仓库；
  - 不涉及 `add-release-bundle`（NSIS / Portable ZIP 构建发布工作流、`latest.json` 生成与公开首发脱敏核验）；
  - 不向 `crates/core-*` 引入任何 HTTP/TLS/URL 客户端依赖。

## Capabilities

### New Capabilities

- `updater`: 定义基于 `tauri-plugin-updater` 的宿主独占签名更新检查、minisign 强制验签与未配置安全降级、默认关闭零请求、代理协议校验与凭据脱敏、并发防重入取消以及便携模式安装保护契约

### Modified Capabilities

<!-- 无：本切片新增独立 `updater` 能力域 -->

## Impact

- **`src-tauri/Cargo.toml` & `Cargo.lock`**：仅在桌面宿主 crate 新增 `tauri-plugin-updater = "2"`，`crates/core-*` 零网络审计继续全绿。
- **`src-tauri/src/`**：新增 `updater.rs`，更新 `error.rs`、`commands.rs`、`lib.rs` 并补全离线单元测试。
- **`src/`**：更新 `src/lib/tauri.ts`、`src/App.tsx`，新增 `src/components/settings/UpdaterSection.tsx`。
