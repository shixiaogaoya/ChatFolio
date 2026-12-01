# 任务清单：`add-video-file`

## 1. 本地视频与文件附件探测（`core-db`）
- [x] 在 `crates/core-db/src/reader.rs` 实现 `AccountDb::probe_local_video_candidates` 与 `AccountDb::probe_local_file_attachment`（含 `hardlink.db` 优先与月份子目录回退、防穿越及符号链接拦截）
- [x] 在 `crates/core-db/tests/message_db_tests.rs` 补充视频与文件附件探测及越界拦截单测

## 2. 导出原视频、文件附件与流式体积预算控制（`core-export` / `cli`）
- [x] 扩展 `crates/core-export/src/model.rs` 的 `MediaExportOptions`（`include_videos`、`include_files`、`max_single_file_bytes`、`max_total_media_bytes`）与 `ExportMessageContent::File.media`
- [x] 在 `crates/core-export/src/assets.rs` 实现 `ExportAssetStore::with_limits`、流式分块哈希与体积预算截流，并更新 `html.rs`、`markdown.rs`、`json_export.rs` 与 `crates/cli/src/cmd_export.rs`
- [x] 在 `crates/core-export/tests/{html_export_tests.rs, data_export_tests.rs}` 补充原视频、文件附件、去重复用与预算超限测试

## 3. 桌面端受控视频流协议与文件附件操作（`src-tauri`）
- [x] 更新 `src-tauri/tauri.conf.json` 的 CSP `media-src`（保持无 `assetProtocol` 与外部 HTTP）
- [x] 在 `src-tauri/src/{viewer.rs, commands.rs, lib.rs}` 实现 `VideoStreamRegistry`、`chatfolio-media` `Range` 协议响应与 5 个 IPC 命令，并补充后端集成测试

## 4. 前端视频播放器弹窗、附件操作与导出控制台（`src/`）
- [x] 更新 `src/lib/tauri.ts`、`src/lib/syntheticViewerDemo.ts` 与 `src/lib/syntheticExportDemo.ts`
- [x] 新增 `src/components/viewer/VideoPlayerModal.tsx` 并更新 `MessageCardView.tsx`、`MessageBubble.tsx`、`MessageStreamPane.tsx`、`ChatViewerWorkspace.tsx` 与 `ExportWorkspace.tsx`

## 5. 全量验收与归档
- [x] 运行 OpenSpec 校验、红线审计、`scripts/ci` Python 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用本地真实微信 PC 4.x `xwechat_files` 数据验证本地视频播放/拖动、文件附件定位与打开，以及带原视频/附件与体积预算的离线导出
