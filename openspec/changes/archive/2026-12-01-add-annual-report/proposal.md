# 提案：add-annual-report

## 背景与目标

在 `add-chat-stats` 已建立 `analytics` 纯离线统计引擎与洞察工作台的基础上，本切片为个人账号全量及指定双人/群聊对象提供年度报告生成与离线分享导出能力：呈现年度关键词、早晚聊天作息、高频微信表情、12 个月完整趋势、连续天数与双人互动画像，并支持将报告打包为可脱离应用双击打开的单文件 `file://` 纯离线静态 HTML 页面。

## 变更范围

- **OpenSpec**：扩展 `analytics` 与 `exporter` 能力域规范。
- **`crates/core-db`**：新增 `annual_report.rs`，实现 `compute_annual_report`（个人/双人模式、早晚作息画像、年度首末/最早最晚消息、双人主动发起天数与共同活跃天数、互动画像标签与 12 个月补零趋势）与 `format_annual_report_json`。
- **`crates/core-export`**：新增 `annual_report_html.rs`，实现 `export_annual_report_html`（单文件自包含 `file://` HTML、`write_bytes_atomic`、路径重叠安全拦截、JSONP 脚本闭合防注入、纯 DOM 安全渲染与微信内置表情一致绘制）。
- **`crates/cli`**：新增 `annual-report` 子命令（支持 `--workspace`、`--account`、`--year`、`--peer`、`--out`、`--json` 及 `--demo`）。
- **`src-tauri` & 前端**：新增 `get_annual_report` 与 `export_annual_report_html` 只读 IPC 命令；在前端构建 `AnnualReportPanel.tsx` 与 `syntheticAnnualReportDemo.ts` 并集成入 `ChatStatsWorkspace` 双 Tab 视图。

## 不在范围内

- 面向大模型微调/Prompt 切窗的语料导出（由 M8 `add-ai-corpus` 负责）；
- 任何在线分析、云端托管分享或 CDN 外链资源。
