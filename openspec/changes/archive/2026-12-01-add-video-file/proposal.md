# 变更提案：`add-video-file`

## 背景

当前桌面浏览端仅能展示视频静态缩略图占位与 `hardlink.db` 只读索引检测，无法播放本地原视频，也无法直接定位、打开或另存微信已落盘的文件附件；离线导出端的 `MediaExportOptions` 仅覆盖图片、头像、本地表情与语音 `WAV`，缺少原视频文件与文件附件的独立携带开关，且缺乏单文件阈值与总体积预算控制，在包含大视频或大文档的历史导出中容易引发磁盘膨胀或内存峰值过高。

## 目标

1. 在 `core-db` 中补齐微信 4.x/3.x 受限安全边界内的本地视频与缩略图探测（`probe_local_video_candidates`）以及文件附件探测（`probe_local_file_attachment`），优先命中 `hardlink.db`，缺失时安全回退 `msg/video`、`msg/file` 与 `FileStorage/{Video,File}` 目录并拦截路径穿越与符号链接。
2. 在 `src-tauri` 宿主层实现令牌绑定的受控自定义视频流协议 `chatfolio-media://`（支持 HTTP `Range` `206 Partial Content` 分块流式读取，不启用宽泛 `assetProtocol`，随写守卫或切账号立即失效）及基于业务标识的文件附件定位（`explorer /select`）、安全打开（拦截 `.exe`/`.bat`/`.ps1` 等可执行脚本）与另存副本。
3. 在 `core-export`、`cli` 与前端 `ExportWorkspace` 中扩展 `MediaExportOptions`（新增 `include_videos`、`include_files`、`max_single_file_bytes`、`max_total_media_bytes`），提供 64 KiB 流式 `SHA-256` 去重（命中去重不重复扣减预算）与超阈值/超预算诚实降级跳过机制。

## 安全与兼容边界

- 严禁向前端暴露完整磁盘绝对路径或接受前端传入任意路径执行打开/读取，一切磁盘定位均由后端按业务标识重新解析并经规范化根边界校验；
- `MediaExportOptions::all()` 默认保持 `include_videos: false`、`include_files: false` 与无体积上限，兼容既有导出 API、`JSON` 序列化及默认行为；
- 严格遵守核心层零联网、源 `xwechat_files` 只读与无真实隐私入库红线。
