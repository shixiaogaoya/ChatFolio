# Spec Delta: CI 构建期 LGPL FFmpeg 获取校验与 Sidecar 运行期集成（media-decode）

## ADDED Requirements

### Requirement: 不可变 LGPL FFmpeg 清单与安全获取
仓库必须（MUST）通过 `scripts/ci/ffmpeg-manifest.json` 固定不可变长期保留发布标签（禁止滚动 `latest`）、`HTTPS` 链接、LGPL 许可与 64 位十六进制 `archive_sha256`，并由纯标准库脚本 `scripts/ci/fetch_ffmpeg.py` 执行流式下载或 `--local-archive` 哈希校验、zip-slip 与符号链接成员拦截、可选 `binary_sha256` 校验及原子替换，失败立即清理临时文件，严禁二进制入库。

#### Scenario: 离线校验合法清单并拦截滚动 latest 标签或篡改哈希
- **WHEN** 在 CI 或本地运行 `python3 scripts/ci/fetch_ffmpeg.py --verify-manifest`，或向脚本提供包含 `latest` 标签、非 `HTTPS` 链接、含 GPL/shared 标识资产名或被篡改的压缩包 `SHA-256`
- **THEN** 合法不可变 LGPL 清单离线校验返回退出码 0；非法清单或与清单 `archive_sha256` 不匹配的压缩包被立即拒绝并返回非零退出码，不留下任何临时或目标文件

#### Scenario: 提取合成压缩包时拦截 zip-slip 路径穿越与符号链接成员
- **WHEN** 向 `fetch_ffmpeg.py --local-archive <zip>` 传入包含 `../` 路径穿越、绝对路径、盘符路径或 POSIX 符号链接成员的恶意 ZIP
- **THEN** 脚本在提取阶段立即中止、清理全部临时文件并返回非零退出码，目标路径不产生写入

### Requirement: FFmpeg LGPL 合规与编解码能力构建期实测
当启用 `--verify-lgpl` 时，`scripts/ci/fetch_ffmpeg.py` 必须（MUST）在原子替换目标路径前执行输出二进制的 `-buildconf`、`-decoders` 与 `-encoders`，拒绝 `--enable-gpl` 或 `--enable-nonfree` 构建并确认具备 `hevc` 解码器及 `mjpeg`/`png` 编码器；校验通过后必须（MUST）在输出同目录原子生成 `THIRD_PARTY_FFMPEG_LGPL.txt` 合规声明。

#### Scenario: 拦截 GPL/nonfree 构建并放行合规 LGPL 构建
- **WHEN** 向 `fetch_ffmpeg.py --local-archive <zip> --verify-lgpl` 分别传入合规 LGPL mock 构建、含 `--enable-gpl`/`--enable-nonfree` 的构建及缺失 `hevc`/`mjpeg`/`png` 的构建
- **THEN** 合规 LGPL 构建原子落盘并生成 `THIRD_PARTY_FFMPEG_LGPL.txt`；违规或缺失编解码器的构建在原子替换前被拦截并清理临时文件，不覆盖既有可用目标文件

### Requirement: Tauri 叠加配置隔离 FFmpeg Sidecar 打包边界
项目必须（MUST）将 `bundle.externalBin`（`["binaries/ffmpeg"]`）隔离声明于独立叠加配置 `src-tauri/tauri.ffmpeg.conf.json`，基础 `src-tauri/tauri.conf.json` 必须（MUST）保持不含 `externalBin`，以确保未预置 `ffmpeg` 二进制的本地开发与常规 CI `cargo clippy` / `cargo test` 正常通过；CI 路径过滤规则必须（MUST）覆盖 `src-tauri/tauri.*.conf.json`。

#### Scenario: 保持基础配置无阻塞构建并在叠加配置中声明 sidecar
- **WHEN** 在未下载 `src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 的工作树中执行 `cargo clippy` 与 `cargo test`，或检查 `src-tauri/tauri.ffmpeg.conf.json` 与 `.github/workflows/ci.yml`
- **THEN** 基础 `tauri.conf.json` 不要求本地存在 `ffmpeg` 二进制且检查顺利通过，`tauri.ffmpeg.conf.json` 仅包含 `bundle.externalBin = ["binaries/ffmpeg"]`，CI 在 `openspec-and-policy` 自动执行清单离线校验并在叠加配置变更时触发 Rust 侧检查

### Requirement: 运行期 FFmpeg 解析优先级与 Sidecar 安全防线
桌面宿主必须（MUST）提供 `resolve_effective_ffmpeg`（及可注入可执行目录的测试入口）并统一接入聊天浏览与离线导出，按 `Custom > Sidecar > None` 解析：合法且非符号链接的自定义 `ffmpeg_path` 优先；未配置或失效时探测可执行目录候选 sidecar，经 `fs::symlink_metadata` 拒绝符号链接与目录并拒绝落入微信源目录；全无时返回 `None` 诚实降级，严禁运行期联网下载。

#### Scenario: 按 Custom 优先、失效回退 Sidecar 与全无诚实降级顺序解析
- **WHEN** 分别在配置合法自定义路径、自定义路径缺失但同目录存在合法 sidecar（按 `ffmpeg.exe`、`ffmpeg-x86_64-pc-windows-msvc.exe`、`binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 顺序）、以及两者均缺失的环境中调用 `resolve_effective_ffmpeg_with_exe_dir`
- **THEN** 依次返回 `FfmpegSource::Custom`、`FfmpegSource::Sidecar` 与 `FfmpegSource::None`，聊天浏览器与离线导出均按解析结果驱动 WxAM 解帧或诚实降级缩略图

#### Scenario: 拒绝符号链接与落入微信源目录的伪造 Sidecar
- **WHEN** 可执行文件同目录中的 `ffmpeg.exe` 候选为符号链接，或可执行目录位于微信 `xwechat_files` / `db_storage` 源目录内部
- **THEN** 解析器安全拒绝该候选路径且不返回 `FfmpegSource::Sidecar`，确保微信源目录只读与运行期可执行文件安全边界

### Requirement: 桌面端与前端向后兼容呈现 FFmpeg 生效来源
桌面宿主 `AppShellStatus` 必须（MUST）新增 `ffmpeg_source`（`custom` / `sidecar` / `none`）与 `ffmpeg_available` 字段，`ViewerAccountContextDto` 必须（MUST）保留 `has_ffmpeg_configured`（当 `ffmpeg_source != none` 时为 `true`）并新增 `ffmpeg_source` 字段；前端设置页、消息流面板与消息详情弹窗必须（MUST）按 `ffmpeg_source`（缺省时按 `has_ffmpeg_configured` 向后兼容回退）准确展示状态。

#### Scenario: 设置页与聊天浏览页按来源状态展示且向后兼容旧版响应
- **WHEN** 前端收到包含 `ffmpeg_source` 为 `"sidecar"`、`"custom"` 或 `"none"` 的壳层与账号上下文状态，或收到省略 `ffmpeg_source` 字段的向后兼容状态
- **THEN** 设置页与聊天视图准确展示对应状态徽标与说明文案（留空自动启用内置 LGPL sidecar），省略字段时平滑回退至 `has_ffmpeg_configured` 语义且不崩溃
