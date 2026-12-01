# 变更提案：`add-voice-enhance`

## 背景

在现有实现中，`core-media` 与聊天浏览工作台已支持将本地 `SILK v3` 语音按需转码为 `24kHz WAV` 并实现单实例互斥播放，但交互仍停留在基础“播放/暂停 + 总时长”状态：缺少播放进度拖动、倍速播放（`1.25x`/`1.5x`/`2x`）、连续自动连播与单条语音另存 `WAV`；同时微信 PC 4.x 本地 `packed_info_data`（Protobuf）或 `<voicetrans>` 中缓存的语音转文字内容尚未被提取，既无法在气泡展示，也未能纳入 `fts.db` 全文检索。

## 目标

1. 在 `core-db` 中纯离线只读提取微信 4.x 语音消息的本地转文字缓存（`packed_info_data` Protobuf `field 5 -> field 2` / `field 14 -> field 2` 及 XML `<voicetrans>` 兜底），完成脱敏校验并写入 `ParsedContent::Voice.transcript`，同步接入 `fts.db` 全文检索与 HTML/Markdown/JSON 导出摘要。
2. 在 `src-tauri` 宿主边界透传脱敏后的 `transcript` 字段，并针对 `.wav` 优化 `save_cached_media_as` 原生保存弹窗标题与扩展名过滤，沿用受保护目录写入拦截边界。
3. 在前端消息流新增增强版语音播放器：支持单实例 `<audio>` 进度拖动、`1x`/`1.25x`/`1.5x`/`2x` 倍速保持、开启自动连播时顺序播放后续语音、单条一键另存 `WAV`、气泡内语音转文字折叠卡片与会话吸顶语音控制条。

## 非目标与边界

- 严禁调用任何云端 ASR 接口或联网下载缺失的微信语音音频/转写结果；未在微信本地生成转文字的语音仅保留时长与音频播放能力，不触发本地/远端模型推理。
- 维持 `FTS_SCHEMA_VERSION = "1"` 与 `FTS_TOKENIZER_VERSION = "cjk_char_alnum_v1"` 向后兼容，避免破坏既有索引契约。
- 严格遵守核心层零联网、微信源目录只读与无真实隐私入库红线。
