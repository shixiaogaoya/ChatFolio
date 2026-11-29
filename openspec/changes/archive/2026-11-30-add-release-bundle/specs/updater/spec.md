# Spec Delta: Windows 双形态打包、便携模式路径隔离与首发脱敏核验（updater）

## ADDED Requirements

### Requirement: 便携模式统一运行形态与程序目录路径隔离
桌面宿主必须（MUST）通过统一模块 `src-tauri/src/portable.rs` 检测可执行同目录非符号链接常规文件 `.memotrace-portable`（且程序目录不落入微信源目录），将运行形态划分为 `installed` 与 `portable`；便携模式下 `config.rs` 必须（MUST）将 `app_data_dir` 与默认工作目录隔离至程序目录 `data/` 与 `workspace/` 而不写入 `%LOCALAPPDATA%`，`updater.rs` 必须（MUST）复用同一探测逻辑，`AppShellStatus` 必须（MUST）暴露 `runtime_mode` 供前端呈现运行形态徽标与便携手动升级指引。

#### Scenario: 便携标记存在时路径完全隔离至程序目录并拒绝伪造标记
- **WHEN** 可执行同目录存在常规 `.memotrace-portable` 文件、符号链接标记文件，或目录位于微信 `xwechat_files` 源目录内部时调用路径解析与状态查询
- **THEN** 合法常规标记触发 `RuntimeMode::Portable`，配置与工作区指向 `exe_dir/data` 与 `exe_dir/workspace` 且更新器拦截自动安装；符号链接或微信源目录内标记被拒绝并回落 `Installed`

### Requirement: Windows NSIS 安装版与免安装 Portable ZIP 组装
项目必须（MUST）在 `src-tauri/tauri.conf.json` 配置 `bundle.windows.nsis`（`currentUser`、简体中文/英文、`lzma`）且保持不含 `externalBin` 与 `createUpdaterArtifacts`；发布流水线必须（MUST）通过 `scripts/ci/prepare_release_config.py` 动态注入发布叠加配置，并通过 `scripts/ci/build_portable_zip.py` 组装包含 `MemoTrace.exe`、`ffmpeg.exe`、`.memotrace-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_FFMPEG_LGPL.txt` 与 `README-PORTABLE.txt` 的规范 Portable ZIP。

#### Scenario: 动态生成发布叠加配置并组装合规便携包
- **WHEN** 运行 `prepare_release_config.py`（分别覆盖仅 FFmpeg 叠加与含 minisign 公钥/HTTPS 端点叠加）及 `build_portable_zip.py`
- **THEN** 叠加配置准确注入 `externalBin`/`nsis` 及可选更新器签名字段而不修改基础 `tauri.conf.json`；生成的 Portable ZIP 根目录包含全部必需程序、标记与合规声明文件且无隐私或临时库残留

### Requirement: 发布元数据 SHA256SUMS 与 Tauri v2 latest.json 生成
发布脚本 `scripts/ci/generate_release_metadata.py` 必须（MUST）为目标发布目录的全部最终产物生成确定性排序的 `SHA256SUMS.txt`；当传入 NSIS 安装包、对应 `.sig` 签名文件、版本号与 HTTPS 下载基址时，必须（MUST）生成符合 Tauri v2 契约的 `latest.json`（含 `version`、`notes`、`pub_date` 与 `platforms.windows-x86_64.{signature,url}`），拒绝非 HTTPS 链接、空签名或隐私泄露。

#### Scenario: 生成一致的 SHA256SUMS.txt 与 HTTPS latest.json
- **WHEN** 向 `generate_release_metadata.py` 提供合成 NSIS 安装包、`.sig` 文件、Portable ZIP、版本号与 HTTPS 下载基址（或非 HTTPS 链接）
- **THEN** 合法输入产出可复算验证的 `SHA256SUMS.txt` 与结构完整的 `latest.json`；非 HTTPS 链接或缺失/空白签名被立即拦截并返回非零退出码

### Requirement: 公开首发脱敏与完整性双重门禁
脚本 `scripts/ci/verify_release_bundle.py` 必须（MUST）提供 `--repo-only`（接入常规 CI）与 `--dist-dir`（接入 `.github/workflows/release.yml`）两种核验模式：校验 `src-tauri/Cargo.toml`/`tauri.conf.json`/`package.json` 版本一致、基础配置无硬编码发布字段、`THIRD_PARTY_NOTICES.md` 与 `docs/release.md` 存在且无真实 `wxid`/私钥泄露；在 `--dist-dir` 模式下还必须（MUST）逐一解压核查 Portable ZIP 必需文件、拦截禁用隐私/库扩展名与路径穿越、复算 `SHA256SUMS.txt` 并校验 `latest.json`。

#### Scenario: 仓库与产物核验拦截版本失配、隐私混入与哈希篡改
- **WHEN** 分别对合规仓库与合规发布目录，以及存在版本号冲突、Portable ZIP 混入 `.db`/`xwechat_files`/真实 `wxid`、`SHA256SUMS.txt` 不一致或 `latest.json` 含非 HTTPS URL 的目录运行 `verify_release_bundle.py`
- **THEN** 合规仓库与发布目录返回退出码 0；任何版本失配、隐私混入、缺漏文件、哈希篡改或非法元数据均被精确报告并返回非零退出码
