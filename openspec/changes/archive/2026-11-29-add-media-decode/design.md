# 设计：离线媒体解码与优雅降级管线

## 上下文与约束

- 动态 V2 容器格式为 `[15B 头][AES-128-ECB 密文][单字节 XOR 尾部]`（魔数前缀 `\x07\x08V2\x08\x07`）。本机场景密钥源于 `%APPDATA%\Tencent\xwechat\...\kvcomm\key_*.statistic` 的 `code` 与当前账号 `wxid`（`xor_key = code & 0xFF`、`aes_key = md5(f"{code}{wxid}")[:16]`）；针对手动导入离线 `xwechat_files` 目录缺少本机 `kvcomm` 的场景，需支持从 `KeySet` 读取可选保存或手动填入的离线 V2 图片密钥。严禁将真实 `code`、密钥或样本写入源码或 Git。
- 约 14% 原图使用私有 `wxgf`（WxAM）封装，内部通常为 HEVC 码流，需剥离私有封装头后交外部可配置 `ffmpeg` 转 JPEG/PNG；语音数据则以 SILK v3 编码存放于 `media_*.db` BLOB 或本地文件。
- 安全与诚实红线：`crates/core-media` 零联网、严禁拉取微信 CDN，源目录严格只读，不可解码时绝不伪造空白占位图。

## 目标与非目标

**目标：**
- 纯 Rust 完成 V1 异或图片与动态 V2 容器离线批量直解，支持 `kvcomm` 派生与 `KeySet` 离线兜底双密钥来源及样本头先验校验。
- 实现 WxAM 拆包调可配置本机 `ffmpeg` 解帧，未配置/缺解码器、头异常或原图已被微信清理且无缓存时统一返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`。
- 进程内提供内存字节流（`&[u8]`，承接 `core-db` 读出的 `media_*.db` 语音 BLOB）与本地文件路径双入口完成 SILK v3 → 24kHz/16-bit 单声道 WAV 转码。
- 统一按账号隔离落盘解码缓存至 `accounts/<account_id>/media-cache/`，支持按需懒解码与内容哈希去重。

**非目标：**
- 不在本切片内处理 CI 构建期自动下载校验 LGPL 裁剪版 `ffmpeg` 与随包打包（归 `add-ffmpeg-ci` 切片负责）；本切片仅支持通过 CLI/参数传入本机 `ffmpeg` 路径。
- 不在本切片内发起网络请求或直接读写 SQLite 数据库。

## 关键技术决策

1. **动态 V2 密钥双来源与样本头先验校验**：
   - 优先从本机 `kvcomm` `key_*.statistic` 提取 `code` 并结合 `wxid` 派生 `xor_key` 与 `aes_key`；若为手动导入离线 `xwechat_files` 且缺少本机 `kvcomm`，则回退读取 `KeySet` 中可选保存/手动填入的离线 V2 图片密钥。
   - 无论哪种来源，在启用账号级批量解密前，均必须对当前账号真实 V2 `.dat` 样本执行解密并校验明文是否命中 JPEG/PNG/GIF/WxAM 魔数头；校验通过才在内存态标记 `V2ImageKeySpec` 为已验证，校验失败立即中止并报错。
2. **WxAM 两段式解帧与诚实降级**：
   - `core-media` 先校验 `wxgf` 魔数与帧长度边界，剥离私有容器头抽出裸码流后，通过标准输入管道或临时文件交外部传入的本机 `ffmpeg` 解帧；
   - 未配置/找不到 `ffmpeg`、头结构异常或本地原图已被微信清理且无缓存时，严格返回 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }`，绝不联网拉取微信 CDN 或伪造空白占位图。
3. **SILK v3 双入口内嵌解码器**：
   - 在 `core-media` 通过 `build.rs` + `cc` 静态编入精简 SILK v3 C 解码实现，同时暴露 `&[u8]` 内存字节流入口（直接承接 `core-db` 从 `media_*.db` 提取的语音 BLOB）与本地文件路径入口，在进程内导出标准 24kHz/16-bit 单声道 WAV，兼顾批量转码速度与零外部进程开销。
4. **账号隔离缓存与按需懒解码**：
   - 解码结果统一按账号隔离存入工作目录 `accounts/<account_id>/media-cache/`，采用按需懒解码并基于内容哈希去重，避免重复转码与跨账号混存。

## 风险与兜底

- **WxAM 变体头偏移差异**：先以真实 `wxgf` 样本（不入库）核实容器字段分布，在拆包器中加入魔数与帧长度边界校验，异常样本安全触发 `FallbackThumbnail` 降级而非 panic。
- **离线目录缺少 `kvcomm` 或密钥失效**：通过 `KeySet` 离线 V2 密钥兜底与样本魔数校验双保险兜底，校验不通过时给出明确诊断，引导核对 `wxid` 或补充离线 V2 图片密钥。
