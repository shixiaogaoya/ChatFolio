# 设计：add-annual-report

## 1. 个人与双人年度报告计算（`crates/core-db/src/annual_report.rs`）

1. **可用年份自动探测与区间过滤**：
   - 校验显式传入的 `year` 位于 `1970..=9999`，否则返回 `DbError::InvalidArgument`。
   - 先扫描目标会话的消息年份（按东八区 UTC+8 折算），输出降序 `available_years`，未指定年份时自动选取最近有效年份。
2. **早晚聊天作息算法**：
   - 将每日 24 小时按 UTC+8 划分为晨（`06..=11`）、午（`12..=17`）、晚（`18..=22`）与深夜（`23..=23` 与 `00..=05`）；
   - 「最早清晨消息」在 `05:00..=11:59` 区间内取 `sec_of_day` 最小的一条非系统消息；
   - 「最晚深夜消息」在 `22:00..=04:59` 区间内按 `(sec_of_day - 5 * 3600).rem_euclid(86_400)` 最大排序，使 `02:30` 逻辑晚于 `23:50`；
   - 据四时段占比自动生成中文作息画像标签与说明。
3. **双人互动指标（`DuoInteractionMetrics`）**：
   - 当指定 `peer_session_id` 时进入 `AnnualReportMode::Duo`，跟踪每个自然日首条非系统消息发出者以统计 `self_initiated_days` / `peer_initiated_days`、统计双方共同发言日 `mutual_active_days`、双方平均字符数及单日最高互动峰值日。
4. **严格脱敏**：
   - 复用 `analytics.rs` 的敏感文本判定与词云提取，年度代表消息 `snippet` 截断至 `<= 80` 字符且绝不输出 `aeskey` 或原始 `<msg>`/`<appmsg>` XML。

## 2. 单文件 `file://` 年度报告分享导出（`crates/core-export/src/annual_report_html.rs`）

- 严格调用 `validate_export_output_dir(&request.output_dir, &request.protected_dirs)` 拦截与微信源目录及工作区 `db/` 目录重叠；
- 以 `escape_json_for_script` 对 `AnnualReportData` 执行 `</` -> `<\/`、`<!--` -> `<\!--` 与 `\u2028`/`\u2029` 转义，注入单文件 `annual-report-<year>-<personal|duo>.html` 原子落盘；
- 模板内置响应式海报卡面、作息分布条、12 月趋势图、词云及内置微信 `[表情]` Unicode 渲染与打印样式，严格零外链、零 `innerHTML`/`outerHTML`/`document.write`。
