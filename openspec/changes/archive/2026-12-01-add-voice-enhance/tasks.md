# 任务清单：`add-voice-enhance`

## 1. 本地语音转文字解析与 FTS 接入（`core-db` / `core-export` / `cli`）
- [x] 在 `crates/core-db/src/model.rs` 为 `ParsedContent::Voice` 增加向后兼容可选 `transcript` 字段
- [x] 在 `crates/core-db/src/parser.rs` 实现 `packed_info_data`（`field 5 -> field 2` / `field 14 -> field 2`）与 XML `<voicetrans>` 语音转文字提取、脱敏拦截及单元测试
- [x] 在 `crates/core-db/src/fts.rs` 将 `ParsedContent::Voice.transcript` 接入 `extract_searchable_text`，并在 `fts_search_tests.rs` 验证中文短词与英文前缀检索
- [x] 同步适配 `crates/core-export/src/{model.rs, markdown.rs, html.rs}` 与 `crates/cli/src/cmd_inspect_db.rs`

## 2. 桌面宿主契约与安全另存 `WAV`（`src-tauri`）
- [x] 在 `src-tauri/src/viewer.rs` 为 `ViewerMessageContentDto::Voice` 增加脱敏 `transcript` 字段并补充宿主测试
- [x] 在 `src-tauri/src/commands.rs` 优化 `.wav` 扩展名的 `save_cached_media_as` 原生保存弹窗过滤与标题

## 3. 前端增强语音播放器与检索筛选（`src/`）
- [x] 扩展 `src/lib/tauri.ts` 与 `src/components/viewer/viewerUtils.ts` 的语音播放状态及纯工具函数
- [x] 新增 `src/components/viewer/VoiceMessageBubble.tsx` 并更新 `MessageBubble.tsx`、`MessageStreamPane.tsx`、`ChatViewerWorkspace.tsx`、`MessageDetailModal.tsx` 与 `FtsSearchWorkspace.tsx`
- [x] 更新 `src/lib/syntheticViewerDemo.ts` 与 `src/lib/syntheticSearchDemo.ts` 覆盖语音转文字与增强播放演示

## 4. 全量验收与归档
- [x] 运行 OpenSpec 校验、红线审计、`scripts/ci` Python 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用本地真实微信 PC 4.x `xwechat_files` 数据验证语音转文字缓存提取、FTS 检索跳转、进度拖动/倍速/自动连播与单条另存 WAV
