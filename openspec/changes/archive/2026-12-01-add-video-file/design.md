# 技术设计：`add-video-file`

## 1. 本地视频与文件附件探测（`core-db`）

1. `AccountDb::probe_local_video_candidates(md5, timestamp)`：
   - 规范化 `md5`（16..=64 位小写十六进制），优先通过 `resolve_hardlinks_by_md5` 区分视频扩展名（`mp4`/`m4v`/`mov`/`webm`/`mkv`/`avi`）与图像缩略图，并在同目录探测同 stem 缩略图。
   - 若未完整命中，则在 `msg/video` 与 `FileStorage/Video` 下按 `candidate_year_months_from_timestamp(timestamp)` 优先、根目录及最多 24 个最新月份子目录回退探测，最终缩略图可复用 `probe_local_thumbnail_by_md5`；所有路径必须通过 `verify_existing_file_within_root`。
2. `AccountDb::probe_local_file_attachment(md5, file_name, timestamp)`：
   - 优先按 `md5` 查询 `hardlink.db`（优先 `AttachmentCategory::File`），缺失时若 `file_name` 为合法单段文件名则在 `msg/file` 与 `FileStorage/File` 及其月份子目录探测。

## 2. 受控视频流与文件安全操作（`src-tauri`）

1. **令牌绑定视频流协议（`chatfolio-media://`）**：
   - `tauri.conf.json` 在 `media-src` 增加 `chatfolio-media: http://chatfolio-media.localhost`，保持 `assetProtocol` 关闭与外部 `http:`/`https:` 禁用。
   - `ViewerState` 内置 `VideoStreamRegistry`（容量上限 64 条 FIFO 淘汰，在 `invalidate_all`、`invalidate_account` 与 `acquire_write_guard` 时即时清空对应账号令牌）。
   - `resolve_viewer_video` 签发 32 位十六进制不透明令牌；协议处理器校验 `GET`/`HEAD`、`try_acquire_read_guard` 与 HTTP `Range` 请求头，以单块上限 `2 MiB` 按需只读打开并立即关闭文件句柄，返回 `206 Partial Content` / `416` / `503` / `404`。
2. **文件附件定位、受控打开与另存副本**：
   - `resolve_viewer_attachment` 返回脱敏相对路径及基于可执行扩展名黑名单（`.exe`/`.bat`/`.ps1`/`.vbs`/`.js`/`.msi`/`.lnk` 等）的 `can_direct_open` 判断。
   - `reveal_viewer_attachment` 在 Windows 剥离 `\\?\` 前缀后经 `explorer.exe /select,"<path>"` 仅选中目录条目；`open_viewer_attachment` 拦截黑名单扩展名后经 `explorer.exe <path>` 调起默认查看程序（禁用 `cmd /C start` 防注入）；`save_viewer_attachment_as` 复用 `validate_safe_save_destination` 与流式原子拷贝写往受控外部路径。

## 3. 导出扩展与流式体积预算（`core-export` / `cli` / `src`）

- `MediaExportOptions` 增加 `include_videos`、`include_files`（均 `#[serde(default)]` 默认 `false`）以及 `max_single_file_bytes: Option<u64>`、`max_total_media_bytes: Option<u64>`，另提供 `MediaExportOptions::all_with_attachments()`。
- `ExportAssetStore::with_limits` 提供 64 KiB 分块流式 `SHA-256` 计算与流式原子落盘；若命中既有 `hash_index` 去重，直接复用而不重复扣减 `max_total_media_bytes`；超出单文件阈值或总预算时立即中止并按场景诚实降级缩略图或 `ExportMediaRef::skipped(reason)`。
- HTML Template、Markdown 与 JSON 均兼容渲染 `<video controls>`、`[原视频]` 与附件下载链接/说明；CLI 增加 `--include-videos`、`--include-files`、`--max-file-mb`、`--max-total-mb`。
