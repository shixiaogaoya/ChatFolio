# 任务清单：add-ai-corpus

## 1. OpenSpec 规范定义
- [x] 完成 `add-ai-corpus` 的 `proposal.md`、`design.md`、`specs/exporter/spec.md`、`specs/analytics/spec.md` 与 `tasks.md` 并通过严格校验

## 2. 核心语料引擎与脱敏管道（`core-export`）
- [x] 新建 `crates/core-export/src/ai_corpus.rs` 实现可配置隐私脱敏、`estimate_token_count`、切窗、连发合并、噪声过滤与 ChatML/ShareGPT/PromptBundle 导出
- [x] 在 `crates/core-export/src/lib.rs` 导出并编写 `crates/core-export/tests/ai_corpus_tests.rs` 全场景测试

## 3. CLI、桌面端守卫 IPC 与工作台界面
- [x] 新增 `crates/cli/src/cmd_ai_corpus.rs` 注册 `ai-corpus` 子命令并在 `crates/cli/tests/cli_e2e.rs` 补充端到端测试
- [x] 在 `src-tauri/src/{export.rs, commands.rs, lib.rs}` 新增受守卫保护的 `preview_ai_corpus` 与 `run_ai_corpus_export` 命令及单测
- [x] 在 `src/lib/tauri.ts`、`src/lib/syntheticExportDemo.ts` 与 `src/components/export/ExportWorkspace.tsx` 接入「AI 语料」Tab 与脱敏预览

## 4. 全量门禁验证
- [x] 完成 OpenSpec 严格校验、红线审计、`scripts/ci` 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用真实已解密账号验证「AI 语料」脱敏预览、Token 估算与 ChatML/Prompt 包导出的真实输出内容
