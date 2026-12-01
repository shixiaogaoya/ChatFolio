# analytics 增量规范：add-ai-corpus

## ADDED Requirements

### Requirement: 可配置隐私脱敏管道、离线预览与 Token 估算
`crates/core-export` MUST 提供可配置隐私脱敏管道 `redact_text_with_config` 与离线预览入口 `build_ai_corpus_preview`，支持按配置开关脱敏 11 位手机号（`[手机号]`）、邮箱（`[邮箱]`）、18 位身份证号（`[身份证号]`）、16–19 位银行卡号（`[银行卡/账号]`）、`wxid_*` 标识符（`[微信号]`）、HTTP(S) 链接（`[链接]`）、参与者昵称匿名化与自定义敏感词（`[已脱敏]`），输出精确分类命中计数 `PrivacyRedactionStats` 与纯整型计算的 `estimate_token_count` 估算结果，并彻底拦截残留 XML 与 `aeskey` 字段。

#### Scenario: 对包含多类敏感标识符和自定义词的消息执行脱敏预览与 Token 估算
- **WHEN** 调用 `build_ai_corpus_preview` 处理同时包含手机号、邮箱、18 位身份证号、16 位银行卡号、`wxid_*` 账号、URL、自定义关键词与 `aeskey` 的消息样本
- **THEN** 返回的窗口文本与导出产物均已完成对应占位替换，不包含任何上述敏感原文或 `aeskey`，且 `redaction_stats` 准确统计各类脱敏次数并给出 `estimated_tokens > 0`
