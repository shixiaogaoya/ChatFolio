# 提案：Windows NSIS 安装版、免安装便携版打包与公开首发脱敏核验

## Why

- 完成 `add-ffmpeg-ci`（不可变 LGPL `ffmpeg` sidecar）与 `add-auto-updater`（minisign 签名检查更新）后，项目仍缺少完整的 Windows 双形态交付链路（NSIS 安装版与免安装 Portable ZIP 便携版）、自动化发布工作流（`.github/workflows/release.yml`）以及面向公开首发的脱敏与完整性自动化核验门禁。
- 免安装便携版需要将配置与工作区隔离在程序所在目录（`data/` 与 `workspace/`）而不写入 `%LOCALAPPDATA%`，并与更新器便携模式检测共用同一 `.memotrace-portable` 标记探测逻辑，避免状态分叉或符号链接逃逸。
- 公开首发前必须在 CI 中固化版本一致性、无私钥/隐私文件混入、便携包结构完整、LGPL 声明伴随分发与 `SHA256SUMS.txt` / `latest.json` 一致性核验，杜绝任何个人微信数据、私钥或违规二进制被误打包发布。

## What Changes

- **便携模式统一运行形态与路径隔离（`src-tauri/src/` & `src-tauri/tauri.conf.json`）**：
  - 新建 `src-tauri/src/portable.rs`，定义 `RuntimeMode`（`installed` / `portable`）与 `PORTABLE_MARKER_FILE = ".memotrace-portable"`，经 `fs::symlink_metadata` 严格校验常规非符号链接标记且程序目录不落入微信源目录，提供 `resolve_portable_paths` 将 `app_data_dir` 与 `default_workspace_dir` 隔离至 `exe_dir/data` 与 `exe_dir/workspace`。
  - 更新 `src-tauri/src/config.rs`、`updater.rs`、`commands.rs` 与 `lib.rs` 统一复用 `portable.rs`，在 `AppShellStatus` 新增 `runtime_mode` 字段；前端 `src/lib/tauri.ts`、`UpdaterSection.tsx` 与 `App.tsx` 展示运行形态徽标（安装版 / 便携版）与便携覆盖升级指引。
  - 在 `src-tauri/tauri.conf.json` 补充 `bundle.windows.nsis`（`installMode: "currentUser"`、`SimpChinese`/`English`、`lzma`），继续保持基础配置不含 `externalBin` 与 `createUpdaterArtifacts`。
- **纯 Python 3 标准库发布组装与脱敏核验脚本（`scripts/ci/`）**：
  - `prepare_release_config.py`：生成临时发布叠加配置，注入 `bundle.externalBin`、`bundle.targets = ["nsis"]` 及可选的 `createUpdaterArtifacts` / `plugins.updater.{pubkey,endpoints}`。
  - `build_portable_zip.py`：组装包含 `MemoTrace.exe`、`ffmpeg.exe`（同目录）、`.memotrace-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt` 的规范 Portable ZIP，拒绝隐私或临时库文件混入。
  - `generate_release_metadata.py`：生成 `SHA256SUMS.txt` 与 Tauri v2 updater `latest.json`（含 `platforms.windows-x86_64.{signature,url}`，拒绝非 HTTPS 与隐私泄露）。
  - `verify_release_bundle.py`：支持 `--repo-only`（版本一致性、基础配置守卫、文档存在与红线扫描）与 `--dist-dir`（解压复核 Portable ZIP 必需文件、拦截禁用扩展名/目录与真实 `wxid`、核对 `SHA256SUMS.txt` 与 `latest.json`），并配 `test_release_scripts.py` 离线单测。
- **发布工作流、CI 门禁与公开文档同步**：
  - 新增 `.github/workflows/release.yml`（支持 `v*.*.*` tag 与 `workflow_dispatch` `dry_run`），在 `windows-latest` 执行全量红线与单测 → 拉取校验 LGPL `ffmpeg` → 叠加打包 NSIS → 组装 Portable ZIP → 生成元数据 → 脱敏与完整性核验 → 上传 Artifact / 创建 Draft Release。
  - 更新 `.github/workflows/ci.yml` 在 `openspec-and-policy` 增加 `verify_release_bundle.py --repo-only`。
  - 新增 `THIRD_PARTY_NOTICES.md` 与 `docs/release.md`，同步更新 `README.md` 与 `docs/architecture.md` 反映 M0–M4 真实状态与待实测留痕。
- **明确不做的边界**：
  - 不将任何 minisign 私钥、签名证书、`.exe` 或 Portable ZIP 提交进 Git；
  - 不自动推送 Git tag 或触发线上正式 Release 发布，保持 `release.yml` 默认创建 Draft Release 供维护者复核；
  - 不改动 `crates/core-*` 核心离线层与根 `Cargo.toml` 的 deny lints。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `updater` 能力域上增量补充便携形态路径隔离、双形态打包、发布元数据与脱敏核验契约 -->

### Modified Capabilities

- `updater`: 新增便携模式统一路径隔离（`.memotrace-portable` → `data/` 与 `workspace/`）、NSIS 与 Portable ZIP 双形态打包、`SHA256SUMS.txt`/`latest.json` 生成及发布前后脱敏与完整性核验门禁契约

## Impact

- **`src-tauri/src/` & `src-tauri/tauri.conf.json`**：新增 `portable.rs`，统一 `config.rs`/`updater.rs`/`commands.rs` 运行形态探测并配置 NSIS 打包参数。
- **`src/`**：更新 `tauri.ts`、`UpdaterSection.tsx`、`App.tsx` 呈现安装版/便携版运行形态与手动升级指引。
- **`scripts/ci/` & `.github/workflows/`**：新增 4 个发布脚本、离线单测、`release.yml` 及 `ci.yml` 仓库发布前检查。
- **公开文档**：新增 `THIRD_PARTY_NOTICES.md`、`docs/release.md`，同步 `README.md`、`docs/architecture.md` 与 `openspec/README.md`。
