# analytics 增量规范：add-annual-report

## ADDED Requirements

### Requirement: 个人与双人纯离线年度报告计算引擎
`crates/core-db` MUST 提供纯离线只读年度报告计算引擎 `compute_annual_report(db, query, cancel)`，支持全账号汇总（`AnnualReportMode::Personal`）与指定 `peer_session_id` 互动对象分析（`AnnualReportMode::Duo`）；引擎 MUST 校验显式 `year` 位于 `1970..=9999` 并在未指定年份时自动降序探测并选取最新可用年份，统计目标东八区（UTC+8）自然年的消息总量、收发比、活跃天数、连续最长聊天区间、固定补齐 12 个月（`YYYY-01..=YYYY-12`）趋势、年度关键词、`top_emoticons` 微信表情及年度首末消息摘要（严格脱敏且截断），同时支持协作式取消。

#### Scenario: 计算个人模式与跨年数据的年度报告并补齐 12 个月趋势
- **WHEN** 针对包含跨多个年份消息的只读数据库调用 `compute_annual_report` 分别指定个人全量模式与不同年份参数
- **THEN** `available_years` 准确返回降序可用年份列表，目标年仅计入该东八区自然年内消息并输出完整 12 个月的趋势条目，且所有摘录和关键词不含 `aeskey` 或敏感 XML

### Requirement: 早晚聊天作息画像与双人互动指标
`compute_annual_report` MUST 基于东八区（UTC+8）24 小时分布生成 `ScheduleProfile`：统计晨（`06..=11`）、午（`12..=17`）、晚（`18..=22`）、深夜（`23..=05`）四时段计数与作息画像标签，选取 `05:00..=11:59` 最早一条消息作为 `earliest_message`，并以凌晨 `04:59` 晚于 `23:59` 的作息序在 `22:00..=04:59` 区间选取 `latest_night_message`；当处于 `AnnualReportMode::Duo` 模式时，MUST 额外计算双方每日首条对话主动发起天数、共同活跃天数、双方平均消息字数与单日最高互动峰值日。

#### Scenario: 准确判定凌晨深夜消息序与双人互动主动发起统计
- **WHEN** 双人年度会话包含 `23:50` 与次日 `02:30` 的深夜消息及多天交互记录
- **THEN** `latest_night_message` 正确识别 `02:30` 为年度最晚消息，`duo_metrics` 准确统计双方 `self_initiated_days`、`peer_initiated_days`、`mutual_active_days` 与各自平均字数
