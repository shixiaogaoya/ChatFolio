# 提案：实现 V1/V2 图片、WxAM 与 SILK 离线媒体解码

## Why

微信 4.x 的图片与语音大量采用加密或私有封装：2025-08 起启用动态密钥的 V2 容器图片，约 14% 原图采用 WxAM（`wxgf`）HEVC 容器，语音则采用 SILK v3 编码。没有可靠的离线解码与降级策略，浏览器视图和离线导出都会出现裂图或无法播放语音。

## What Changes

- 在 `crates/core-media` 实现旧版单字节 XOR 与 `kvcomm` `code` + `wxid` 离线派生动态 V2 图片解密，并加入账号样本头校验。
- 实现 WxAM（`wxgf`）容器头拆包与调用外部裁剪版 `ffmpeg` 解帧，缺少 `ffmpeg` 或文件已清理时返回带明确原因的 `FallbackThumbnail`。
- 通过 `cc` 编译链接轻量 SILK v3 解码器实现直转 WAV，并在 `memotrace-cli` 提供 `decode-media` 探针。

## Capabilities

### New Capabilities

- `media-decode`: 旧版 XOR 与动态 V2 图片离线密钥派生及样本校验、WxAM（`wxgf`）拆包与 `ffmpeg` 解码降级策略、内嵌 SILK→WAV 转码

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-media`、`crates/cli`。
- 合规与包体：`ffmpeg` 二进制绝不入 Git；本切片在 CLI 探针中允许显式指定本机 `ffmpeg` 路径，CI 自动随包注入放到后续 `add-ffmpeg-ci` 切片。
