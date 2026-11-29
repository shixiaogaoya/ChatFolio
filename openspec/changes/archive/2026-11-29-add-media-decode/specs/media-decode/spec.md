# Spec Delta: 媒体离线解码（media-decode）

## Purpose

定义微信 4.x 本地加密图片（旧版 XOR 与动态 V2 容器）、WxAM（`wxgf`）原图以及 SILK v3 语音（含 `media_*.db` 内存 BLOB 与本地文件）的离线解码、账号缓存隔离与诚实降级规则，保障在纯本地环境下尽可能还原真实媒体且绝不联网或伪造内容。

## ADDED Requirements

### Requirement: 动态 V2 图片密钥双来源与样本先验校验
针对微信 4.x 启用动态密钥的 V2 图片容器，解码器必须（MUST）支持两种离线密钥来源：从本机 `kvcomm` `key_*.statistic` 提取账号 `code` 并结合 `wxid` 派生（`xor_key = code & 0xFF`、`aes_key = md5(f"{code}{wxid}")[:16]`），以及在缺少本机 `kvcomm` 的离线 `xwechat_files` 手动导入场景下接受 `KeySet` 中可选保存或手动填入的离线 V2 图片密钥作为兜底；两种来源均必须（MUST）通过该账号真实 V2 `.dat` 样本解密命中 JPEG/PNG/GIF/WxAM 魔数头后才启用批量解密，且真实 `code`、密钥与样本严禁写入源码或 Git。

#### Scenario: 通过 kvcomm 派生或离线 KeySet 兜底解密混合 V1/V2 图片
- **WHEN** 传入包含旧版异或图片与动态 V2 容器图片的账号目录及 `wxid`，并提供本机 `kvcomm` 统计文件或 `KeySet` 中的离线 V2 图片密钥
- **THEN** 解码器自动区分容器头格式，经样本魔数头校验通过后还原出完整可读取的 JPEG/PNG/GIF/WxAM 数据

#### Scenario: V2 样本魔数头校验失败时拒绝批量解密
- **WHEN** 派生或手动填入的 V2 图片密钥无法将账号真实 V2 `.dat` 样本解密为 JPEG/PNG/GIF/WxAM 有效魔数头
- **THEN** 解码器中止批量解密并返回明确的样本校验失败错误，不产出损坏的解码文件

### Requirement: WxAM 原图拆包与诚实降级
当原图采用微信私有 WxAM（`wxgf`）封装时，解码器必须（MUST）校验边界并剥离私有容器头后调用外部通过 CLI 或参数配置的本机 `ffmpeg` 解帧；在未配置或缺少 `ffmpeg`、容器头结构异常、或本地原图已被微信清理且无缓存时，必须（MUST）严格返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`，绝不联网拉取微信 CDN 或伪造空白占位图。

#### Scenario: 传入本机 ffmpeg 路径成功解帧 WxAM 原图
- **WHEN** 输入有效 `wxgf` 原图文件并传入可用的本机 `ffmpeg` 可执行路径
- **THEN** 解码器剥离私有头并调用 `ffmpeg` 输出标准 JPEG/PNG 图像至该账号媒体缓存目录

#### Scenario: 缺少 ffmpeg、头结构异常或原图已被清理时诚实降级
- **WHEN** 未配置/缺少本机 `ffmpeg`、`wxgf` 容器头结构异常，或本地原图已被微信清理且无缓存
- **THEN** 接口返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }` 并附带明确诊断原因，不发起网络请求且不生成伪造占位图

### Requirement: SILK v3 内存 BLOB 与文件双入口直转 WAV
针对微信 SILK v3 编码的语音数据，解码器必须（MUST）通过 `build.rs` 与 `cc` 静态编入轻量 SILK v3 C 解码器，同时提供内存字节流（`&[u8]`，直接承接 `core-db` 从 `media_*.db` 读出的语音 BLOB）与本地文件路径双入口，在当前进程内输出标准 24kHz/16-bit 单声道 WAV 音频。

#### Scenario: 直接转码来自 media_*.db 的内存 SILK BLOB
- **WHEN** 传入由 `core-db` 从 `media_*.db` 提取的 SILK v3 语音内存字节流 `&[u8]`
- **THEN** 解码器在当前进程内直接输出标准 24kHz/16-bit 单声道 WAV 音频，无需拉起外部转码进程

#### Scenario: 转码本地 SILK v3 语音缓存文件
- **WHEN** 传入包含 SILK v3 头部的本地语音文件路径
- **THEN** 解码器在当前进程内高速输出标准 24kHz/16-bit 单声道 WAV 文件以供浏览器或离线 HTML `<audio>` 播放

### Requirement: 账号隔离的懒解码缓存与内容哈希去重
解码器必须（MUST）将媒体解码产物统一按账号隔离落盘在工作目录 `accounts/<account_id>/media-cache/` 下，支持按需懒解码并在落盘时依据内容哈希去重复用，同时保持微信源目录严格只读。

#### Scenario: 同账号重复媒体按需懒解码并命中缓存去重
- **WHEN** 同一账号下多条消息指向相同内容哈希的加密图片或语音并触发按需解码
- **THEN** 解码结果仅首次写入 `accounts/<account_id>/media-cache/`，后续请求直接复用既有缓存路径且不修改源目录
