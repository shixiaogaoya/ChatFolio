# analytics Specification

## Purpose

定义 `ChatFolio` 纯离线聊天记录统计分析与数据洞察边界：基于工作区本地只读已解密数据库完成消息总量、收发比、联系人与群成员互动排行、东八区（UTC+8）24×7 活跃热力图、连续聊天天数、媒体分布及本地中文分词词云统计，全程零网络请求与零敏感密钥泄露。

## ADDED Requirements

### Requirement: 纯离线聊天统计引擎与时间会话筛选
`crates/core-db` MUST 提供纯离线只读统计引擎 `compute_chat_stats(db, query, cancel)`，在不修改微信源目录或工作区数据库且不发起任何网络请求的前提下计算并返回 `ChatStatsReport`；统计引擎 MUST 支持按 `session_ids` 指定单个或多个会话、按 `start_timestamp` / `end_timestamp` 过滤时间范围（拒绝起始大于结束的非法范围）、按 `include_folded_groups` 控制折叠群聊纳入、以及通过 `Option<&AtomicBool>` 协作式取消；统计总览与排行 MUST 准确产出消息总量、发出/收到/系统消息数、收发比千分比（`sent_ratio_x10`）、活跃会话数与联系人/群成员互动排行、以及全 16 类 `MessageKind` 分布。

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
