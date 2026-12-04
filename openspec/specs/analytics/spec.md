# analytics Specification

## Purpose

定义 `ChatFolio` 纯离线聊天记录统计分析与数据洞察边界：基于工作区本地只读已解密数据库完成消息总量、收发比、联系人与群成员互动排行、东八区（UTC+8）24×7 活跃热力图、连续聊天天数、媒体分布及本地中文分词词云统计，全程零网络请求与零敏感密钥泄露。

## Requirements

### Requirement: 纯离线聊天统计引擎与时间会话筛选
`crates/core-db` MUST 提供纯离线只读统计引擎 `compute_chat_stats(db, query, cancel)`，在不修改微信源目录或工作区数据库且不发起任何网络请求的前提下计算并返回 `ChatStatsReport`；统计引擎 MUST 支持按 `session_ids` 指定单个或多个会话、按 `start_timestamp` / `end_timestamp` 过滤时间范围（拒绝起始大于结束的非法范围）、按 `include_folded_groups` 控制折叠群聊纳入、以及通过 `Option<&AtomicBool>` 协作式取消；统计总览与排行 MUST 准确产出消息总量、发出/收到/系统消息数、收发比千分比（`sent_ratio_x10`）、活跃会话数、联系人/群成员互动排行（群成员条目包含在截断前按该群全部非系统发言计算的千分比 `group_share_x10`）、以及全 16 类 `MessageKind` 分布。

#### Scenario: 执行带时间区间和会话筛选的离线统计与协作取消
- **WHEN** 针对包含单聊、群聊、折叠群聊与多种消息类型的账号调用 `compute_chat_stats` 并分别传入全量查询、单会话时间窗口筛选与取消标志
- **THEN** 全量与筛选查询严格返回范围匹配的总量、收发比、联系人/群成员排行和媒体分布（类别合计等于总消息数）；传入取消标志时提前安全退出并标注 `cancelled = true`

### Requirement: 24x7 活跃热力图、月度趋势与连续聊天天数计算
`compute_chat_stats` MUST 将有效消息时间戳（兼容秒级与毫秒级）按东八区（UTC+8）拆分为 `7 × 24` 活跃矩阵（周一=0 至周日=6 × 00 至 23 时）及对应小时和星期汇总计数，计算月度（`YYYY-MM`）发出与收到趋势；同时 MUST 基于消息去重自然日集合精确计算最长连续聊天天数及起止日期、最近连续聊天天数及起止日期，以及单日消息量峰值日（`busiest_day`）。

#### Scenario: 计算跨月断续会话的连续天数、峰值日与 24x7 矩阵
- **WHEN** 会话历史存在一段连续 3 天的消息、随后间隔中断数天、再有连续 2 天的消息且某一自然日与 UTC+8 时段具有明显峰值
- **THEN** 报告精确返回 `longest_streak_days = 3`、`current_streak_days = 2`、正确的峰值自然日 `busiest_day`、准确的月度趋势计数与精确落格的 `7 × 24` 活跃热力图数据

### Requirement: 本地离线中文分词词云与脱敏安全边界
`crates/core-db` MUST 提供纯本地离线中文分词与词云统计能力（无需在线词库或外接模型），在提取文本正文与语音转文字时彻底剥离 URL、原始 XML 节点与 `aeskey` 等敏感字段标记并过滤中英文停用词；统计引擎 MUST 输出归一化权重（`1..=100`）的 `word_cloud` 高频词列表以及微信内置 `[表情]` 高频排行 `top_emoticons`。

#### Scenario: 从包含中文对话、微信表情、URL 与敏感 XML 的消息生成脱敏词云
- **WHEN** 消息包含中文常用词汇、英文术语、`[微笑]`/`[捂脸]` 内置表情以及掺杂 `aeskey` 或原始 XML 段落的文本
- **THEN** `word_cloud` 输出切分合理且经过停用词过滤的高频词汇，`top_emoticons` 准确统计 `[微笑]`/`[捂脸]` 出现次数，且统计报告任何字段均不包含 `aeskey` 或敏感 XML 属性

### Requirement: CLI 统计子命令、桌面端只读 IPC 与数据洞察工作台
`crates/cli` MUST 提供 `stats` 子命令支持对工作区账号执行只读统计（含 `--session`、`--since`、`--until`、`--include-folded`、`--json`）以及纯合成数据的 `--demo` 自测模式；`src-tauri` MUST 注册受 `ViewerState` 只读守卫保护的 `get_chat_stats` `spawn_blocking` 命令并同时兼容密码库与明文直导账号；前端 MUST 提供 `ChatStatsWorkspace.tsx` 数据洞察工作台并接入主导航，非桌面浏览器预览环境 MUST 仅使用 `wxid_synthetic_*` 合成演示数据。

#### Scenario: 通过 CLI、桌面端 IPC 与前端数据洞察工作台展示统计结果
- **WHEN** 运行 `chatfolio-cli stats --demo --json`、在桌面端调用 `get_chat_stats`（含活跃写守卫并发场景）或在前端切换至「数据洞察」导航页
- **THEN** CLI 输出合法脱敏统计 JSON，桌面端正常查询持只读守卫并互斥拦截并发写守卫（`ACCOUNT_BUSY`），前端渲染 KPI 总览、24×7 热力图、月度趋势、联系人/群成员排行、媒体分布与词云并在非桌面环境仅使用 `wxid_synthetic_*` 样本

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

### Requirement: 可配置隐私脱敏管道、离线预览与 Token 估算
`crates/core-export` MUST 提供可配置隐私脱敏管道 `redact_text_with_config` 与离线预览入口 `build_ai_corpus_preview`，支持按配置开关脱敏 11 位手机号（`[手机号]`）、邮箱（`[邮箱]`）、18 位身份证号（`[身份证号]`）、16–19 位银行卡号（`[银行卡/账号]`）、`wxid_*` 标识符（`[微信号]`）、HTTP(S) 链接（`[链接]`）、参与者昵称匿名化与自定义敏感词（`[已脱敏]`），输出精确分类命中计数 `PrivacyRedactionStats` 与纯整型计算的 `estimate_token_count` 估算结果，并彻底拦截残留 XML 与 `aeskey` 字段。

#### Scenario: 对包含多类敏感标识符和自定义词的消息执行脱敏预览与 Token 估算
- **WHEN** 调用 `build_ai_corpus_preview` 处理同时包含手机号、邮箱、18 位身份证号、16 位银行卡号、`wxid_*` 账号、URL、自定义关键词与 `aeskey` 的消息样本
- **THEN** 返回的窗口文本与导出产物均已完成对应占位替换，不包含任何上述敏感原文或 `aeskey`，且 `redaction_stats` 准确统计各类脱敏次数并给出 `estimated_tokens > 0`
