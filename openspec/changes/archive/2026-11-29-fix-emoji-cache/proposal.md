# 提案：修复微信 4.x 本地自定义表情探测、离线解密与降级展示

## Why

- `src-tauri/src/viewer.rs` 中的 `probe_local_emoji_by_md5` 当前仅扁平扫描旧版 3.x 目录（`FileStorage/CustomEmotion`、`msg/emoji`、`FileStorage/Cache`），未覆盖微信 4.x 分桶原图与缩略图目录布局（`business/emoticon/{Persist,Thumb}/<md5[0..2]>/<md5>`、`emoticon/{Persist,Thumb}/...`、`cache/<YYYY-MM>/Emoticon/<md5[0..2]>/<md5>`、`cache/Emoticon/...`），导致真实微信 4.x 会话中的自定义表情在本地存在文件时仍被误判为缺失。
- 微信 4.x `business/emoticon/{Persist,Thumb}` 下的自定义表情文件采用 `AES-128-CBC`（`key = IV`，`PKCS7` 填充）加密，密钥由同账号 `kvcomm` `code` 与 `wxid` 离线派生（`md5(f"{code}{wxid}EMOTICON")` 的 16 字节原始摘要及前 16 个小写 ASCII 十六进制字符候选），而当前 `crates/core-media` 尚无离线表情密钥派生、CBC 解密与分层表情缓存解码入口。
- `crates/core-db/src/parser.rs` 的 `parse_emoji_xml` 仅读取小写 `md5` 属性，未兼容 `MD5`/`androidmd5` 属性或 `packed_hints` 中的 MD5 候选兜底；前端 `MessageBubble.tsx` 在表情无法渲染时仅展示静态元数据卡片，未呈现后端返回的具体离线降级原因（`fallback_reason`）。

## What Changes

- **微信 4.x 表情离线密钥派生、CBC 解密与分层缓存解码（`crates/core-media`）**：
  - 新增 `EmoticonKeySpec`（`Zeroize + ZeroizeOnDrop`、私有密钥字段、不可逆 `redacted_tag()` 指纹与样本绑定摘要），支持基于 `kvcomm` `code` + `wxid` 派生 `md5(f"{code}{wxid}EMOTICON")` 两类候选密钥，并经样本明文图像魔数头（`PNG/GIF/JPEG/WEBP/BMP/WxAM`）校验绑定后启用解密。
  - 引入 workspace 既有的 `cbc` crate 实现 `decrypt_emoticon_bytes`（`AES-128-CBC`、`key = IV`、`PKCS7` 去填充）及样本解析验真辅助 `resolve_and_verify_emoticon_key`。
  - 在 `AccountMediaCache` 新增分层表情缓存解码入口 `decode_emoji_bytes_cached`，按内容 `SHA-256` 复用 `media-cache/` → 明文图像魔数直存 → `wxgf` 交 WxAM 拆包/降级 → 动态 V2 容器解密 → `AES-128-CBC` 表情解密（解出 `wxgf` 时继续转交 WxAM）→ V1 XOR 兜底解密顺序执行。
- **微信 4.x 表情分层目录探测与 `Thumb` 缩略图降级（`src-tauri/src/viewer.rs`）**：
  - 将表情本地探测扩展为返回 `(original_path, thumb_path)`，覆盖微信 4.x `business/emoticon/{Persist,Thumb}`、`emoticon/{Persist,Thumb}`、`cache/<YYYY-MM>/Emoticon`、`cache/Emoticon`（支持 `<md5[0..2]>/<md5>` 分桶与常见后缀/无后缀文件）并保留 3.x 目录向后兼容；每条候选均强制经 `verify_existing_file_within_root` 拦截路径穿越与符号链接/重解析点逃逸。
  - 在 `ViewerSession` / `SessionHandle` 缓存已验真 `Option<EmoticonKeySpec>`；当 `Persist` 为 `wxgf` 且未配置可用 `ffmpeg_path`（或容器头异常）时诚实返回 `fallback_thumbnail` 并自动尝试通过 `decode_emoji_bytes_cached` 解码 `Thumb` 缩略图（含加密 `Thumb`），全程零联网，绝不请求微信 CDN。
- **表情 XML/`packed_hints` MD5 解析兼容与前端真实降级原因展示（`crates/core-db` & `src/`）**：
  - 在 `PackedInfoHints` 收集 `md5_candidates`，`parse_emoji_xml` 兼容 `md5`、`MD5`、`androidmd5` 并以 `packed_hints.md5_candidates` 兜底（规范化为小写 32 位 hex，仅生成本地缓存索引键，绝不提取或请求 CDN URL）。
  - 更新前端 `MessageBubble.tsx` 与 `MessageCardView.tsx`：自定义表情在正常解码或 `fallback_thumbnail`（存在可渲染缩略图）时均优先展示解码图像；无可用图像时在占位卡片呈现真实 `fallback_reason`。
- **明确不做的边界**：
  - 全程纯离线只读，不向微信 CDN 发起任何表情或封面图下载请求，也不修改微信 `xwechat_files` 源目录；
  - 不改动普通图片（`kind: "image"`）的 V1/V2/WxAM 解码语义，不涉及 `add-ffmpeg-ci` sidecar 下载打包或 `core-export` 导出功能；
  - 不顺手修改与本切片无关的既有切片规范或 `openspec/README.md` 索引之外的规划条目。

## Capabilities

### New Capabilities

<!-- 无：本切片在既有 `media-decode` 与 `message-db` 能力域上增量修复自定义表情探测、解密与展示契约 -->

### Modified Capabilities

- `media-decode`: 新增微信 4.x 自定义表情离线密钥派生（`EmoticonKeySpec`）、`AES-128-CBC` 解密（`decrypt_emoticon_bytes`）、分层表情缓存解码入口 `decode_emoji_bytes_cached`，以及 4.x 分层目录探测与 `Thumb` 缩略图诚实降级契约
- `message-db`: 新增 `parse_emoji_xml` 兼容 `md5`/`MD5`/`androidmd5` 与 `packed_hints.md5_candidates` 兜底规范化契约，以及前端自定义表情解码图优先渲染与无图占位真实 `fallback_reason` 展示契约

## Impact

- **`crates/core-media`**：`Cargo.toml` 新增 workspace 已有 `cbc` 依赖；`error.rs`、`image.rs`/`emoticon` 模块、`cache.rs` 与 `lib.rs` 新增 `EmoticonKeySpec`、`decrypt_emoticon_bytes`、`resolve_and_verify_emoticon_key`、`AccountMediaCache::decode_emoji_bytes_cached` 与合成单测（零网络依赖）。
- **`crates/core-db`**：`parser.rs` 扩展 `PackedInfoHints.md5_candidates` 并更新 `parse_emoji_xml` 接入 `packed_hints` 及大小写 MD5 属性兼容与单测。
- **`src-tauri/src/viewer.rs`**：扩展 `ViewerSession`/`SessionHandle` 缓存 `EmoticonKeySpec`，重构表情探测返回 `(original_path, thumb_path)`，并接入 `decode_emoji_bytes_cached` 与 `Thumb` 缩略图降级及单元测试。
- **`src/components/viewer/`**：更新 `MessageBubble.tsx`、`MessageCardView.tsx` 与 `src/lib/syntheticViewerDemo.ts`，确保 `fallback_thumbnail` 缩略图可显示且无图时展示真实 `fallback_reason`。
