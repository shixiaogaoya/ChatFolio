## Purpose

规范 `media-decode` 对桌面端受控令牌化本地视频流协议播放以及本地文件附件只读定位、受控打开与副本另存的安全边界。

## ADDED Requirements

### Requirement: Controlled token-bound local video streaming without broad asset protocol
桌面宿主 MUST 在不启用 Tauri 宽泛 `assetProtocol` 与外部 HTTP 权限的前提下，通过 `resolve_viewer_video` 签发绑定账号与源文件的临时不透明令牌，并注册 `chatfolio-media` 自定义协议处理 `GET`/`HEAD` 与 HTTP `Range` 分块流式读取（返回 `206 Partial Content` / `416`）；当账号进入写守卫或切换账号/刷新会话时，MUST 立即失效相关视频流令牌（返回 `404` / `503`），原视频缺失时诚实降级本地缩略图或明确原因。

#### Scenario: Stream local video with HTTP Range support and invalidate tokens on write guard
- **WHEN** 通过 `resolve_viewer_video_with_paths` 获取令牌并请求合法 `Range: bytes=0-15` 与非法越界 Range，随后对该账号获取 `acquire_write_guard` 并再次请求原令牌
- **THEN** 合法范围请求返回 `206 Partial Content` 与准确字节片，越界范围返回 `416`，写守卫或切账号使令牌立即失效返回 `404` 而不抢占文件锁

### Requirement: Safe local file attachment reveal, guarded open, and copy export
桌面宿主 MUST 仅接受业务标识（`md5`、`file_name`、`timestamp`、`category`）并由后端重新解析验证本地附件路径，严禁接受前端磁盘绝对路径；提供文件夹定位（`reveal_viewer_attachment`，在 Windows 下仅选中条目）、受控打开（`open_viewer_attachment`，MUST 拦截 `.exe`/`.bat`/`.ps1`/`.cmd`/`.vbs`/`.js`/`.msi`/`.lnk` 等可执行及脚本扩展名）与受控目录另存副本（`save_viewer_attachment_as`，拦截 `workspace`/`db/`/`vault.dpapi`/`xwechat_files`/`..`）。

#### Scenario: Block direct execution of dangerous extensions while allowing safe reveal and external copy
- **WHEN** 分别针对 `.bat`/`.exe` 危险附件调用 `open_viewer_attachment`，以及针对 `.pdf` 安全附件调用 `save_viewer_attachment_to_path_with_paths`（覆盖合法外部路径与受保护工作区/源目录路径）
- **THEN** 危险扩展名直接打开请求被拦截并返回明确安全提示，安全附件可成功复制至受控外部目录而受保护目录与 `..` 路径被拒绝
