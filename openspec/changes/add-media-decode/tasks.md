# 任务清单：add-media-decode

## 1. 图片容器识别、双来源密钥与 V1/V2 离线直解

- [x] 1.1 实现旧版单字节 XOR `.dat` 图片魔数探测与流式解密输出
- [x] 1.2 实现本机 `kvcomm` `key_*.statistic` `code` 提取与 `wxid` 组合 MD5 派生（`xor_key = code & 0xFF`、`aes_key = md5(f"{code}{wxid}")[:16]`），并支持 `KeySet` 可选离线 V2 图片密钥兜底接入
- [x] 1.3 实现账号真实 V2 `.dat` 样本魔数头（JPEG/PNG/GIF/WxAM）先验校验闸门与动态 V2 容器批量解密（严禁真实 `code`/密钥/样本入库）

## 2. WxAM 拆包、外部可配置 ffmpeg 与诚实降级

- [x] 2.1 解析 `wxgf` 容器边界并剥离私有头，支持通过 CLI/参数传入本机 `ffmpeg` 路径解帧输出 JPEG/PNG（不处理 CI 随包下载，留待 `add-ffmpeg-ci`）
- [x] 2.2 统一实现 `DecodeOutcome::FallbackThumbnail { thumbnail_path, reason }` 降级逻辑，严格覆盖未配置/缺少 `ffmpeg`、头结构异常与原图已被清理场景

## 3. SILK v3 双入口转码与账号缓存布局

- [x] 3.1 通过 `build.rs` + `cc` 静态编入轻量 SILK v3 C 解码器，同时提供内存字节流（`&[u8]`，承接 `core-db` 从 `media_*.db` 读取的语音 BLOB）与本地文件双入口，输出标准 24kHz/16-bit 单声道 WAV
- [x] 3.2 实现 `accounts/<account_id>/media-cache/` 账号隔离缓存布局，支持按需懒解码与内容哈希去重写入

## 4. 合成单测与 CLI 探针验证

- [x] 4.1 编写合成单测：覆盖 V1/V2 图片往返解密、离线 V2 密钥兜底与样本校验失败分支、WxAM 拆包/降级分支，以及内存 SILK BLOB 与本地文件双入口转码测试
- [x] 4.2 在 `memotrace-cli` 实现 `decode-media` 探针，覆盖本地媒体文件（含可选本机 `ffmpeg` 参数）与 `media_*.db` 语音 BLOB 解码验证
