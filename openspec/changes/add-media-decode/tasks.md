# 任务清单：add-media-decode

## 1. 图片容器识别与 V1/V2 离线直解

- [ ] 1.1 实现旧版单字节 XOR `.dat` 图片魔数探测与流式解密输出
- [ ] 1.2 实现 `kvcomm` `code` 提取、`wxid` 组合 MD5 派生、真实 V2 样本校验与动态 V2 容器解密

## 2. WxAM 拆包与优雅降级

- [ ] 2.1 解析真实 `wxgf` 容器结构，实现剥离私有头并调用外部 `ffmpeg` 解帧为 JPEG/PNG
- [ ] 2.2 统一实现 `FallbackThumbnail` 降级逻辑，精确返回过期清理/无解码器等原因

## 3. SILK 语音转码、测试与 CLI 探针

- [ ] 3.1 通过 `build.rs` + `cc` 静态集成轻量 SILK v3 解码器并输出标准 WAV 音频
- [ ] 3.2 编写合成 V1/V2 图片与 SILK 往返单测，并在 `memotrace-cli` 提供 `decode-media` 探针验证真机样本
