# 提案：add-ai-corpus

## 背景与目标

用户希望在完全不联网的前提下，将历史微信对话整理为适合大模型读取、微调或作为长上下文输入的结构化语料（JSONL / Prompt 包），同时在导出前通过可控规则彻底脱敏个人隐私标识符与敏感字段。

本切片在 `crates/core-export`、`crates/cli`、`src-tauri` 与 `ExportWorkspace` 中实现纯离线 **AI 语料导出引擎与可配置隐私脱敏管道**，严格保证 `crates/core-*` 核心层零联网、源数据只读与路径隔离。

## 变更范围

- **OpenSpec**：扩展 `exporter` 与 `analytics` 能力域规范。
- **`crates/core-export`**：新增 `ai_corpus.rs`，提供 `PrivacyRedactionConfig`、`redact_text_with_config`、`estimate_token_count`、`build_ai_corpus_preview` 与 `export_accounts_ai_corpus`（按对话间隔切窗、同人连发合并、系统与纯媒体噪声过滤，输出 `chatml.jsonl`、`sharegpt.jsonl` 与分块 Prompt Markdown 包 + `manifest.json`）。
- **`crates/cli`**：新增 `ai-corpus` 子命令（支持 `--format chatml|sharegpt|prompt`、`--preview`、`--demo` 与可配置脱敏开关）。
- **`src-tauri` & `ExportWorkspace`**：新增受 `ExportState` / `ViewerState` 守卫保护的 `preview_ai_corpus` 与 `run_ai_corpus_export` 命令；在前端 `ExportWorkspace` 新增「AI 语料」Tab 及离线脱敏预览面板（非桌面环境仅使用 `wxid_synthetic_*` 样本）。

## 不在范围内

- 桌面宿主可选联网调 Ollama / BYOK 大模型实时分析（由 M8 切片 2 `add-ai-analysis` 负责）。
