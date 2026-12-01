# 提案：add-chat-stats

## 背景与目标

`ChatFolio` 已具备本地只读解密、消息解析、多维浏览检索以及离线多格式导出能力，但尚缺少对聊天历史的结构化统计与可视化洞察能力。本切片引入纯离线 **`analytics`（数据洞察）** 能力域，全部统计运算仅读取工作区本地已解密库并在内存中完成，绝不写入微信源目录，绝不发起任何网络请求。

## 变更范围

- **OpenSpec**：新增 `analytics` 能力域及 `add-chat-stats` 增量规范。
- **`crates/core-db`**：新增 `analytics.rs`，提供 `compute_chat_stats` 纯离线统计引擎（收发比、活跃天数、24×7 活跃热力图、月度收发趋势、连续聊天天数、联系人与群成员排行、全 16 类媒体/消息分布、本地中文分词词云与微信内置表情频次），并附完整单元测试。
- **`crates/cli`**：新增 `stats` 子命令（支持 `--workspace` / `--account` / `--session` / `--since` / `--until` / `--include-folded` / `--top` / `--words` / `--json` 及零隐私 `--demo` 模式）。
- **`src-tauri`**：新增 `analytics.rs` 与 `get_chat_stats` `spawn_blocking` 只读命令（复用 `ViewerState` 只读守卫与明文直导兜底）。
- **前端**：新增 `ChatStatsWorkspace.tsx` 数据洞察工作台与 `syntheticStatsDemo.ts` 合成演示夹具，并接入 `App.tsx` 主导航 `数据洞察`。

## 不在范围内

- 个人/双人年度报告生成与 `file://` HTML 报告分享导出（由后续 `add-annual-report` 切片负责）；
- 外部 LLM API 或本地大模型对话分析（由 `add-ai-analysis` 负责）。
