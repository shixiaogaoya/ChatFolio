# 第三方说明与致谢（NOTICE）

## 致谢

1. **LC044/WeChatMsg（原留痕项目）**：感谢原作者 SiYuan 及早期贡献者提出的「我的数据我做主」理念与微信数据库结构探索。**ChatFolio（语册）** 为基于 Tauri v2 + Rust 从零独立设计的开源项目，不包含原项目代码或闭源商业版组件。
2. **微信 4.x 存储与媒体格式研究**：SQLCipher 4 分页参数、Zstandard 消息压缩格式、`kvcomm` V2 图片密钥派生关系与 SILK v3 封装格式均参考社区公开文档并通过独立合成测试向量验证。
3. **Skype SILK v3 SDK（BSD-3-Clause）**：`crates/core-media/vendor/silk/` 静态编入的 SILK v3 纯 C 编解码器源码源自 Skype Limited 发布的开源 SILK SDK（`Copyright (c) 2006-2012, Skype Limited. All rights reserved.`），遵循 BSD-3-Clause 许可证分发，完整许可文本见 `crates/core-media/vendor/silk/LICENSE`。

## 随包分发组件声明（M4 起生效）

- **裁剪版 FFmpeg（LGPL-2.1-or-later）**：为实现纯本地离线还原 WxAM / 音视频媒体，正式发布安装包将在 CI 构建阶段拉取按 LGPL 兼容选项裁剪编译的独立 `ffmpeg` 可执行文件（不开启 `--enable-gpl` 或非自由组件），并在安装包同目录附带对应 LGPL 许可证文本与可复现构建说明。源码仓库本身不存放任何 `ffmpeg` 二进制文件。
