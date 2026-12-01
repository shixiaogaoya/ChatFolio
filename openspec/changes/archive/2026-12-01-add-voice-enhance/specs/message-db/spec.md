## Purpose

规范 `message-db` 对微信 4.x 本地语音转文字缓存（`packed_info_data` Protobuf 与 `<voicetrans>` XML）的只读脱敏提取，以及语音转文字正文写入独立 `fts.db` 全文检索索引的能力。

## ADDED Requirements

### Requirement: WeChat 4.x local voice transcript extraction and sanitization
`core-db` MUST 在不发起任何网络请求或不调用外部 ASR 的前提下，仅从消息行本地 `packed_info_data`（Protobuf `field 5 -> field 2` 为主、`field 14 -> field 2` 兼容）或语音 XML（`<voicetrans>` / `<voicemsg>` 属性）提取微信已缓存的语音转文字至 `ParsedContent::Voice.transcript`，并过滤密钥、外链属性、控制字符、原始 XML 与纯 MD5 十六进制串。

#### Scenario: Extract sanitized voice transcript from 4.x packed_info_data and XML fallback
- **WHEN** 语音消息（`local_type = 34`）在 `packed_info_data` 的 Protobuf `field 5 -> field 2`（或 `field 14 -> field 2`）包含本地转文字，或 XML 包含 `<voicetrans transtext="...">`
- **THEN** `parse_message_payload` 将清洗后的转文字写入 `ParsedContent::Voice.transcript` 并在消息摘要附带截断预览，同时误包含于图片 `field 3` 哈希或未转写消息均不误判

#### Scenario: Reject sensitive tokens or malformed payloads without failing message parsing
- **WHEN** `packed_info_data` 载荷截断畸形，或转文字字段仅含纯 32 位十六进制 MD5、原始 XML 标签或 `aeskey=`/`cdnurl=` 敏感属性
- **THEN** 提取器安全丢弃敏感或畸形值并将 `transcript` 设为 `None`，不中断同批其它消息读取

### Requirement: FTS5 indexing and search of voice transcripts
独立 `fts.db` 检索索引 MUST 通过 `extract_searchable_text` 收录非空且脱敏后的 `ParsedContent::Voice.transcript`（记录类型为 `"voice"`），并支持中英短词检索与 `kind = "voice"` 过滤；无转文字语音保持不写入空检索文档且不阻碍游标推进。

#### Scenario: Index voice transcript into fts.db and match CJK or prefix queries
- **WHEN** `FtsIndex::sync_incremental` 扫描同时包含“已转文字语音”与“无转文字语音”的账号消息表
- **THEN** 含转文字语音写入 `fts_docs`（`kind = "voice"`）并可通过 `FtsIndex::search_readonly` 命中及返回安全 `snippet_segments`，无转文字语音仅推进游标而不污染检索结果，且 `xwechat_files` 全程保持未写入状态
