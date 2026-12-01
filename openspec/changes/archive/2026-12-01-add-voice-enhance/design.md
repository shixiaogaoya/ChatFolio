# 技术设计：`add-voice-enhance`

## 1. 微信 4.x 本地语音转文字提取与脱敏（`core-db`）

1. **Protobuf 精确字段路径优先提取**：
   - 在 `parser.rs` 为 `PackedInfoHints` 增加 `voice_transcript: Option<String>`，由专用的 `extract_voice_transcript_from_packed_info` 负责解析。
   - 若输入以 `Zstd` 魔数 `0x28 0xB5 0x2F 0xFD` 开头，先经 `decompress_zstd` 解压；失败则安全返回 `None`。
   - 按标准 Protobuf 线格式遍历顶层字段：优先解析 `field 5`（wire type 2）内的嵌套消息 `field 2` UTF-8 文本（必要时回退检查 `field 5` 直接文本），兼容提取 `field 14`（wire type 2）内 `field 2` 文本；严禁采集 `field 3`/`7`/`9` 字符串以免误把图片 32 位哈希或合并转发目录名当作转文字。
2. **XML 兜底与严格脱敏**：
   - `parse_voice_xml` 优先使用 `packed_hints.voice_transcript`，缺失时回退探测 `<voicetrans>`（`transtext` 属性、`<transtext>` 子元素或节点文本）及 `<voicemsg>` 的 `transtext`/`voicetext`/`audiotxt`（忽略大小写）属性。
   - 所有候选均须经过 `sanitize_voice_transcript`：归一化换行并 `trim`，拒绝空串、非空白控制字符、原始 XML、含 `aeskey=`/`cdnurl=`/`cdnaeskey=`/`authkey=`/`encrypt_key=` 等敏感标记文本及纯 32 位十六进制 MD5，并将超长文本安全截断至 16 KiB UTF-8 边界内。
3. **FTS5 与多格式导出集成**：
   - `fts::extract_searchable_text` 针对 `ParsedContent::Voice { transcript, .. }` 在 `transcript` 非空时调用 `push_sanitized_fragment` 纳入分词建库；无转文字的语音保持空索引文本并正常推进游标。
   - `core-export` 的 `ExportMessageContent::Voice` 增加 `transcript` 可选字段（向后兼容），Markdown 追加脱敏引用行，HTML 通过纯文本节点渲染，CLI `inspect-db` 附带截断摘要。

## 2. 宿主边界与 `WAV` 安全另存（`src-tauri`）

- `ViewerMessageContentDto::Voice` 新增可选 `transcript: Option<String>`，在 `map_parsed_content_to_dto` 再次经脱敏函数过滤后序列化至前端。
- `commands::save_cached_media_as` 识别建议文件名或 `cache_key` 扩展名为 `.wav` 时将保存弹窗标题调整为「另存为 WAV 语音」并绑定 `wav` 过滤器，底层继续复用 `save_cached_media_to_path` 对 `media-cache/` 白名单与受保护目录（工作区、`db/`、`vault.dpapi`、`fts.db`、`xwechat_files`、符号链接、`..`）的拦截。

## 3. 前端增强语音播放器与转文字交互（`src/`）

- 扩展 `VoicePlaybackState` 增加 `playbackRate`（`1 | 1.25 | 1.5 | 2`）、`autoPlayNext`、`activeCacheKey`、`savingKey`、`saveNotice`；`stopAndCleanupVoice` 保留倍速与自动连播用户偏好。
- 针对 WebView2 / Chromium 在切换 `<audio>.src` 时重置 `playbackRate` 的行为，每次更新 `src` 前后及 `play()` 完成后均同步写入 `audio.defaultPlaybackRate` 与 `audio.playbackRate`。
- 监听 `loadedmetadata`、`durationchange`、`timeupdate`、`ended`、`error`；`ended` 时根据 refs 判断开启 `autoPlayNext` 则查找当前会话时间序下一条语音继续播放；切换会话/账号时经代次锁作废在途异步转码并回收 `Blob URL`。
- 新增 `VoiceMessageBubble.tsx` 与会话吸顶语音控制条，支持进度拖动、倍速切换、自动连播、单条语音按需解码并另存 `WAV`（兼容桌面原生保存与浏览器 Blob 下载）及语音转文字长文本折叠展开；`FtsSearchWorkspace` 筛选类型增加 `voice`。
