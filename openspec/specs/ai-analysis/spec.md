# ai-analysis Specification

## Purpose

定义 `ChatFolio` 桌面宿主层（`src-tauri`）默认关闭的 AI 对话分析与安全出网边界：核心数据层（`crates/core-*`）保持严格零联网；仅桌面宿主可在用户显式开启并通过两阶段隐私脱敏预览确认（`preview_hash`）后，向本机 Ollama / LM Studio 或自备 HTTPS BYOK 接口发送脱敏后的对话文本，同时将 API Key 独立加密保存在 Windows DPAPI 文件中。

## Requirements

### Requirement: 默认关闭的桌面宿主 AI 分析开关、端点安全校验与 DPAPI 凭据隔离
`src-tauri` MUST 将 AI 对话分析默认设为关闭（`ai-analysis.json` 中 `enabled: false`），在未显式启用前任何连通测试与分析调用 MUST 返回 `AI_ANALYSIS_DISABLED` 且不发起网络请求；端点校验 `validate_ai_base_url` MUST 仅允许 `http`/`https`、拒绝内嵌用户名密码，并在非回环主机（非 `127.0.0.1` / `localhost` / `::1`）强制要求 `https`；BYOK API Key MUST 独立经 `Windows DPAPI` 加密存放在 `<workspace_dir>/ai-api-key.dpapi`，配置回传与错误日志 MUST 仅输出 8 位 SHA-256 指纹且绝不回显明文或写入 `ai-analysis.json`。

#### Scenario: 拦截默认关闭状态、非 HTTPS 远端地址与验证 DPAPI 密钥脱敏存储
- **WHEN** 在 `enabled = false` 时调用 `test_ai_connection` 或 `run_ai_analysis`，或配置非回环 `http://example.com/v1` 与内嵌凭据 URL，或保存/读取包含 BYOK API Key 的配置
- **THEN** 未启用状态立即返回 `AI_ANALYSIS_DISABLED` 且零网络发出；非回环 HTTP 与带凭据 URL 被 `INVALID_ARGUMENT` 拒绝；API Key 仅落盘于 DPAPI 密文且 `ai-analysis.json` 与 `AiAnalysisConfigDto` 不包含明文密钥

### Requirement: 发送前强制脱敏预览确认与多任务对话分析引擎
`src-tauri` MUST 提供基于 `ViewerState` 只读守卫的零网络预览命令 `prepare_ai_analysis_preview`，复用 `core-export` 脱敏管道按 `max_context_tokens` 预算裁剪对话窗口并生成携带 `preview_hash` 的待发载荷预览；`run_ai_analysis` MUST 校验用户提交的 `confirmed_preview_hash` 与服务端最近一次预览精确匹配（不匹配返回 `AI_PREVIEW_REQUIRED`），在单飞互斥锁（`AI_ANALYSIS_BUSY`）与协作式取消（`cancel_ai_analysis`）保护下向配置端点发送脱敏对话内容完成默认全面分析（覆盖关系、话题、待办与情绪全维度），以及按需自定义组合关系摘要、话题聚类、待办提取、情绪趋势或自定义问答任务，并对 HTTP 异常响应严格脱敏。

#### Scenario: 强制拦截未确认发送并用本地 Mock OpenAI 验证仅发出脱敏文本
- **WHEN** 未经 `prepare_ai_analysis_preview` 或传入过期 `confirmed_preview_hash` 调用 `run_ai_analysis`，随后完成预览确认并在本地回环 Mock OpenAI 服务端（含 `/v1/models` 与 `/v1/chat/completions`）执行分析及写锁/取消测试
- **THEN** 未确认请求被 `AI_PREVIEW_REQUIRED` 拒绝，写锁活跃时预览返回 `ACCOUNT_BUSY`；通过确认后 Mock 服务端仅接收到已完成手机号/邮箱/`wxid` 脱敏的对话文本且前端安全收到结构化分析结果

### Requirement: 前端 AI 对话分析工作台与纯离线合成演示
前端 MUST 新增 `AiAnalysisWorkspace.tsx` 并接入 `App.tsx` 主导航，默认展示禁用保护开关与本机/云端出网边界提示，支持 Ollama、LM Studio 与 OpenAI 兼容 BYOK 端点配置、连通测试、默认「全面分析」与「自定义」子菜单（含 4 项维度自由勾选与自定义问答）、默认「保留昵称与链接」隐私脱敏预设与「自定义」脱敏规则及自定义关键词配置，以及不可跳过的两阶段“脱敏预览勾选确认 -> 确认发送与中止”；在 `!isDesktopHost()` 浏览器预览模式下 MUST 通过 `syntheticAiAnalysisDemo.ts` 仅基于 `wxid_synthetic_*` 样本零网络模拟完整流程，且结果展示严禁使用 `dangerouslySetInnerHTML`。

#### Scenario: 在浏览器合成模式与桌面模式下完成两阶段 AI 对话分析流程
- **WHEN** 在 `AiAnalysisWorkspace` 中启用开关、配置 Ollama 或 BYOK 端点、选择分析任务并依次执行“生成脱敏预览”和勾选确认后的“确认发送”
- **THEN** 未勾选确认前发送按钮保持禁用且不触发请求；预览区清晰展示脱敏命中计数、估算 Token 与待发样本正文，确认后安全以纯文本/结构化卡片展示分析结果且浏览器预览模式仅使用 `wxid_synthetic_*` 数据
