# Spec Delta: 媒体离线解码（media-decode）

## Purpose

定义微信 4.x 本地加密图片（旧版 XOR 与动态 V2 容器）、WxAM（`wxgf`）原图以及 SILK v3 语音的离线解码与优雅降级规则，保障在纯本地环境下尽可能还原真实媒体且绝不伪造内容。

## ADDED Requirements

### Requirement: 动态 V2 图片密钥离线派生与样本自检
针对微信 4.x 启用动态密钥的 V2 图片容器，解码器必须（MUST）从本机 `kvcomm` 统计文件解析账号 `code` 并结合 `wxid` 派生 AES-128-ECB 与尾部 XOR 密钥，使用该账号真实 V2 图片校验通过后再批量解码，且派生结果不写入仓库。

#### Scenario: 离线解密同一账号下混合 V1 与 V2 的图片 dat 文件
- **WHEN** 传入包含旧版异或图片与动态 V2 容器图片的目录及对应账号 `wxid`
- **THEN** 解码器自动区分容器头格式，校验派生密钥后还原出完整可读取的 JPEG/PNG/GIF 图像字节或文件

### Requirement: WxAM 原图拆包与缩略图降级标注
当原图采用微信私有 WxAM（`wxgf`）封装时，解码器必须（MUST）剥离私有容器头并调用随包分发的裁剪版 `ffmpeg` 解帧；若缺少解码能力或原图文件已清理，必须回退同图缩略图并显式返回降级原因，严禁生成伪造占位图。

#### Scenario: 遇到 WxAM 原图或已被清理的过期文件
- **WHEN** 原图文件为 `wxgf` 容器且 `ffmpeg` 不可用，或本地磁盘未缓存该原图
- **THEN** 接口返回 `FallbackThumbnail` 结果并附带明确的诊断原因字符串与可读缩略图路径

### Requirement: 内嵌轻量 SILK 语音直转 WAV
针对微信 SILK v3 编码的本地语音文件，解码器必须（MUST）通过编译期链接的轻量内置 SILK 解码器直接转换为标准 WAV 音频，避免为每条短语音频繁启动外部进程。

#### Scenario: 批量解码会话中的多条语音消息
- **WHEN** 解码一批包含 SILK v3 头部的本地语音缓存文件
- **THEN** 在当前进程内高速输出标准 PCM/WAV 文件以供浏览器或导出 HTML 原生 `<audio>` 标签直接播放
