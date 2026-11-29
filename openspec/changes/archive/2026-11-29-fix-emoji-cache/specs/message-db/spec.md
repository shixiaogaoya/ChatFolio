# Spec Delta: 自定义表情 MD5 兼容提取与离线降级展示（message-db）

## ADDED Requirements

### Requirement: 表情 XML 多大小写 MD5 属性与 packed_hints 兜底提取
`core-db` 的 `parse_emoji_xml` 必须（MUST）兼容读取 `<emoji>` 节点下的 `md5`、`MD5` 与 `androidmd5` 属性，并在 XML 缺少有效 MD5 属性时回退使用 `packed_hints.md5_candidates` 中的首个合法 32 位十六进制候选；提取结果必须（MUST）统一规范化为小写 32 位十六进制字符串且仅用于生成本地缓存索引键（`emoji/<product_id>/<md5>` 或 `emoji/custom/<md5>`），严禁提取、保留或请求任何微信表情 CDN URL。

#### Scenario: 兼容大小写 MD5 属性及 packed_hints 兜底并忽略 CDN URL
- **WHEN** 表情消息 XML 仅包含大写 `MD5` 或 `androidmd5` 属性（含大小写混合十六进制）并携带 `cdnurl`/`thumburl`，或 XML 缺失 MD5 属性但 `packed_info_data` 提取到合法 32 位十六进制 `packed_hints.md5_candidates`
- **THEN** `parse_emoji_xml` 输出规范化的小写 32 位十六进制 `md5` 与对应本地索引键 `local_cache_key`，且解析结果与卡片详情中不包含任何远端 CDN URL

### Requirement: 自定义表情解码优先渲染与离线降级真实原因展示
桌面端渲染 `type = "emoji"` 消息时，无论后端解析结果为正常解码（`status = "decoded"`）还是带可用缩略图的降级状态（`status = "fallback_thumbnail"`），前端必须（MUST）优先展示本地解码图像（`fallback_thumbnail` 需同时给出降级提示）；仅当无可用本地图像时才退化为占位卡片，且必须（MUST）在占位卡片中展示后端返回的真实离线降级原因（`fallback_reason`）或脱敏诊断消息，严禁静默吞掉原因或发起任何远端请求。

#### Scenario: 解码图或 fallback_thumbnail 优先展示图像且无图占位显示真实 fallback_reason
- **WHEN** 自定义表情分别处于正常解码返回 `cache_key`、`Persist` 缺失 `ffmpeg` 返回带缩略图 `cache_key` 的 `fallback_thumbnail`，或本地完全缺失/解密失败返回无可用图的 `not_found`/`fallback_thumbnail` 状态
- **THEN** 前两种情况均优先渲染本地解码图像（降级态附带缩略图降级标识与原因），无可用图时占位卡片清晰展示后端返回的真实 `fallback_reason`，全程零网络请求
