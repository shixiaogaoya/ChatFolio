# exporter 增量规范：add-annual-report

## ADDED Requirements

### Requirement: 纯 file:// 单文件离线年度报告 HTML 分享导出
`crates/core-export` MUST 提供 `export_annual_report_html`，在严格校验 `output_dir` 不得与微信源目录或工作区 `db/` 目录重叠后，通过 `write_bytes_atomic` 原子写出单文件自包含离线页 `annual-report-<year>-<personal|duo>.html`；报告数据载荷 MUST 经 `escape_json_for_script` 转义防脚本逃逸，页面 MUST 全程使用 `textContent` 与纯 DOM API 构造图表、作息分布、关键词词云、微信内置 `[表情]` 及 `@media print` 排版（零网络请求、零外部 CDN、零 `innerHTML`/`outerHTML`/`document.write`）。

#### Scenario: 导出可独立双击浏览的年度报告 HTML 并拦截重叠保护目录
- **WHEN** 对包含 `</script>` 文本与 `aeskey` 干扰字段的年度报告调用 `export_annual_report_html`，或将输出目录指向工作区 `db/` 受保护目录
- **THEN** 合法路径原子产出纯离线零外链 HTML（包含安全转义脚本与纯 DOM 渲染逻辑），受保护重叠路径被 `ExportError::PathOverlap` 立即拒绝且不写入文件

### Requirement: 年度报告 CLI、桌面端 IPC 与交互预览面板
`crates/cli` MUST 提供 `annual-report` 子命令支持工作区查询、`--peer` 双人报告、`--out` 导出离线 HTML 与 `--demo --json` 自测；`src-tauri` MUST 注册受 `ViewerState` 只读守卫与 `validate_host_output_dir` 保护的 `get_annual_report` 和 `export_annual_report_html` `spawn_blocking` 命令；前端 MUST 提供 `AnnualReportPanel.tsx` 集成入 `ChatStatsWorkspace`，支持个人/双人模式与年份切换、直接跳转到与某联系人的双人年报、以及一键导出离线 HTML 分享文件（非桌面环境仅使用 `wxid_synthetic_*` 演示数据）。

#### Scenario: 通过 CLI、桌面 IPC 与前端面板预览并导出年度报告
- **WHEN** 执行 `chatfolio-cli annual-report --demo --json --out <dir>`、调用桌面端 `get_annual_report`/`export_annual_report_html` 或在前端「数据洞察 -> 年度报告」切换个人/双人模式并触发导出
- **THEN** CLI 与桌面端输出完整脱敏报告与离线 HTML 文件（并发写锁与受保护路径均被安全拦截），前端交互式呈现年度封面、作息画像、12 月趋势与词云
