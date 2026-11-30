# MemoTrace 发版与公开首发核验指南

本文档面向项目维护者，说明如何生成 minisign 更新签名密钥、配置 GitHub Secrets、执行 `release.yml` 演练（`dry_run`）与正式 Windows 双形态（NSIS 安装版 + 免安装 Portable ZIP）发版，以及公开首发前的脱敏与完整性核验步骤。

## 1. 发布产物形态

每次正式 Windows x64 发布产出以下文件（统一经 `verify_release_bundle.py --dist-dir` 门禁验收）：

| 产物 | 说明 | 数据目录策略 | 自动更新支持 |
| :--- | :--- | :--- | :--- |
| `MemoTrace_<ver>_x64-setup.exe` | Windows NSIS 安装版（`currentUser`、简体中文/英文、`lzma`） | `%LOCALAPPDATA%\MemoTrace\workspace`（可自定义） | 支持（需 minisign 签名匹配） |
| `MemoTrace_<ver>_x64-setup.exe.sig` | NSIS 安装包的 minisign 签名文件（启用更新签名时生成） | — | 供 `latest.json` 与 `tauri-plugin-updater` 验签 |
| `MemoTrace-<ver>-windows-x64-portable.zip` | 免安装便携版（含 `MemoTrace.exe`、`ffmpeg.exe`、`.memotrace-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt`、`README-PORTABLE.txt`） | 程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%` | 仅只读检查，拒绝自动覆写（防破坏便携目录） |
| `latest.json` | Tauri v2 updater 元数据（启用更新签名时生成） | — | 指向 HTTPS 安装包与签名 |
| `SHA256SUMS.txt` | 全部最终发布文件的 SHA-256 校验清单 | — | 供用户离线核验完整性 |

## 2. 生成 minisign 签名密钥（仅维护者离线保管）

> [!CAUTION]
> **严禁**将 `TAURI_SIGNING_PRIVATE_KEY`（`.key` 私钥内容）或私钥口令提交进 Git 仓库、PR 评论、构建日志或 `tauri.conf.json`。

在本地安装 Tauri CLI 后，执行以下命令在仓库外部安全目录生成密钥对：

```powershell
# 在仓库目录之外执行，例如专用离线密码管理目录
npx tauri signer generate -w "$HOME\memotrace-release-signing.key"
```

命令会输出：
1. 私钥文件内容（妥善备份至离线密码管理器，对应 GitHub Secret `TAURI_SIGNING_PRIVATE_KEY`）；
2. 私钥口令（对应 GitHub Secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，如设为空则可留空）；
3. 一行 Base64 编码的 **minisign 公钥**（对应 GitHub Secret `MEMOTRACE_UPDATER_PUBKEY`）。

## 3. 配置 GitHub Actions Secrets

在仓库 `Settings → Secrets and variables → Actions → Repository secrets` 中配置：

| Secret 名称 | 是否必填 | 说明 |
| :--- | :--- | :--- |
| `TAURI_SIGNING_PRIVATE_KEY` | 正式签名发版必填 | `tauri signer generate` 生成的私钥文本内容 |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | 私钥设口令时必填 | 解密私钥所用口令 |
| `MEMOTRACE_UPDATER_PUBKEY` | 正式签名发版必填 | 与私钥配对的 Base64 minisign 公钥，供构建期叠加注入 `plugins.updater.pubkey` 与编译期环境变量 |

> [!NOTE]
> 未配置上述 Secrets 时，可通过 `workflow_dispatch` + `dry_run: true` 跑通无签名演练打包（仍完整验证 LGPL FFmpeg、NSIS、Portable ZIP、脱敏与 `SHA256SUMS.txt`），也可通过预发布 tag（如 `v0.1.0-rc.1` 或手动指定 `prerelease: true` + `dry_run: false`）在 Releases 页创建带完整安装包的 **Pre-release**（不生成 `latest.json`，不占用 `/releases/latest`）。**若只配置了其中一个 Secret，或发布正式版（非预发布、非 `dry_run`）缺少任意必填签名 Secret，工作流会主动失败阻断**，避免误发无签名正式 Release。

## 4. 发版前本地核验（版本号与红线）

正式打 tag 前，先确保以下四处版本号完全一致（例如 `0.1.0`）：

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
cargo run -p memotrace-cli -- doctor
```

## 5. 演练（`dry_run`）、预发布与正式发布流程

### 第一步：Actions 手动演练或预发布预览（`dry_run` / `v*.*.*-rc.*`）

1. **无 Release 演练（`dry_run = true`）**：在 GitHub 仓库打开 `Actions → Release Windows → Run workflow`，保持 `dry_run` 为 `true` 并触发运行，核对全部步骤绿灯后下载 Workflow Artifact 抽检：
   - NSIS 安装版可正常安装至当前用户目录并启动，留空 `ffmpeg_path` 时设置页显示 `内置 LGPL sidecar`；
   - Portable ZIP 解压后根目录包含 7 项必需文件，双击 `MemoTrace.exe` 后设置页显示 `便携版（数据隔离于程序目录）`，配置落盘在程序同目录 `data/` 与 `workspace/`，不写入 `%LOCALAPPDATA%`；
   - 核对便携版下点击更新不会触发自动覆写。
2. **挂出 Pre-release 供验收**：若希望直接在 Releases 页分发预览包，可推送 `v0.1.0-rc.1` 类预发布 tag（或在 `Run workflow` 将 `dry_run` 设为 `false`、`release_tag` 填 `v0.1.0-rc.1` 并勾选 `prerelease`）。工作流会自动上传安装包、Portable ZIP 与 `SHA256SUMS.txt` 到 **Pre-release**（支持同 tag 重跑幂等覆写资产，不生成 `latest.json`）。

### 第二步：正式打 tag 创建签名 Draft Release

演练与预发布验收无误且已配置 3 项 minisign Secrets 后，创建并推送正式 SemVer tag（需人工明确确认后再推送）：

```powershell
git tag -a v0.1.0 -m "MemoTrace v0.1.0"
git push origin v0.1.0
```

`Release Windows` 工作流会自动执行完整构建、LGPL 校验、签名生成、产物脱敏与哈希核验，并创建（或同 tag 幂等覆写）一个 **Draft（草稿）** GitHub Release（绝不未经复核直接公开）。也可通过 `Run workflow`（`dry_run = false`、`prerelease = false`）手动生成同名 Draft Release。

### 第三步：维护者人工复核后点击 Publish

在 GitHub Releases 草稿页逐项核对后再点击 **Publish release**：

- [ ] 资产包含 NSIS `.exe`、`.exe.sig`、Portable `.zip`、`latest.json` 与 `SHA256SUMS.txt`；
- [ ] 本地下载 `SHA256SUMS.txt` 抽检关键文件哈希一致；
- [ ] `latest.json` 中 `version`、`platforms.windows-x86_64.url`（HTTPS）与签名字段正确，且无任何隐私文本；
- [ ] 发布说明清晰列出已知限制与真机实测范围，提醒用户仅限本人合法权限数据使用。
