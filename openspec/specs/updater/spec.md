# updater Specification

## Purpose

定义 ChatFolio 桌面端基于 `tauri-plugin-updater` 的宿主独占签名更新检查、minisign 强制验签与未配置安全降级、默认关闭零请求、代理协议校验与凭据脱敏、并发取消控制，以及 Windows NSIS 安装版与免安装便携版（Portable ZIP）路径隔离和公开首发脱敏核验规则。

## Requirements

### Requirement: 宿主独占更新依赖与核心层零网络隔离
自动更新能力必须（MUST）仅在 `src-tauri` 桌面宿主通过 `tauri-plugin-updater` 集成，`crates/core-*` 必须（MUST）保持绝对零网络依赖；基础 `src-tauri/tauri.conf.json` 必须（MUST）保持不开启 `createUpdaterArtifacts`，且严禁将任何签名私钥提交进仓库。

#### Scenario: 接入更新插件后核心层仍通过零网络红线审计
- **WHEN** 在 `src-tauri` 注册 `tauri-plugin-updater` 并运行 `python -B scripts/ci/audit_redlines.py` 与 `cargo test -p chatfolio-app`
- **THEN** 全部 `crates/core-*` 正常依赖树与源码均保持零网络依赖并通过红线审计，基础 `tauri.conf.json` 不含 `createUpdaterArtifacts` 且未配置更新私钥时可正常编译测试

### Requirement: Minisign 强制验签与未配置安全降级
桌面宿主必须（MUST）强制要求有效的 minisign 公钥与更新端点方可发起更新检查或安装，严禁跳过签名校验；当未配置正式公钥或检测到占位符/非法格式时，应用必须（MUST）正常启动并安全降级（`configured = false`，手动检查返回 `status = "not_configured"`，安装返回 `UPDATER_NOT_CONFIGURED`），验签失败必须（MUST）返回 `UPDATER_SIGNATURE_INVALID`。

#### Scenario: 缺少正式公钥或占位符时安全降级而不崩溃
- **WHEN** 在未配置 `plugins.updater` 或公钥为空/占位符/非法 base64 的环境中启动应用，并依次调用 `get_updater_status`、`check_for_updates({ manual: true })` 与 `download_and_install_update`
- **THEN** 应用正常启动，`get_updater_status` 返回 `configured: false` 与 `pubkey_source: "none"`，`check_for_updates` 返回 `status: "not_configured"`，`download_and_install_update` 返回 `UPDATER_NOT_CONFIGURED` 错误且绝不跳过验签

### Requirement: 默认关闭静默零请求与并发防重入取消
`GlobalConfig.update_check_enabled` 默认关闭时，静默检查（`manual: false`）必须（MUST）在触网前直接返回 `status = "disabled"` 做到零网络请求；仅允许用户显式触发手动检查（`manual: true`）或在开关开启时于启动后静默检查一次；宿主必须（MUST）维护并发互斥锁（冲突返回 `UPDATER_BUSY`）、取消标志（`cancel_update_download`）并通过 `"updater://progress"` 推送结构化阶段进度。

#### Scenario: 更新开关关闭时静默检查零网络且并发请求被互斥拦截
- **WHEN** `update_check_enabled` 为 `false` 时调用 `check_for_updates({ manual: false })`，或在更新任务执行期间再次发起检查/安装及触发 `cancel_update_download`
- **THEN** 关闭状态下的静默检查零网络返回 `status = "disabled"`；并发重入被拒绝并返回 `UPDATER_BUSY`；取消信号置位后下载流程安全中止并返回 `status = "cancelled"`

### Requirement: 代理协议校验与凭据全程脱敏
桌面宿主在构造更新请求时必须（MUST）复用代理校验规则，仅放行含合法 host 的 `http`、`https`、`socks5`、`socks5h` 代理 URL 并透传至 `updater_builder().proxy(...)`；向前端返回的 `proxy_display` 与所有更新错误消息必须（MUST）剥离 `username:password@` 凭据段，严禁明文回显代理账号或密码。

#### Scenario: 合法带凭据代理脱敏展示且非法协议被拦截
- **WHEN** 配置形如 `http://user:secret@127.0.0.1:7897` 的代理或非法协议（如 `file://`、`ftp://`、缺少 host）的 `proxy_url`
- **THEN** 合法代理经 `redact_proxy_url` 在 `UpdaterStatusDto.proxy_display` 与错误消息中剥离 `user:secret@` 后再返回；非法协议或缺少 host 的配置被明确拒绝且不泄露凭据

### Requirement: 便携模式安装保护与前端安全呈现
桌面宿主必须（MUST）通过 `fs::symlink_metadata` 检测可执行文件同目录是否存在非符号链接的常规文件 `.chatfolio-portable`；便携模式下必须（MUST）设置 `portable_mode = true` 与 `can_auto_install = false`，允许只读检查更新但拦截 `download_and_install_update` 并返回 `UPDATER_PORTABLE_UNSUPPORTED`；前端设置页必须（MUST）以纯文本安全展示更新说明（严禁 `dangerouslySetInnerHTML`）并在非桌面浏览器模式保持零外连本地演示。

#### Scenario: 便携模式拦截自动安装且前端纯文本安全展示状态
- **WHEN** 可执行同目录存在常规 `.chatfolio-portable` 文件（或符号链接伪造文件）时查询状态与触发安装，并在前端 `UpdaterSection` 渲染包含 HTML 标签文本的更新说明或处于非桌面浏览器预览环境
- **THEN** 常规标记文件触发便携模式拦截安装返回 `UPDATER_PORTABLE_UNSUPPORTED`（符号链接不视为有效标记）；前端以纯文本安全展示更新说明与便携提示，浏览器演示模式零外连运行

### Requirement: 便携模式统一运行形态与程序目录路径隔离
桌面宿主必须（MUST）通过统一模块 `src-tauri/src/portable.rs` 检测可执行同目录非符号链接常规文件 `.chatfolio-portable`（且程序目录不落入微信源目录），将运行形态划分为 `installed` 与 `portable`；便携模式下 `config.rs` 必须（MUST）将 `app_data_dir` 与默认工作目录隔离至程序目录 `data/` 与 `workspace/` 而不写入 `%LOCALAPPDATA%`，`updater.rs` 必须（MUST）复用同一探测逻辑，`AppShellStatus` 必须（MUST）暴露 `runtime_mode` 供前端呈现运行形态徽标与便携手动升级指引。

#### Scenario: 便携标记存在时路径完全隔离至程序目录并拒绝伪造标记
- **WHEN** 可执行同目录存在常规 `.chatfolio-portable` 文件、符号链接标记文件，或目录位于微信 `xwechat_files` 源目录内部时调用路径解析与状态查询
- **THEN** 合法常规标记触发 `RuntimeMode::Portable`，配置与工作区指向 `exe_dir/data` 与 `exe_dir/workspace` 且更新器拦截自动安装；符号链接或微信源目录内标记被拒绝并回落 `Installed`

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

### Requirement: 构建变体标识与双轨签名自更新隔离
桌面宿主必须（MUST）通过 `build.rs` 监听编译期环境变量 `CHATFOLIO_BUILD_FLAVOR` 并在 `updater.rs` 中解析为 `BuildFlavor::{Full, Lite}`；`Lite` 必须（MUST）显式绑定更新目标 `windows-x86_64-lite`，`Full` 保持默认 `windows-x86_64`；`AppShellStatus` 与 `UpdaterStatusDto` 必须（MUST）暴露 `build_flavor` 字段以确保双轨自更新互不串台。

#### Scenario: Full 与 Lite 构建变体解析及独立更新目标映射
- **WHEN** 分别以未设置、`full`、`lite`、` LITE ` 与未知字符串调用 `parse_build_flavor` 及 `updater_target_for_flavor`
- **THEN** 仅 `"lite"`（忽略大小写与空白）映射为 `BuildFlavor::Lite` 与更新目标 `"windows-x86_64-lite"`，其余均安全回落 `BuildFlavor::Full` 与默认目标（`None`）
