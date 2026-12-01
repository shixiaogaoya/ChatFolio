## Purpose

规范 `exporter` 对 `MediaExportOptions` 原视频与文件附件携带开关、单文件体积阈值、导出总媒体体积预算以及流式去重渲染的要求。

## ADDED Requirements

### Requirement: Extended MediaExportOptions for videos, file attachments, and size budgets
`MediaExportOptions` MUST 在完全兼容既有序列化与默认行为（`MediaExportOptions::all()` 默认 `include_videos = false`、`include_files = false` 与无体积上限）的前提下，扩展 `include_videos`、`include_files`、`max_single_file_bytes: Option<u64>` 与 `max_total_media_bytes: Option<u64>`；`ExportAssetStore` MUST 支持 64 KiB 分块流式 `SHA-256` 去重与原子写入，命中去重时不重复计入预算上限，超出单文件阈值或总预算时不写入残缺文件并按诚实降级或跳过策略记录原因。

#### Scenario: Export original videos and file attachments with content deduplication and HTML/Markdown links
- **WHEN** 以开启 `include_videos = true` 与 `include_files = true` 执行导出且不同消息或账号引用相同文件或视频资产
- **THEN** 原视频与文件附件按内容 `SHA-256` 去重写入 `assets/` 仅一份（不重复扣减预算），离线 HTML 渲染原生 `<video controls>` 与安全下载链接，Markdown/JSON 同步携带对应相对资产引用

#### Scenario: Enforce single-file limit and total media budget with honest fallback or skip
- **WHEN** 设置 `max_single_file_bytes` 或 `max_total_media_bytes` 并导出包含超出阈值的视频或大文件附件的会话
- **THEN** 超限视频与附件不会写入破损截断文件（累计写入总资产字节数不超总预算），超限视频在允许图片时诚实降级为缩略图（并记录原因），超限附件标记 `skipped` 且总体导出流程正常完成
