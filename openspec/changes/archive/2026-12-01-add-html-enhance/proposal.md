# 提案：add-html-enhance

## 背景与目标

`exporter` 能力域已在 M3 与 M6 切片 1 中完成了纯 `file://` 按月 JSONP 分片 HTML 导出及办公格式导出，但离线 HTML 静态浏览页目前仅支持单月关键词过滤与基础消息展示，缺乏跨月/全会话搜索、日期时间轴与月历快速跳转、引用定位原文、与桌面浏览端一致的微信内置文本表情渲染，以及动图表情、视频封面和合并转发子媒体的深度联动。

本切片在不打破纯 `file://` 双击直开、零外部依赖、零 `innerHTML` 与五条红线的前提下，增强 `core-export` 离线 HTML 导出索引与静态浏览页面体验。

## 变更范围

- **OpenSpec**：新增 `add-html-enhance` 增量规范（`exporter`）。
- **`crates/core-export`**：
  - `model.rs`：`ExportMediaRef` 扩展向后兼容可选字段 `poster_path`，`ExportForwardedItem` 扩展可选字段 `media`。
  - `assets.rs` / `common.rs`：解码完整视频时在开启图片选项下同步提取视频缩略图作为封面 `poster_path`；合并转发条目递归解析子媒体（图片/动图/视频/文件）并诚实计入媒体统计。
  - `html.rs` / `html_template.rs`：`manifest.js` 扩展按月 `days` 日期计数与会话级精准 `quote_target_months` 引用目标月映射；静态 `index.html` 新增串行 JSONP 分片加载队列、跨月与全会话检索（带进度与取消）、月历与日期时间轴跳转、引用定位原文及返回、完整微信内置 `[表情]` DOM 安全渲染、动图标识与视频封面/灯箱/画廊及合并转发子媒体联动。
- **测试与校验**：新增跨月引用、日历索引、微信文本表情、动图 GIF、视频封面及合并转发子媒体集成测试，并使用 Node.js 对模板内联脚本做语法检查。

## 不在范围内

- 聊天统计与热力图（由 M7 `add-chat-stats` 负责）；
- 年度报告与报告 HTML 分享（由 M7 `add-annual-report` 负责）；
- 任何在线请求、本地 HTTP 服务或外部表情 CDN 拉取。
