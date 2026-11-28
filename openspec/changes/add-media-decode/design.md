# 设计：离线媒体解码与优雅降级管线

## 上下文与约束

- 动态 V2 容器格式为 `[15B 头][AES-128-ECB 密文][单字节 XOR 尾部]`，密钥来源于 `%APPDATA%\Tencent\xwechat\...\kvcomm\key_*.statistic` 的 `code` 与当前账号 `wxid`（`xor_key = code & 0xFF`、`aes_key = md5(f"{code}{wxid}")[:16]`），不得将真实 `code` 或派生密钥写入源码或仓库。
- 约 14% 原图使用私有 `wxgf`（WxAM）封装，内部通常为 HEVC 码流，需要经过剥离私有封装头后交由 `ffmpeg` 转 JPEG/PNG。

## 目标与非目标

**目标：**
- 纯 Rust 完成 V1 异或图片与动态 V2 容器离线批量直解。
- 实现 WxAM 拆包调 `ffmpeg` 解帧，且所有失败或文件过期场景均优雅回退缩略图并明确记录诊断原因。
- 进程内直接完成 SILK v3 → WAV 转码。

**非目标：**
- 不在本切片内处理 CI 构建期下载裁剪版 `ffmpeg` 与 LGPL 打包（属于 `add-ffmpeg-ci`）。

## 关键技术决策

1. **V2 样本头先验校验**：在批处理账号图片前，先从本账号目录采样 V2 `.dat` 文件，验证解密后是否命中 JPEG/PNG/GIF/WxAM 魔数头；校验通过才缓存内存态 `V2ImageKeySpec`。
2. **WxAM 两段式解帧 + 诚实降级**：`core-media` 剥离 `wxgf` 容器头抽出裸码流后通过标准输入管道或临时文件交可配置的 `ffmpeg` 可执行文件解码；未配置 `ffmpeg` 或解码失败时返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`，绝不伪造空白图片。
3. **内嵌轻量 SILK 解码器**：在 `core-media` 通过 `build.rs` + `cc` 静态编入精简 SILK v3 C 解码实现，导出 24kHz/16-bit 单声道标准 WAV 头，兼顾批量转码速度与零外部进程开销。

## 风险与兜底

- **WxAM 变体头偏移差异**：探针阶段先以本机真实 `wxgf` 样本验证容器字段分布，并在拆包器里加入魔数与帧长度边界校验，异常样本安全触发缩略图降级而非 panic。
