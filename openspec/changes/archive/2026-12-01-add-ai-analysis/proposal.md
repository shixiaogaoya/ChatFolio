# 提案：add-ai-analysis

## 背景与目标

用户不仅希望离线导出微调语料，还期望在桌面端直接对指定聊天窗口执行**关系摘要、话题聚类、待办提取、情绪趋势与自定义问答**分析。

为坚守 ChatFolio 的零联网核心与隐私底线，本切片在 `src-tauri` 桌面宿主层实现**默认关闭、显式开启、强制发送前脱敏预览确认**的对话分析工作台：
- 仅 `src-tauri` 允许在用户显式启用后调用本机推理服务（Ollama / LM Studio）或用户自备 BYOK 云端 OpenAI 兼容接口；`crates/core-*` 核心库保持绝对零网络依赖。
- 非回环远端端点强制 HTTPS；BYOK API Key 经 `Windows DPAPI` 独立加密保存，严禁落入明文配置文件或回传前端。
- 发送前 MUST 先在本地完成隐私脱敏并向用户展示完整脱敏内容、脱敏计数与 Token 估算，取得 `preview_hash` 确认后方可发出请求。

## 变更范围

- **工程红线说明同步**：更新 `AGENTS.md`、`SECURITY.md` 与 `README.md`，明确 `src-tauri` 桌面宿主层允许显式开启且经强制脱敏预览确认的本机/BYOK AI 分析请求，同时保持 `crates/core-*` 严格零联网。
- **`crates/core-key`**：新增通用只读/只写 `Windows DPAPI` 密钥封装与 8 位 SHA-256 指纹 helper（`save_dpapi_secret`、`load_dpapi_secret`、`remove_dpapi_secret`、`secret_fingerprint_8`），保持核心层零网络。
- **`src-tauri`**：新增 `ai_analysis.rs`，提供 `ai-analysis.json` + `ai-api-key.dpapi` 持久化、URL 安全校验、单飞运行锁与协作式取消、两阶段脱敏预览缓存（`preview_hash`）与 6 个受保护 IPC 命令。
- **前端工作台**：新增 `AiAnalysisWorkspace.tsx` 与零网络合成演示模块 `syntheticAiAnalysisDemo.ts`，并在 `App.tsx` 主导航接入「AI 对话分析」视图。

## 不在范围内

- `crates/core-*` 不新增任何 HTTP 客户端、TLS 栈或联网功能。
- 不向任何第三方服务器预置默认密钥或遥测上报。
