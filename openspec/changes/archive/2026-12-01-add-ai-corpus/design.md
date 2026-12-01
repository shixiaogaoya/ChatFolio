# 设计：add-ai-corpus

## 1. 对话切窗、连发合并与噪声过滤

1. **只读收集**：
   - 使用 `MediaExportOptions::none()` 分页读取已脱敏消息记录，不读取、拷贝或写入任何二进制媒体文件。
   - 按 `filter_system_noise` 过滤 `System` 消息，按 `filter_media_only` 过滤无文本、无转文字与无标题摘要的纯图片/语音/表情/视频消息，精确累计 `filtered_noise_count`。
2. **切窗与连发合并**：
   - 当相邻两条有效消息时间戳差值大于 `session_gap_secs`（默认 `1800` 秒 / 30 分钟），或当前窗口累计轮数达到 `max_turns_per_window`（默认 `40`），开启新的对话窗口。
   - 同一窗口内若连续消息来自同一发送者（`sender_id` 与 `is_self` 一致）且间隔 `<= burst_merge_secs`（默认 `120` 秒），合并为一条 `AiCorpusTurn` 并累加 `merged_count` 与 `merged_burst_count`。
   - 轮数少于 `min_turns_per_window` 的碎片窗口按策略过滤。

## 2. 可配置隐私脱敏管道与 Token 估算

- 纯 Rust 线性扫描（零外部正则引擎扩展需求）：支持独立开关手机号、邮箱、18 位身份证号、16–19 位银行卡号、`wxid_*` 标识符、HTTP(S) URL、参与者昵称匿名化（如 `[对方A]`）及自定义敏感词列表；正文中残留的 XML/`aeskey` 标记默认剥离，输出精确 `PrivacyRedactionStats`。
- `estimate_token_count` 使用纯整型公式统计估算 Token，提供无网络依赖的上下文容量参考。

## 3. 三种离线产物布局

- `chatml_jsonl`：`chatml.jsonl` + `manifest.json`
- `sharegpt_jsonl`：`sharegpt.jsonl` + `manifest.json`
- `prompt_bundle`：`README.md` + `manifest.json` + 按 ~6,000 Token 上限分块的 `prompts/<safe_acc>/<safe_session>_partNN.md`

所有写出经过 `validate_export_output_dir` 拦截重叠受保护目录并采用 `write_bytes_atomic` 落盘。
