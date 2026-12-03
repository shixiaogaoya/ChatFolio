# ChatFolio 发版与公开首发核验指南

本文档面向项目维护者，说明如何生成 minisign 更新签名密钥、配置 GitHub Secrets、理解“推送 `main` 编译打包 + 打 tag 仅复验发布”的双段流水线、执行 `release.yml` 演练（`dry_run`）与正式 Windows 双形态（NSIS 安装版 + 免安装 Portable ZIP）发版，以及公开首发前的脱敏与完整性核验步骤。

## 1. 发布产物形态

每次正式 Windows x64 发布产出以下文件（统一经 `verify_release_bundle.py --dist-dir` 门禁验收）：

| 产物 | 说明 | 数据目录策略 | 自动更新支持 |
| :--- | :--- | :--- | :--- |
| `ChatFolio_<ver>_x64-setup.exe` | Windows 完整版 NSIS 安装包（内置 LGPL FFmpeg，`currentUser`、升级跳过卸载询问页直接覆盖） | `%LOCALAPPDATA%\ChatFolio\workspace`（可自定义） | 支持（`windows-x86_64` 轨道，需 minisign 签名匹配） |
| `ChatFolio_<ver>_x64-setup.exe.sig` | 完整版 NSIS 安装包的 minisign 签名文件 | — | 供 `latest.json` 与 `tauri-plugin-updater` 验签 |
| `ChatFolio_<ver>_x64-lite-setup.exe` | Windows 纯净版 NSIS 安装包（不含内置 FFmpeg；可自动探测系统 `PATH` 或手填路径） | `%LOCALAPPDATA%\ChatFolio\workspace`（可自定义） | 支持（`windows-x86_64-lite` 独立轨道，不覆回完整版） |
| `ChatFolio_<ver>_x64-lite-setup.exe.sig` | 纯净版 NSIS 安装包的 minisign 签名文件 | — | 供 `latest.json` 与 `tauri-plugin-updater` 验签 |
| `ChatFolio-<ver>-windows-x64-portable.zip` | 完整版免安装便携包（7 项：`ChatFolio.exe`、`ffmpeg.exe`、`.chatfolio-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt`） | 程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%` | 仅只读检查，拒绝自动覆写（防破坏便携目录） |
| `ChatFolio-<ver>-windows-x64-lite-portable.zip` | 纯净版免安装便携包（5 项：不含 `ffmpeg.exe` 与 `THIRD_PARTY_FFMPEG_LGPL.txt`） | 程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%` | 仅只读检查，拒绝自动覆写（防破坏便携目录） |
| `latest.json` | Tauri v2 updater 元数据（同时包含 `windows-x86_64` 与 `windows-x86_64-lite` 双轨道入口） | — | 指向 HTTPS 安装包与签名 |
| `SHA256SUMS.txt` | 全部最终发布文件的 SHA-256 校验清单 | — | 供用户离线核验完整性 |

## 2. 生成 minisign 签名密钥（仅维护者离线保管）

> [!CAUTION]
> **严禁**将 `TAURI_SIGNING_PRIVATE_KEY`（`.key` 私钥内容）或私钥口令提交进 Git 仓库、PR 评论、构建日志或 `tauri.conf.json`。

在本地安装 Tauri CLI 后，执行以下命令在仓库外部安全目录生成密钥对：

```powershell
# 在仓库目录之外执行，例如专用离线密码管理目录
npx tauri signer generate -w "$HOME\chatfolio-release-signing.key"
```

命令会输出：
1. 私钥文件内容（妥善备份至离线密码管理器，对应 GitHub Secret `TAURI_SIGNING_PRIVATE_KEY`）；
2. 私钥口令（对应 GitHub Secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，如设为空则可留空）；
3. 一行 Base64 编码的 **minisign 公钥**（对应 GitHub Secret `CHATFOLIO_UPDATER_PUBKEY`）。

## 3. 配置 GitHub Actions Secrets

在仓库 `Settings → Secrets and variables → Actions → Repository secrets` 中配置：

| Secret 名称 | 是否必填 | 说明 |
| :--- | :--- | :--- |
| `TAURI_SIGNING_PRIVATE_KEY` | 正式签名发版必填 | `tauri signer generate` 生成的私钥文本内容 |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | 私钥设口令时必填 | 解密私钥所用口令 |
| `CHATFOLIO_UPDATER_PUBKEY` | 正式签名发版必填 | 与私钥配对的 Base64 minisign 公钥，供构建期叠加注入 `plugins.updater.pubkey` 与编译期环境变量 |

> [!NOTE]
> 双段发版架构约定如下：
> - **打包阶段（`ci.yml`）**：仅在推送 `main` 且涉及代码/依赖/打包清单/构建配置变更，或手动触发 `ci.yml`（`Actions → CI → Run workflow`）时运行并行作业 `bundle-windows`（PR 阶段不打包，纯文档/README/截图/OpenSpec 变更推送到 `main` 会经 `changes` 作业自动跳过 `rust-windows` 与 `bundle-windows`，节省算力且隔离发布私钥）。正式打 tag 应始终指向已产出已签名 `chatfolio-windows-<sha>` 产物的代码/版本提交。只有在推送 `main` 时才会注入可选签名密钥；若未配置上述 Secrets，会构建无签名产物并在 `bundle-metadata.json` 中显式标记 `signature_status = "unsigned"`，上传保留 30 天的 `chatfolio-windows-<sha>` artifact。
> - **发布阶段（`release.yml`）**：运行在轻量 Linux Runner 上，不再重复编译。先以仓库四方一致版本（`Cargo.toml` / `src-tauri/tauri.conf.json` 为准）校对发布 tag，等待同一提交 `<sha>` 上 `ci.yml` 的 `rust-windows` 与 `bundle-windows` 均成功，随后跨工作流下载该 artifact 并复验 SHA-256、隐私与版本号。
> - **签名强门禁**：正式发布（非预发布、非 `dry_run`）发现产物为 `unsigned`、或只配置了一半 Secrets 时，流水线会直接失败阻断；预发布 tag（如 `v0.1.0-rc.1`）与 `workflow_dispatch` + `dry_run: true` 允许无签名产物演练或挂出 **Pre-release**（不生成或剔除 `latest.json`，不占用 `/releases/latest`）。

## 4. 发版前本地核验（版本号与红线）

正式打 tag 前，先确保以下四处版本号完全一致（例如 `0.1.0`），安装包最终版本号以仓库源码为准，tag 只用于校验一致性并触发发布：

1. 根 `Cargo.toml` 的 `[workspace.package].version`
2. `src-tauri/Cargo.toml` 的 `[package].version`
3. `src-tauri/tauri.conf.json` 的 `"version"`
4. `package.json` 的 `"version"`

然后在本机运行全量门禁：

```powershell
npx --yes @fission-ai/openspec validate --all --strict --no-interactive
python -B scripts/ci/audit_redlines.py
python -B -m unittest discover -s scripts/ci -p "test_*.py" -v
python -B scripts/ci/fetch_ffmpeg.py --verify-manifest
python -B scripts/ci/verify_release_bundle.py --repo-only --tag v0.1.0
npm run typecheck
npm run build
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p chatfolio-cli -- doctor
```

## 5. 演练（`dry_run`）、预发布与正式发布流程

新流程将耗时编译前移至推送 `main` 的 `ci.yml`：每次提交只编译打包一次，待 `ci.yml`（含 `rust-windows` 与 `bundle-windows`）全绿并产出 `chatfolio-windows-<sha>` artifact 后，打 tag 触发 `release.yml` 通常可在 1–2 分钟内完成下载复验与 GitHub Release 创建（无需等待长达 20+ 分钟的重复编译；若 `ci.yml` 仍在运行，`release.yml` 会自动轮询等待最多 30 分钟）。

### 第一步：推送 `main` 完成 CI 单次编译与打包

1. 合并或推送到 `main` 后，等待 `CI` 工作流中的 `openspec-and-policy`、`rust-windows` 与 `bundle-windows` 全部通过；
2. 如暂未打 tag 即可先执行手动无 Release 演练（`dry_run = true`）：在 GitHub 仓库打开 `Actions → Release Windows → Run workflow`，保持 `dry_run` 为 `true` 并触发运行，核对跨工作流下载、SHA-256 复验、版本校对与隐私门禁全部通过；也可下载 CI 生成的 `chatfolio-windows-<sha>` 抽检：
   - NSIS 安装版可正常安装至当前用户目录并启动，留空 `ffmpeg_path` 时设置页显示 `内置 LGPL sidecar`；
   - Portable ZIP 解压后根目录包含 7 项必需文件，双击 `ChatFolio.exe` 后设置页显示 `便携版（数据隔离于程序目录）`，配置落盘在程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%`；
   - 核对便携版下点击更新不会触发自动覆写。
3. **挂出 Pre-release 供验收**：待对应提交的 `ci.yml` 完成后，对同一提交推送 `v0.1.0-rc.1` 类预发布 tag（或在 `Run workflow` 将 `dry_run` 设为 `false`、`release_tag` 填 `v0.1.0-rc.1` 并勾选 `prerelease`）。`release.yml` 会直接下载对应 `<sha>` 的产物并上传至 **Pre-release**（支持同 tag 重跑幂等覆写资产，不发布 `latest.json`）。

### 第二步：准备版本说明并触发自动发布

1. **编写精简发布说明（推荐）**：在发版前于 `docs/release-notes/<tag>.md` 面向最终用户编写本次更新，保持 **3–5 条一句式要点**，不展开内部实现细节，也不重复下载、许可与使用边界等固定套话；若未提供该文件，`scripts/ci/generate_release_notes.py` 会自动按 `feat` / `fix` / `perf` / `docs` 分组汇总上一个 tag 至今的提交记录，并在尾部附带 `Full Changelog`（预发布时附加预发布提示），同时提取主体写入 `latest.json` 更新弹窗摘要。
2. **正式打 tag 自动发布**：演练与预发布验收无误且对应 `main` 提交的 `bundle-windows` 已产出已签名产物（`signature_status = "signed"`）后，对同一提交创建并推送正式 SemVer tag（需人工明确确认后再推送，tag 版本须与仓库包版本一致）：

```powershell
git tag -a v0.1.0 -m "ChatFolio v0.1.0"
git push origin v0.1.0
```

`Release Windows` 工作流会校验 tag 与包版本一致、等待/确认 `ci.yml` 的 `rust-windows` 与 `bundle-windows` 为 `success`、下载 `chatfolio-windows-<sha>` 并二次复验 `SHA256SUMS.txt`、隐私与签名元数据（发现 `unsigned` 立即阻断），随后在 1–2 分钟内**自动生成中文发布说明并直接正式发布**（同 tag 重跑支持幂等覆写资产与更新说明）。
- 如需先挂出 **Draft（草稿）** 供人工复核，可通过 GitHub 页面 `Actions → Release Windows → Run workflow` 将 `dry_run` 设为 `false` 并勾选 `draft: true`；复核完毕后手动发布，或对同一 tag 再次运行 `draft: false` 即可自动转正发布。

### 第三步：发布后抽检清单

正式 Release 发布后建议顺手抽检以下项目：

- [ ] 资产包含完整版与纯净版 NSIS `.exe`、双 `.exe.sig`、双 Portable `.zip`、`latest.json`、`SHA256SUMS.txt` 与对应 `Source code`；
- [ ] 手动双击新版 NSIS 安装包升级既有安装直接原地覆盖（不弹出“安装前卸载”向导）；
- [ ] 发布说明主体、`Full Changelog` 与 `Source code` 源码压缩包完整显示且无任何隐私文本；
- [ ] 本地下载 `SHA256SUMS.txt` 抽检关键文件哈希一致；
- [ ] `latest.json` 中 `version`、`notes`、`platforms.windows-x86_64` 与 `platforms.windows-x86_64-lite` URL（HTTPS）及签名字段正确且互不串轨。
