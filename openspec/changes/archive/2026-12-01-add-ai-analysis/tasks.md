# 任务清单：add-ai-analysis

## 1. OpenSpec 规范与红线说明更新
- [x] 完成 `add-ai-analysis` 提案、设计、`specs/ai-analysis/spec.md` 与 `tasks.md` 并通过严格校验
- [x] 同步更新 `AGENTS.md`、`SECURITY.md` 与 `README.md` 中的桌面宿主层 AI 分析边界说明

## 2. 通用 DPAPI 密钥存储与桌面宿主 AI 分析服务
- [x] 在 `crates/core-key/src/{vault.rs, lib.rs}` 新增并导出通用 DPAPI 密钥读写删与 8 位指纹 helper 及单测（保持核心层零网络）
- [x] 在 `src-tauri/Cargo.toml` 绑定锁定版本 `reqwest` / `rustls` / `tokio` / `sha2` 并在 `src-tauri/src/{ai_analysis.rs, commands.rs, lib.rs}` 实现 6 个受守卫 IPC 命令及本地 Mock 服务端测试

## 3. 前端 AI 对话分析工作台
- [x] 更新 `src/lib/tauri.ts` 并新建 `src/lib/syntheticAiAnalysisDemo.ts` 实现零网络合成演示
- [x] 新建 `src/components/ai/AiAnalysisWorkspace.tsx` 并在 `src/App.tsx` 接入主导航

## 4. 全量门禁验证
- [x] 完成 OpenSpec 严格校验、红线审计、`scripts/ci` 单测、`cargo clippy`、`cargo test --workspace`、`chatfolio-cli doctor` 与 `npm run build`
- [ ] [真机手工验证] 使用真实已解密账号连接本机 Ollama/LM Studio 或 BYOK 端点验证脱敏预览确认与对话分析完整链路
