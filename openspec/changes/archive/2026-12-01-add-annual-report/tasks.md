# 任务清单：add-annual-report

## 1. OpenSpec 规范定义
- [x] 完成 `add-annual-report` 的 `proposal.md`、`design.md`、`specs/analytics/spec.md`、`specs/exporter/spec.md` 与 `tasks.md` 并通过严格校验

## 2. 年度报告计算与静态分享导出核心
- [x] 在 `crates/core-db/src/annual_report.rs` 实现个人/双人年度报告计算、早晚作息分析、双人互动指标与单元测试
- [x] 在 `crates/core-export/src/annual_report_html.rs` 实现单文件 `file://` 年度报告 HTML 导出、防注入转义与路径校验测试

## 3. CLI、桌面端 IPC 与前端「年度报告」工作台
- [x] 新增 `crates/cli/src/cmd_annual.rs` 注册 `annual-report` 子命令并补充端到端测试
- [x] 在 `src-tauri/src/analytics.rs` 与 `commands.rs` 新增 `get_annual_report` 与 `export_annual_report_html`（含守卫与重叠路径单测）
- [x] 新建 `src/components/analytics/AnnualReportPanel.tsx` 与 `src/lib/syntheticAnnualReportDemo.ts`，并集成入 `ChatStatsWorkspace` 与 `tauri.ts`

## 4. 全量门禁验证
- [x] 完成 OpenSpec 严格校验、红线审计、`scripts/ci` 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor`、`npm run build` 及模板脚本语法校验
- [ ] [真机手工验证] 在桌面端切换个人与双人年度报告、导出静态 HTML 并在 Chrome / Edge 通过 `file://` 双击核验排版与打印效果
