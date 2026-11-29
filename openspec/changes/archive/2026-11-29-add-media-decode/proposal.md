# 提案：实现 V1/V2 图片、WxAM 与 SILK 离线媒体解码

## Why

微信 4.x 的图片与语音大量采用加密或私有封装：2025-08 起启用动态密钥的 V2 容器图片，约 14% 原图采用 WxAM（`wxgf`）HEVC 容器，语音则以 SILK v3 编码存储在本地文件或 `media_*.db` BLOB 中。同时存在离线导入 `xwechat_files` 目录缺少本机 `kvcomm` 统计文件的场景。没有可靠的离线双来源密钥校验、内存语音转码、账号隔离缓存与诚实降级策略，浏览器视图和离线导出都会出现裂图或无法播放语音。

## What Changes

- 在 `crates/core-media` 实现旧版单字节 XOR 与动态 V2 图片解密，支持本机 `kvcomm` `code` + `wxid` 离线派生及 `KeySet` 可选离线 V2 图片密钥兜底双来源，经账号真实 V2 `.dat` 样本魔数头校验通过后才启用批量解码。
- 实现 WxAM（`wxgf`）容器头拆包与调用可配置的外部本机 `ffmpeg` 解帧；未配置/缺少 `ffmpeg`、头结构异常或原图已被微信清理且无缓存时，严格返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`，绝不联网拉取 CDN 或伪造空白占位图。
- 通过 `build.rs` + `cc` 静态集成轻量 SILK v3 C 解码器，同时提供内存字节流（`&[u8]`，承接 `core-db` 从 `media_*.db` 读出的语音 BLOB）与本地文件路径双入口，在进程内直转标准 24kHz/16-bit 单声道 WAV。
- 明确媒体缓存统一按账号隔离落盘于 `accounts/<account_id>/media-cache/`（支持按需懒解码与内容哈希去重），并在 `memotrace-cli` 提供 `decode-media` 探针覆盖本地文件与语音 BLOB 验证。

## Capabilities

### New Capabilities

- `media-decode`: V1/动态 V2 图片双来源密钥校验与解密、WxAM（`wxgf`）拆包与 `FallbackThumbnail` 降级策略、SILK v3 内存 BLOB/文件双入口转 WAV 及账号级缓存布局

### Modified Capabilities

<!-- 无 -->

## Impact

- 影响范围：`crates/core-media`、`crates/cli`（与 `crates/core-key` `KeySet` 离线 V2 密钥字段、`crates/core-db` `media_*.db` 语音 BLOB 通过数据结构与切片契约衔接）。
- 合规与非目标：`crates/core-media` 零联网，`ffmpeg` 二进制及真实 `code`/密钥/样本绝不入 Git；本切片仅支持 CLI/参数传入本机 `ffmpeg` 路径，CI 自动下载并校验 LGPL 裁剪版 `ffmpeg` 归 `add-ffmpeg-ci` 切片负责。
