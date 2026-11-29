# 设计：Windows NSIS 安装版、免安装便携版打包与公开首发脱敏核验

## 上下文与约束

- 承接 `add-ffmpeg-ci`（`fetch_ffmpeg.py` + `tauri.ffmpeg.conf.json`）与 `add-auto-updater`（`tauri-plugin-updater` + minisign 强制验签 + 便携模式拦截安装），完成 M4 最后一块拼图——双形态打包、发布自动化与首发脱敏核验。
- 严格遵循 `AGENTS.md` 五条红线与根 `Cargo.toml` deny lints：
  1. `crates/core-*` 零网络依赖不变，本次不改动 `crates/*`。
  2. 便携模式严格拒绝在微信 `xwechat_files` / `db_storage` 源目录内运行或写盘。
  3. 仅依赖 `fs::symlink_metadata` 与纯标准库校验，不引入 `unsafe` 代码。
  4. 严禁任何真实 `wxid`、私钥、个人配置/数据库或二进制安装包入库；`verify_release_bundle.py` 对仓库和发布产物执行双层脱敏核验。
  5. `ffmpeg` 继续由 `release.yml` 调用 `fetch_ffmpeg.py --verify-lgpl` 在构建期按不可变清单拉取校验后注入，绝不入库。

## 模块边界与数据流

### 1. 统一便携运行形态与路径隔离（`src-tauri/src/portable.rs`、`config.rs`、`updater.rs`、`commands.rs`）

- **`portable.rs` 单一真相源**：
  - 定义 `RuntimeMode::{Installed, Portable}`（`#[serde(rename_all = "snake_case")]`）与 `PORTABLE_MARKER_FILE = ".memotrace-portable"`。
  - `detect_runtime_mode_in_dir(exe_dir: Option<&Path>) -> RuntimeMode`：先确认 `exe_dir` 存在且经 `config::validate_path_outside_wechat_source` 不处于微信源目录，再经 `fs::symlink_metadata(exe_dir.join(".memotrace-portable"))` 校验为非符号链接常规文件；满足则返回 `Portable`，否则回落 `Installed`。
  - `resolve_portable_paths(exe_dir: &Path) -> Result<ConfigPaths, String>`：返回 `app_data_dir = exe_dir.join("data")`、`default_workspace_dir = exe_dir.join("workspace")`，均复核不落入微信源目录。
- **跨模块复用与前端展示**：
  - `config.rs` 提供 `resolve_config_paths_for_exe_dir`，在 `Portable` 下完全脱离 `%LOCALAPPDATA%` 使用程序目录 `data/` 与 `workspace/`；在 `Installed` 下保持既有 `%LOCALAPPDATA%\MemoTrace\workspace` 行为不变。
  - `updater.rs` 直接复用 `crate::portable::detect_runtime_mode*`，消除重复探测逻辑；`AppShellStatus` 新增 `runtime_mode: RuntimeMode`；前端 `UpdaterSection.tsx` 与 `App.tsx` 据此展示运行形态徽标及便携手动覆盖升级指引。
- **NSIS 基础打包参数（`src-tauri/tauri.conf.json`）**：
  - 仅在 `bundle.windows.nsis` 声明 `installMode: "currentUser"`、`languages: ["SimpChinese", "English"]`、`displayLanguageSelector: false`、`compression: "lzma"`；严禁写入 `externalBin` 或 `createUpdaterArtifacts`。

### 2. 发布脚本与脱敏核验流水线（`scripts/ci/`）

- **`prepare_release_config.py`**：输出临时叠加 JSON，固定合并 `bundle.externalBin = ["binaries/ffmpeg"]` 与 `bundle.targets = ["nsis"]`；仅当同时提供非空合法 `--updater-pubkey` 与 HTTPS `--endpoints` 时才开启 `bundle.createUpdaterArtifacts = true` 并注入 `plugins.updater.{pubkey,endpoints}`，保证无公钥的 dry-run 构建也能安全跑通且不生成伪造更新配置。
- **`build_portable_zip.py`**：验证输入可执行文件、`ffmpeg` 二进制及许可文件均为常规非符号链接文件，在临时 staging 目录按确定性结构组装 `MemoTrace.exe`、`ffmpeg.exe`、`.memotrace-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt`，拒绝夹带任何隐私后缀或个人目录，压缩并原子落盘为规范 Portable ZIP。
- **`generate_release_metadata.py`**：为 `--dist-dir` 下全部最终发布包生成排序稳定的 `SHA256SUMS.txt`（标准 `<64-hex>  <filename>` 格式）；当传入 `--nsis-exe`、`.sig` 文件、`--version` 与 HTTPS `--download-base-url` 时生成 Tauri v2 updater `latest.json`（含 `version`、`notes`、`pub_date`、`platforms.windows-x86_64.{signature,url}`），校验签名非空且无私钥/隐私泄露。
- **`verify_release_bundle.py`**：
  - `--repo-only`（接入 `ci.yml` `openspec-and-policy`）：校验 `src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`、`package.json` 版本号三方一致；校验基础 `tauri.conf.json` 不含 `externalBin` 与 `createUpdaterArtifacts`；确认 `THIRD_PARTY_NOTICES.md` 与 `docs/release.md` 存在且无真实 `wxid`/私钥泄露。
  - `--dist-dir <dir>`（接入 `release.yml` 产物上传前硬门禁）：覆盖 `--repo-only` 全部检查，并遍历 `dist-dir` 及逐一展开检查 Portable ZIP 成员（拦截 zip-slip、符号链接、禁用后缀 `.db/.dat/.silk/.dpapi/.key/.pem/.pfx/key_*.statistic` 与敏感文件/目录 `xwechat_files/kvcomm/config.json/manifest.json/fts.db`，抽检文本成员防真实 `wxid` 泄露），核验 Portable ZIP 必需清单、全量复算 `SHA256SUMS.txt`、并校验 `latest.json` 结构与 HTTPS 下载地址（`--require-updater` 时强制存在）。

### 3. 发布工作流与公开文档（`.github/workflows/release.yml`、`THIRD_PARTY_NOTICES.md`、`docs/release.md`）

- **`release.yml`**：监听 `push.tags: ["v*.*.*"]` 与 `workflow_dispatch`（含 `dry_run` 布尔入参），在 `windows-latest` 按序执行红线审计 → OpenSpec 严格校验 → 前后端单测与构建检查 → `fetch_ffmpeg.py --verify-lgpl` → `prepare_release_config.py` → `npx tauri build --bundles nsis --config <overlay>` → `build_portable_zip.py` → `generate_release_metadata.py` → `verify_release_bundle.py --dist-dir` → 上传 Artifact → 仅当非 `dry_run` 且为 tag 触发时创建 **Draft** GitHub Release 供维护者人工抽检后发布。
- **合规与运维文档**：`THIRD_PARTY_NOTICES.md` 汇总 MIT、SILK v3 BSD-3-Clause 与 LGPL-2.1+ FFmpeg 声明及源码获取方式；`docs/release.md` 完整记录 minisign 密钥生成、GitHub Secrets 配置、dry-run 演练与正式发版检查清单；`README.md` 与 `docs/architecture.md` 同步 M0–M4 实际进度与真机未实测留痕。

## 关键技术决策与替代方案

| 决策项 | 选定方案 | 替代方案与放弃原因 |
| :--- | :--- | :--- |
| 便携模式判定来源 | **单一模块 `portable.rs` 供 `config.rs`、`updater.rs`、`commands.rs` 共享** | **在 `config` 与 `updater` 各自独立探测标记文件**：易在符号链接或微信源目录防线上产生语义漂移 |
| 发布叠加配置生成 | **脚本动态生成临时 JSON 传给 `tauri build --config`** | **将 `externalBin`、`createUpdaterArtifacts` 与公钥硬编码进 `tauri.conf.json`**：会破坏无二进制/无私钥的日常开发与 PR CI |
| GitHub Release 发布策略 | **默认创建 Draft Release，经维护者核验后手动 Publish** | **tag 触发直接公开 Publish**：一旦打包产物或签名配置异常会直接暴露给自动更新终端用户 |
| Portable ZIP 中 FFmpeg 命名 | **与 `MemoTrace.exe` 同目录放置 `ffmpeg.exe`** | **保留 `-x86_64-pc-windows-msvc` 后缀或子目录**：`ffmpeg.rs` 首选同目录 `ffmpeg.exe`，结构最简洁且用户目录可读性强 |

## 风险与权衡

- **[风险] `workflow_dispatch` dry-run 场景下维护者可能尚未配置 `TAURI_SIGNING_PRIVATE_KEY` 与 `UPDATER_PUBKEY` Secrets** → **缓解**：`prepare_release_config.py` 与 `release.yml` 在缺少签名 Secrets 时不开启 `createUpdaterArtifacts`（仍完整构建 NSIS 与 Portable ZIP 并通过脱敏门禁）；正式 tag 发版文档 `docs/release.md` 明确列出必需 Secrets 与 `--require-updater` 核验。
- **[风险] 本地开发会话无法运行真实 GitHub Actions `windows-latest` 的 NSIS 打包、签名发布与真机安装验收** → **缓解**：通过 `test_release_scripts.py` 全覆盖 4 个发布脚本的合成目录/ZIP 正反例，`portable.rs`/`config.rs`/`updater.rs` 覆盖便携路径与防线单测；真实 `release.yml` 打包、NSIS 安装与 Portable ZIP 真机实测项独立保留于 `tasks.md` 末节 `[ ]`。
