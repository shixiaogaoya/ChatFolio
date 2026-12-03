# media-decode Delta Specification

## MODIFIED Requirements

### Requirement: 运行期 FFmpeg 解析优先级与 Sidecar 安全防线
桌面宿主必须（MUST）提供 `resolve_effective_ffmpeg` 与显式注入测试入口 `resolve_effective_ffmpeg_with_sources`，按 `Custom > Sidecar > SystemPath > None` 顺序解析：合法自定义 `ffmpeg_path` 优先，其次可执行目录候选 sidecar，其次系统 `PATH` 绝对目录中非符号链接常规 `ffmpeg.exe`/`ffmpeg`，均拒绝符号链接与微信 `xwechat_files`/`db_storage` 源目录（含 NTFS Junction）；既有 `resolve_effective_ffmpeg_with_exe_dir` 必须（MUST）隔离真实宿主 `PATH`。

#### Scenario: 按 Custom 优先、失效回退 Sidecar 与全无诚实降级顺序解析
- **WHEN** 分别在配置合法自定义路径、自定义路径缺失但同目录存在合法 sidecar（按 `ffmpeg.exe`、`ffmpeg-x86_64-pc-windows-msvc.exe`、`binaries/ffmpeg-x86_64-pc-windows-msvc.exe` 顺序）、以及两者均缺失的环境中调用 `resolve_effective_ffmpeg_with_exe_dir`
- **THEN** 依次返回 `FfmpegSource::Custom`、`FfmpegSource::Sidecar` 与 `FfmpegSource::None`，聊天浏览器与离线导出均按解析结果驱动 WxAM 解帧或诚实降级缩略图

#### Scenario: 拒绝符号链接与落入微信源目录的伪造 Sidecar
- **WHEN** 可执行文件同目录中的 `ffmpeg.exe` 候选为符号链接，或可执行目录位于微信 `xwechat_files` / `db_storage` 源目录内部
- **THEN** 解析器安全拒绝该候选路径且不返回 `FfmpegSource::Sidecar`，确保微信源目录只读与运行期可执行文件安全边界

#### Scenario: 探测系统 PATH 中合法 ffmpeg 并拦截相对路径、符号链接与微信目录
- **WHEN** 在无自定义路径与 sidecar 且注入含相对路径干扰项、微信源目录/NTFS Junction 伪造项及合法绝对目录 `ffmpeg.exe` 的 `path_env` 时调用 `resolve_effective_ffmpeg_with_sources`
- **THEN** 解析器安全跳过相对路径与不合规候选，命中合法绝对目录中的常规 `ffmpeg.exe` 返回 `FfmpegSource::SystemPath`（全非法时返回 `FfmpegSource::None`）

### Requirement: 桌面端与前端向后兼容呈现 FFmpeg 生效来源
桌面宿主 `AppShellStatus` 与 `ViewerAccountContextDto` 必须（MUST）支持暴露 `ffmpeg_source`（`custom` / `sidecar` / `system_path` / `none`）及可用状态字段；前端设置页、消息流面板与消息详情弹窗必须（MUST）按 `ffmpeg_source`（将 `system_path` 视为可用且缺省时按 `has_ffmpeg_configured` 向后兼容回退）准确展示状态。

#### Scenario: 设置页与聊天浏览页按来源状态展示且向后兼容旧版响应
- **WHEN** 前端收到包含 `ffmpeg_source` 为 `"sidecar"`、`"custom"` 或 `"none"` 的壳层与账号上下文状态，或收到省略 `ffmpeg_source` 字段的向后兼容状态
- **THEN** 设置页与聊天视图准确展示对应状态徽标与说明文案（留空自动启用内置 LGPL sidecar），省略字段时平滑回退至 `has_ffmpeg_configured` 语义且不崩溃

#### Scenario: 设置页与聊天浏览页正确呈现 system_path 状态且不误报降级
- **WHEN** 前端收到包含 `ffmpeg_source: "system_path"` 的壳层与账号上下文状态
- **THEN** 设置页展示「系统 PATH 可用」状态徽标，聊天消息流不显示「部分动图仅显示缩略图」降级徽标
