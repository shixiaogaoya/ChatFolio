# 提案：初始化 CI 质量门禁与红线自动化审计

## Why

M0 核心底座的 5 个功能切片（`add-db-decrypt`、`add-key-provider`、`add-message-db`、`add-media-decode`、`fix-v42-key`）已合入基线，但在合入代码与推进后续 M1–M4 切片前，仓库缺少自动化的持续集成与合规守卫：OpenSpec 规范校验、`cargo clippy`/`test`/`doctor` 以及 `AGENTS.md` 中的五条红线（`core-*` 零网络、Win32 最小只读权限与 `unsafe` 隔离、隐私与大二进制禁入库、Workspace lints 守卫）目前仅靠本地手工执行，容易在提交或 PR 合并时发生退化或误提交敏感样本。

## What Changes

- 新增跨平台红线审计脚本 `scripts/ci/audit_redlines.py` 与单元测试 `scripts/ci/test_audit_redlines.py`（仅用 Python 3 标准库），自动覆盖：
  - **Workspace Lints 守卫**：校验根 `Cargo.toml` 启用 `unsafe_code = "deny"`、`unwrap_used = "deny"`、`expect_used = "deny"`，且各 `crates/*/Cargo.toml` 继承 `[lints] workspace = true`。
  - **`crates/core-*` 零网络依赖与源码审计**：在完整模式下解析 `cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc` 普通依赖传递图，拒绝 HTTP/TLS/网络 crate；并扫描 `crates/core-*` 生产代码，拒绝 `std::net`、`WinHttp`、`InternetOpen`、`URLDownloadToFile` 等外连符号。
  - **Win32 最小权限与 `allow(unsafe_code)` 白名单**：禁止生产代码出现 `PROCESS_ALL_ACCESS`、`PROCESS_VM_WRITE`、注入/调试器 API 及越权权限掩码；将 `#[allow(unsafe_code)]` 严格限定在 `crates/core-key/src/win32_ffi.rs` 与 `crates/core-media/src/silk_ffi.rs` 白名单内（跳过第三方 `crates/core-media/vendor/silk/`）。
  - **Git 跟踪文件隐私与大二进制门禁**：基于 `git ls-files` 拦截 `.db`/`.dat`/`.silk`/`.exe`/`key_*.statistic`/`ffmpeg*` 等禁止文件、超限文件（普通 512 KiB、文本 lockfile 2 MiB）、私钥块、非合成 `wxid_` 及含个人绝对路径的 `xwechat_files` 片段。
- 新增 GitHub Actions 工作流 `.github/workflows/ci.yml`，配置 `push`/`pull_request`（`main` 分支）与 `workflow_dispatch` 触发，拆分为 `openspec-and-policy`（`ubuntu-latest` 快速门禁）与 `rust-windows`（`windows-latest` 全量编译、测试、`memotrace-cli doctor` 与完整红线审计）两个 Job。
- 明确**不做的边界**：
  - 不下载或打包裁剪版 LGPL `ffmpeg` sidecar（留待 M4 的 `add-ffmpeg-ci` 切片）。
  - 不包含 M1 前端（Node/Vite/TypeScript）或 Tauri v2 桌面打包/构建步骤（待 `init-tauri-shell` 引入后再增量扩展）。

## Capabilities

### New Capabilities

<!-- 无：init-ci 为基础设施与质量门禁切片，不新增业务能力域（对应能力域为 "—"），不创建 specs/ 目录。 -->

### Modified Capabilities

<!-- 无 -->

## Impact

- 新增文件：`.github/workflows/ci.yml`、`scripts/ci/audit_redlines.py`、`scripts/ci/test_audit_redlines.py` 及 `openspec/changes/init-ci/` 规划文档。
- 索引同步：更新 `openspec/README.md` 与 `README.md` 路线图中的 `init-ci` 状态与链接。
- 运行边界：CI 仅使用仓库内合成样本与只读权限（`permissions: contents: read`），不引入外网下载的 `ffmpeg` 二进制，不修改现有 `crates/` Rust 业务代码。
