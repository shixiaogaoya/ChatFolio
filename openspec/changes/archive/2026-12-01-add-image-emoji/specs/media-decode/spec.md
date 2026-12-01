## Purpose

规范 `media-decode` 对离线表情包密钥样本兜底校验、多帧动态 `WxAM`（`wxgf`）转码输出以及安全另存为缓存媒体文件的行为边界。

## ADDED Requirements

### Requirement: Offline emoticon key fallback verification
当缺失本地 `kvcomm` 目录或 `kvcomm` 未命中候选密钥时，`core-media` SHALL 支持从 `KeySet.emoticon_key` 回退获取 16 字节 AES-128 密钥，并 MUST 使用目标表情加密样本的前缀魔数头校验通过后方可用于批量解密。

#### Scenario: Verify offline emoticon key against sample cipher
- **WHEN** `kvcomm` 未提供且入参 `KeySet` 含有 `emoticon_key`
- **THEN** 若样本解密后满足已知图片/动画文件头校验，返回 `EmoticonKeySource::OfflineKeySet`；若头校验失败，MUST 返回明确错误而不输出错误解码图像

### Requirement: Animated WxAM (wxgf) decoding to GIF or WebP
`WxamDecodeOptions` SHALL 支持识别多帧 HEVC Annex-B `wxgf` 码流并在表情包或动态图场景下解码为 `GIF` 或 `WebP`（含 `WebP -> GIF` 自动回退），单帧输入则保持静态图片输出且不截断多帧表情动画。

#### Scenario: Multi-frame WxAM stream decodes to animated GIF
- **WHEN** 输入包含多个有效 HEVC 帧边界的 `wxgf` 载荷且 `animated_output_format` 为 `Gif`（或 `Webp` 回退至 `Gif`）
- **THEN** `core-media` 不再传入 `-frames:v 1`，调用内置 `ffmpeg` 输出动画文件并按目标后缀写入 `media-cache/`

#### Scenario: Single-frame WxAM preserves static output format
- **WHEN** 输入仅包含单帧的 `wxgf` 载荷
- **THEN** 即使设置了 `animated_output_format`，解码器仍按静态格式（`Jpeg` 或 `Png`）输出

#### Scenario: Safe export of cached media outside protected workspace paths
- **WHEN** 用户触发桌面端大图另存为缓存媒体文件
- **THEN** 后端 MUST 校验源路径位于账号 `media-cache/` 且目标路径不在 `xwechat_files`、工作目录根、`db/`、`fts.db` 或 `vault.dpapi` 等受保护位置后再执行原子拷贝
