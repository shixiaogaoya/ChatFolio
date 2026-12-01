## Purpose

规范 `media-decode` 对桌面端语音播放器的进度拖动、倍速播放（`1x`/`1.25x`/`1.5x`/`2x`）、连续自动连播与单条语音安全另存 `WAV` 的行为边界。

## ADDED Requirements

### Requirement: Voice player seeking, playback speed, and continuous auto-play
桌面聊天浏览器单实例 `<audio>` 语音播放器 MUST 支持激活态进度拖动定位、在 `1x`、`1.25x`、`1.5x`、`2x` 之间切换并跨曲目保持倍速、可选在单条播完后自动连播当前会话时间序下一条语音，以及在切换会话、切换账号或解码失败时立即中止播放并回收关联 `Blob URL`。

#### Scenario: Seek, preserve playback rate across auto-play, and stop cleanly on session switch
- **WHEN** 用户拖动已加载语音的进度条、切换播放倍速为 `1.5x` 并开启自动连播，随后在当前语音播完前自然结束或中途切换会话
- **THEN** 拖动精准定位音频播放偏移，自然播完后自动顺序加载下一条语音并保持 `1.5x` 倍速，而切换会话或账号时立即中止播放并释放不再使用的 `Blob URL`

### Requirement: Safe single-voice WAV export via cached media boundary
用户触发单条语音“另存 WAV”时，系统 SHALL 优先复用或按需将 `SILK v3` 解码为账号隔离 `media-cache/` 中的 24kHz 单声道 `WAV`，再通过受控 `save_cached_media_as` 边界写至用户选定且不在工作目录与 `xwechat_files` 受保护位置之外的 `.wav` 文件。

#### Scenario: Export decoded voice WAV outside protected paths and reject protected destinations
- **WHEN** 用户点击语音气泡或控制条中的“另存 WAV”，并将目标路径分别指向安全外部目录与受保护的 `workspace`/`db/`/`xwechat_files`/`..` 路径
- **THEN** 外部安全路径原子写入合法 `RIFF`/`WAVE` 文件且不修改源库，受保护路径被后端拦截并阻止写入
