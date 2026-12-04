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
`src-tauri` MUST 提供基于 `ViewerState` 只读守卫的零网络预览命令 `prepare_ai_analysis_preview`，复用 `core-export` 脱敏管道（默认开启 `filter_non_chat_sessions`，在未手选会话时自动过滤折叠群、服务号/订阅号与零本人发言广告群，并按 `max_context_tokens` 预算裁剪对话窗口）生成 `preview_hash`；`run_ai_analysis` MUST 校验 `confirmed_preview_hash` 精确匹配（不匹配返回 `AI_PREVIEW_REQUIRED`），在单飞互斥锁与协作式取消保护下执行默认全面分析与自定义多维度或自定义问答任务，并对 HTTP 异常响应严格脱敏。

#### Scenario: 强制拦截未确认发送并用本地 Mock OpenAI 验证仅发出脱敏文本
- **WHEN** 未经 `prepare_ai_analysis_preview` 或传入过期 `confirmed_preview_hash` 调用 `run_ai_analysis`，随后完成预览确认并在本地回环 Mock OpenAI 服务端（含 `/v1/models` 与 `/v1/chat/completions`）执行分析及写锁/取消测试
- **THEN** 未确认请求被 `AI_PREVIEW_REQUIRED` 拒绝，写锁活跃时预览返回 `ACCOUNT_BUSY`；通过确认后 Mock 服务端仅接收到已完成手机号/邮箱/`wxid` 脱敏的对话文本且前端安全收到结构化分析结果

### Requirement: AI 分析结果安全 Markdown 渲染与离线 HTML 报告导出
`src-tauri` MUST 提供 `export_ai_analysis_html`、`save_ai_analysis_html_as` 与 `open_ai_analysis_report`，将分析结果安全渲染为经 HTML 实体转义与仅放行 `http(s)://` 链接的零脚本静态 HTML 报告并原子写入受保护目录之外；前端分析结果区 MUST 支持安全 Markdown 排版渲染（严禁使用 `dangerouslySetInnerHTML`）与原文切换，并支持分析完成后自动或手动导出离线 HTML 报告。

#### Scenario: 安全导出无脚本 HTML 报告并拦截受保护目录
- **WHEN** 导出包含 Markdown 标题/列表/表格、`<script>` 与 `javascript:` 链接的分析结果至合法导出目录及工作区受保护目录
- **THEN** 合法目录产出含语义 HTML 标签与已转义安全文本的自包含报告且不含可执行脚本，受保护目录写入被 `EXPORT_CONFLICT` 拦截

### Requirement: 前端 AI 对话分析工作台与纯离线合成演示
前端 MUST 新增 `AiAnalysisWorkspace.tsx` 并接入 `App.tsx` 常驻保活主导航（切页不卸载且不中断进行中的分析），默认展示禁用保护开关与出网边界提示，支持 Ollama / LM Studio 与 BYOK 端点配置、折叠/展开态清晰可见的连通性测试反馈、默认「全面分析」与「自定义」子菜单、默认「保留昵称与链接」隐私脱敏与自定义关键词、非聊天群过滤开关，以及一键发起分析（自动串联本地脱敏校验与分析请求，不再展示强制预览确认步骤）；`!isDesktopHost()` 模式下 MUST 通过 `syntheticAiAnalysisDemo.ts` 仅基于 `wxid_synthetic_*` 样本零网络模拟完整流程。

#### Scenario: 在浏览器合成模式与桌面模式下完成一键 AI 对话分析与切页持久化
- **WHEN** 在 `AiAnalysisWorkspace` 中启用开关、配置 Ollama 或 BYOK 端点、选择分析任务并点击「开始分析」，随后立即切换至其他功能页并在分析完成后切回
- **THEN** 未开启总开关时给出禁用提示并拦截请求；点击后自动串联本地非聊天群过滤、隐私脱敏与模型分析，切页期间任务在后台持续完成且侧边栏显示忙碌状态，切回后完整保留并渲染分析报告与离线 HTML 导出结果
