# exporter 增量规范：add-ai-corpus

## ADDED Requirements

### Requirement: 纯离线 AI 语料切窗、连发合并与三格式导出
`crates/core-export` MUST 提供纯离线 AI 语料导出引擎 `export_accounts_ai_corpus`，在不引入网络依赖、不复制二进制媒体且不修改工作区或微信源目录的前提下，按 `session_gap_secs` 切分对话窗口、按 `burst_merge_secs` 合并同一发言人连续短消息、按配置过滤系统通知与纯媒体占位消息，并经 `write_bytes_atomic` 输出以下三种离线格式之一及 `manifest.json`：`chatml_jsonl`（每行含 `messages` 数组）、`sharegpt_jsonl`（每行含 `conversations` 数组）与 `prompt_bundle`（含按约 6,000 Token 分块的 `prompts/<safe_acc>/<safe_session>_partNN.md`），同时严格校验 `output_dir` 不与受保护目录重叠并支持协作式取消。

#### Scenario: 切窗合并连发消息并导出 ChatML、ShareGPT 与 Prompt 包
- **WHEN** 导出包含 40 秒内同一人连发 3 句、间隔 45 分钟后的新对话以及系统通知消息的会话至 `ChatMlJsonl`、`ShareGptJsonl` 与 `PromptBundle`
- **THEN** 连发消息被合并为单一轮次且间隔超限对话拆为独立窗口，系统通知被过滤，三类格式均生成合法可读的 JSONL/Markdown 文件与 `manifest.json`，重叠受保护目录请求被 `ExportError::PathOverlap` 拦截

### Requirement: AI 语料 CLI、桌面端守卫 IPC 与工作台接入
`crates/cli` MUST 提供 `ai-corpus` 子命令支持工作区账号、`--format chatml|sharegpt|prompt`、`--preview` 与 `--demo` 模式；`src-tauri` MUST 注册受 `ViewerState` 只读守卫与 `ExportState` 防重入锁保护的 `preview_ai_corpus` 和 `run_ai_corpus_export` `spawn_blocking` 命令并推送 `"export:progress"` 事件；前端 `ExportWorkspace.tsx` MUST 开放「AI 语料」Tab 以配置切窗/合并/脱敏参数、查看脱敏预览与 Token 估算并执行导出（非桌面环境仅使用 `wxid_synthetic_*` 合成演示样本）。

#### Scenario: 通过 CLI、桌面端守卫 IPC 与 ExportWorkspace 预览并导出 AI 语料
- **WHEN** 运行 `chatfolio-cli ai-corpus --demo --format chatml --out <dir>`、调用桌面端 `preview_ai_corpus`/`run_ai_corpus_export`（含写守卫与重入互斥测试）或在 `ExportWorkspace` 切换「AI 语料」Tab 预览并导出
- **THEN** CLI 与桌面端正确输出脱敏语料并执行并发拦截与路径校验，前端实时展示脱敏计数、Token 估算与样本窗口且在非桌面模式仅使用 `wxid_synthetic_*` 数据
