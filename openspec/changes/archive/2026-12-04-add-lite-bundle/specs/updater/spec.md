# updater Delta Specification

## MODIFIED Requirements

### Requirement: Windows NSIS 安装版与免安装 Portable ZIP 组装
项目必须（MUST）在 `src-tauri/tauri.conf.json` 配置 `bundle.windows.nsis`（含 `template` 指向 `src-tauri/windows/installer.nsi` 且不含 `externalBin` 与 `createUpdaterArtifacts`），升级既有 NSIS 安装（`$VersionCompareResult = 1` 且非 WiX 迁移）时直接跳过卸载询问页原地覆盖；`prepare_release_config.py` 与 `build_portable_zip.py` 必须（MUST）支持 `--flavor full|lite` 分别组装完整版（7 项文件）与纯净版便携包（5 项文件，不含 `ffmpeg.exe` 与 `THIRD_PARTY_FFMPEG_LGPL.txt`）。

#### Scenario: 动态生成发布叠加配置并组装合规便携包
- **WHEN** 运行 `prepare_release_config.py`（分别覆盖仅 FFmpeg 叠加与含 minisign 公钥/HTTPS 端点叠加）及 `build_portable_zip.py`
- **THEN** 叠加配置准确注入 `externalBin`/`nsis` 及可选更新器签名字段而不修改基础 `tauri.conf.json`；生成的 Portable ZIP 根目录包含全部必需程序、标记与合规声明文件且无隐私或临时库残留

#### Scenario: 动态生成 Lite 叠加配置并组装纯净便携包
- **WHEN** 以 `--flavor lite` 运行 `prepare_release_config.py` 及 `build_portable_zip.py`
- **THEN** 叠加配置不含 `externalBin`，生成的纯净便携包仅包含 `ChatFolio.exe`、`.chatfolio-portable`、`LICENSE`、`THIRD_PARTY_NOTICES.md` 与 `README-PORTABLE.txt`，且 `installer.nsi` 跳过 NSIS 升级卸载询问页

### Requirement: 发布元数据 SHA256SUMS 与 Tauri v2 latest.json 生成
发布脚本 `scripts/ci/generate_release_metadata.py` 必须（MUST）为目标发布目录的全部最终产物生成 `SHA256SUMS.txt`；传入完整版 NSIS 安装包、`.sig` 文件、版本号与 HTTPS 基址时生成 `latest.json`（含 `platforms.windows-x86_64`），当同时传入纯净版 `--lite-nsis-exe` 与 `--lite-sig-file`（或 `--require-lite-updater`）时必须（MUST）同步输出 `platforms.windows-x86_64-lite` 并拒绝双轨同名串轨、非 HTTPS 链接或空签名。

#### Scenario: 生成一致的 SHA256SUMS.txt 与 HTTPS latest.json
- **WHEN** 向 `generate_release_metadata.py` 提供合成 NSIS 安装包、`.sig` 文件、Portable ZIP、版本号与 HTTPS 下载基址（或非 HTTPS 链接）
- **THEN** 合法输入产出可复算验证的 `SHA256SUMS.txt` 与结构完整的 `latest.json`；非 HTTPS 链接或缺失/空白签名被立即拦截并返回非零退出码

#### Scenario: 生成包含 Full 与 Lite 双平台的 latest.json 并拦截同名串轨
- **WHEN** 同时提供 Full 与 Lite 的 NSIS 安装包及 `.sig` 文件（或双轨指向同一安装包文件名）
- **THEN** 合法输入产出同时包含 `windows-x86_64` 与 `windows-x86_64-lite` 的 `latest.json`；双轨同名或缺失成对参数立即失败返回非零退出码

### Requirement: 公开首发脱敏与完整性双重门禁
脚本 `scripts/ci/verify_release_bundle.py` 必须（MUST）在 `--repo-only` 模式下校验版本一致、基础配置守卫及 `bundle.windows.nsis.template` 无 BOM 与升级直覆/卸载保护标记；在 `--dist-dir` 模式下校验 Full/Lite 四件套产物、按变体核验便携包成员（Lite 禁止含 FFmpeg 文件）、复算 `SHA256SUMS.txt` 并校验 `latest.json` 双平台目标互不串轨及双 `.exe.sig` 完整性。

#### Scenario: 仓库与产物核验拦截版本失配、隐私混入与哈希篡改
- **WHEN** 分别对合规仓库与合规发布目录，以及存在版本号冲突、Portable ZIP 混入 `.db`/`xwechat_files`/真实 `wxid`、`SHA256SUMS.txt` 不一致或 `latest.json` 含非 HTTPS URL 的目录运行 `verify_release_bundle.py`
- **THEN** 合规仓库与发布目录返回退出码 0；任何版本失配、隐私混入、缺漏文件、哈希篡改或非法元数据均被精确报告并返回非零退出码

#### Scenario: 校验 NSIS 模板升级直覆与 Lite 双变体隔离约束
- **WHEN** 对缺失 `installer.nsi` 升级直覆守卫或含 BOM 的仓库，以及缺失 Lite 产物、Lite ZIP 夹带 `ffmpeg.exe` 或 `latest.json` 缺少 `windows-x86_64-lite`/双轨串轨的目录运行 `verify_release_bundle.py`
- **THEN** 违规项被精确报告并返回非零退出码

## ADDED Requirements

### Requirement: 构建变体标识与双轨签名自更新隔离
桌面宿主必须（MUST）通过 `build.rs` 监听编译期环境变量 `CHATFOLIO_BUILD_FLAVOR` 并在 `updater.rs` 中解析为 `BuildFlavor::{Full, Lite}`；`Lite` 必须（MUST）显式绑定更新目标 `windows-x86_64-lite`，`Full` 保持默认 `windows-x86_64`；`AppShellStatus` 与 `UpdaterStatusDto` 必须（MUST）暴露 `build_flavor` 字段以确保双轨自更新互不串台。

#### Scenario: Full 与 Lite 构建变体解析及独立更新目标映射
- **WHEN** 分别以未设置、`full`、`lite`、` LITE ` 与未知字符串调用 `parse_build_flavor` 及 `updater_target_for_flavor`
- **THEN** 仅 `"lite"`（忽略大小写与空白）映射为 `BuildFlavor::Lite` 与更新目标 `"windows-x86_64-lite"`，其余均安全回落 `BuildFlavor::Full` 与默认目标（`None`）
