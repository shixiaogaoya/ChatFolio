# 提案：图片大图查看器、表情包与动态表情（`add-image-emoji`）

## 背景与目标

`ChatFolio` V1 已实现静态图片解密、单帧 `WxAM` 转码以及基于 `kvcomm` 的表情包密钥推导。为完善聊天记录浏览与离线还原体验，V2 第一阶段（M5 切片 `add-image-emoji`）补齐以下四项能力：

1. **离线表情包密钥兜底（`OfflineEmoticonKey`）**：当无本地 `kvcomm` 统计目录（如纯离线 `xwechat_files` 目录导入）时，支持手动导入、外部 `KeyProvider` 协议返回及 `vault.dpapi` 持久化 16 字节 AES-128 表情包密钥，并在解密前通过样本魔数头校验。
2. **只读 `emoticon.db` 表情元数据关联**：在不提取明文外链 URL 或内嵌敏感字段的前提下，以严格只读方式检索 `emoticon.db`，为 `Emoji` 与合并转发子媒体补齐标题、尺寸、扩展名与表情包分组标识。
3. **动态 `WxAM`（`wxgf`）多帧解码**：识别多帧 HEVC Annex-B 码流并调用内嵌/内置 `ffmpeg` 解码为动态 `GIF` 或 `WebP`（含 `WebP -> GIF` 自动回退），不再截断为单帧。
4. **大图查看器与合并转发子媒体预览**：新增带缩放、拖拽平移、旋转、键盘导航、同会话画廊翻页与安全另存为的大图灯箱，并在气泡及消息详情弹窗内直接解析展示合并转发子项图片/表情。

## 范围与边界

- **涉及 crate / 模块**：`core-crypto`、`core-key`、`core-media`、`core-db`、`core-export`、`cli`、`scripts/ci/fetch_ffmpeg.py`、`src-tauri` 与 `src/` 前端查看器及设置向导。
- **红线约束**：
  - `crates/core-*` 零联网，`emoticon.db` 严禁读取或透传 CDN URL 及内嵌解密密钥。
  - `xwechat_files` / `db_storage` / `kvcomm` 全程只读，解码产物仅写入工作区 `media-cache/` 或用户显式选择的非受保护保存路径。
  - 所有测试使用代码合成样本（`wxid_synthetic_*`），不引入真实隐私或大体积二进制。
