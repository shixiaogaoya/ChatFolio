# 技术设计：add-ai-analysis

## 1. 架构与安全边界

- **核心层隔离**：脱敏、切窗、连发合并与 Token 估算全部复用 `crates/core-export::build_ai_corpus_preview`（通过 `ViewerState` 只读守卫访问已解密数据库）；通用 DPAPI 密钥落盘由 `crates/core-key` 提供，均零网络依赖。
- **桌面宿主层联网边界（`src-tauri/src/ai_analysis.rs`）**：仅使用锁定在 `Cargo.lock` 内的 `reqwest`（`json` + `rustls-no-provider`）+ `rustls`（`ring`）+ `tokio`，并显式注册 `rustls::crypto::ring::default_provider()`。

## 2. 配置、端点校验与凭据存储

- **非敏感配置**：保存于 `<workspace_dir>/ai-analysis.json`（默认 `enabled: false`），字段包括 `provider`（`ollama` / `lm_studio` / `openai_compatible`）、`base_url`、`model`、`max_context_tokens`、`temperature_x100`、`timeout_secs`。
- **BYOK API Key**：独立保存于 `<workspace_dir>/ai-api-key.dpapi`，以 `chatfolio:secret:v1:ai-analysis-api-key` 为 DPAPI entropy，通过原子临时文件替换写入；向前端返回 `AiAnalysisConfigDto` 时仅暴露 `has_api_key` 与 8 位 `api_key_fingerprint`，一切 HTTP/网络错误信息均脱敏剥离 Key 明文。
- **URL 校验 `validate_ai_base_url`**：
  - 仅允许 `http` 与 `https` 协议，禁止内嵌凭据（`username` / `password`）。
  - 回环地址（`127.0.0.1`、`localhost`、`::1`）允许 `http` 与 `https`；任何非回环地址 MUST 强制 `https`（否则拦截为 `INVALID_ARGUMENT`）。
  - 非回环请求才应用 `GlobalConfig.proxy_url`，回环请求强制 `no_proxy()`。

## 3. 两阶段发送流（强制脱敏预览确认）

1. **`prepare_ai_analysis_preview`（零网络）**：在 `ViewerState` 只读守卫保护下构建 `AiCorpusPreview`，按 `max_context_tokens` 预算装配系统提示词与脱敏窗口文本（超出预算时截断并标记 `truncated = true`），计算包含端点/模型/任务/脱敏正文的 SHA-256 `preview_hash` 并缓存于 `AiAnalysisState` 后返回给前端审阅。
2. **`run_ai_analysis`**：
   - 校验 `enabled == true`（否则返回 `AI_ANALYSIS_DISABLED`）。
   - 校验入参 `confirmed_preview_hash` 与缓存一致（否则返回 `AI_PREVIEW_REQUIRED`）。
   - 若为非回环或需要鉴权的 OpenAI 兼容端点且无 API Key，返回 `AI_API_KEY_MISSING`。
   - 持单飞并发锁（并发返回 `AI_ANALYSIS_BUSY`）并通过 `tokio::select!` 响应 `cancel_ai_analysis` 中止。

## 4. 5 类分析任务与前端渲染

- 支持 `relationship_summary`（关系摘要）、`topic_clustering`（话题聚类）、`todo_extraction`（待办提取）、`sentiment_trend`（情绪趋势）与 `custom_qa`（自定义问答，需非空问题）。
- 前端 `AiAnalysisWorkspace.tsx` 严格以纯文本/受控 React 节点展示分析结果，绝不使用 `dangerouslySetInnerHTML`，非桌面环境回退到 `wxid_synthetic_*` 本地演示。
