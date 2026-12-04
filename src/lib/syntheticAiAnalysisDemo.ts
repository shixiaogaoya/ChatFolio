/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的 AI 对话分析合成演示实现。
 * 严格遵循红线：全程零网络请求，仅使用 `wxid_synthetic_*` 合成样本，完整演示默认关闭、DPAPI 指纹与强制脱敏预览确认。
 */
import {
  getBundledModelsDevEntries,
  getPrimaryProviderDemoModels,
} from "@/lib/modelsDevSnapshot";
import {
  listSyntheticExportableAccounts,
  listSyntheticExportAccountSessions,
  previewSyntheticAiCorpus,
} from "@/lib/syntheticExportDemo";
import type {
  AiAnalysisConfigDto,
  AiAnalysisHtmlExportDto,
  AiAnalysisPreviewDto,
  AiAnalysisResultDto,
  AiAnalysisTaskKind,
  AiConnectionTestDto,
  AiModelCatalogDto,
  AppError,
  ExportAiAnalysisHtmlInput,
  PrepareAiAnalysisPreviewInput,
  PrivacyRedactionStats,
  RunAiAnalysisInput,
  SaveAiAnalysisConfigInput,
  TestAiConnectionInput,
} from "@/lib/tauri";

const LOCAL_PROVIDER_MODELS: Record<"ollama" | "lm_studio", string[]> = {
  ollama: [
    "qwen2.5:7b",
    "qwen2.5:14b",
    "qwen2.5:32b",
    "qwen3:8b",
    "qwen3:14b",
    "qwen3:32b",
    "deepseek-r1:8b",
    "deepseek-r1:14b",
    "deepseek-r1:32b",
    "gemma3:12b",
    "llama3.3:70b",
    "gpt-oss:20b",
  ],
  lm_studio: [
    "local-model",
    "qwen2.5-7b-instruct",
    "qwen2.5-14b-instruct",
    "qwen3-8b-instruct",
    "qwen3-14b-instruct",
    "deepseek-r1-distill-qwen-14b",
    "gemma-3-12b-it",
    "phi-4",
  ],
};

const LOCAL_MODEL_CONTEXTS: Record<string, number> = {
  "qwen2.5:7b": 32768,
  "qwen2.5:14b": 32768,
  "qwen2.5:32b": 32768,
  "qwen3:8b": 128000,
  "qwen3:14b": 128000,
  "qwen3:32b": 128000,
  "deepseek-r1:8b": 65536,
  "deepseek-r1:14b": 65536,
  "deepseek-r1:32b": 65536,
  "gemma3:12b": 128000,
  "llama3.3:70b": 128000,
  "gpt-oss:20b": 128000,
  "local-model": 32768,
  "qwen2.5-7b-instruct": 32768,
  "qwen2.5-14b-instruct": 32768,
  "qwen3-8b-instruct": 128000,
  "qwen3-14b-instruct": 128000,
  "deepseek-r1-distill-qwen-14b": 65536,
  "gemma-3-12b-it": 128000,
  "phi-4": 16384,
};

let demoConfig: AiAnalysisConfigDto = {
  enabled: false,
  provider: "openai_compatible",
  base_url: "https://api.openai.com/v1",
  model: "gpt-5.4-mini",
  max_context_tokens: 48000,
  temperature_x100: 60,
  timeout_secs: 180,
  auto_update_model_catalog: true,
  has_api_key: false,
  api_key_fingerprint: null,
  is_local_endpoint: false,
};

const MODEL_CATALOG_TTL_SECS = 7 * 24 * 3600;

let demoCatalog: AiModelCatalogDto = {
  updated_at_unix: null,
  source: "models.dev",
  model_count: 0,
  is_stale: true,
  ttl_secs: MODEL_CATALOG_TTL_SECS,
  entries: {},
};

let cachedDemoPreview: {
  previewHash: string;
  task: AiAnalysisTaskKind;
  customQuestion: string;
  redactionStats: PrivacyRedactionStats;
  estimatedTokens: number;
} | null = null;

let demoRunning = false;
let demoCancelRequested = false;

function syntheticFingerprint8(raw: string): string {
  let acc = 0x811c_9dc5;
  for (let i = 0; i < raw.length; i += 1) {
    acc ^= raw.charCodeAt(i);
    acc = Math.imul(acc, 0x0100_0193) >>> 0;
  }
  return acc.toString(16).padStart(8, "0").slice(0, 8);
}

function validateDemoBaseUrl(raw: string): {
  normalized: string;
  host: string;
  isLocal: boolean;
} {
  let parsed: URL;
  try {
    parsed = new URL(raw.trim());
  } catch {
    throw {
      code: "INVALID_ARGUMENT",
      message: "AI 接口 Base URL 格式无效。",
      hint: "请输入完整的 http(s):// 地址，例如 http://127.0.0.1:11434/v1。",
    } satisfies AppError;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw {
      code: "INVALID_ARGUMENT",
      message: `不支持的协议 ${parsed.protocol}，仅允许 http 与 https。`,
      hint: "远端地址强制使用 https://。",
    } satisfies AppError;
  }
  if (parsed.username || parsed.password) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "AI 接口 Base URL 不允许包含内嵌用户名或密码。",
      hint: "请将 API Key 填入独立密钥框。",
    } satisfies AppError;
  }
  const hostLower = parsed.hostname.toLowerCase();
  const isLocal =
    hostLower === "localhost" ||
    hostLower === "127.0.0.1" ||
    hostLower === "::1" ||
    hostLower.startsWith("127.");
  if (!isLocal && parsed.protocol !== "https:") {
    throw {
      code: "INVALID_ARGUMENT",
      message: `非回环远端 AI 地址 ${parsed.hostname} 强制要求使用 HTTPS 协议。`,
      hint: "明文 HTTP 仅允许用于本机回环地址。",
    } satisfies AppError;
  }
  return {
    normalized: parsed.toString().replace(/\/+$/, ""),
    host: parsed.port ? `${parsed.hostname}:${parsed.port}` : parsed.hostname,
    isLocal,
  };
}

function buildDemoSystemPrompt(
  task: AiAnalysisTaskKind,
  customQuestion?: string | null,
): string {
  const base =
    "你是严谨、客观的中文微信聊天记录分析助手。所有消息已做隐私脱敏，请仅基于给定对话内容回答，不得编造未出现的事实，用清晰的中文分点呈现。";
  switch (task) {
    case "comprehensive_analysis":
      return `${base}\n任务：请全面分析这段对话，依次输出关系摘要、话题聚类、待办提取与情绪趋势四个部分。`;
    case "relationship_summary":
      return `${base}\n任务：梳理双方关系定位、沟通风格、核心互动阶段与彼此关注焦点。`;
    case "topic_clustering":
      return `${base}\n任务：按主题聚类提取这段对话中反复讨论的主要话题、时间脉络与关键结论。`;
    case "todo_extraction":
      return `${base}\n任务：提取对话中明确提到的待办事项、约定时间、责任人及尚未闭环的跟进项；若无明确待办请如实说明。`;
    case "sentiment_trend":
      return `${base}\n任务：分析对话整体情绪基调、语气变化阶段与关键转折点，给出客观观察。`;
    case "custom_qa": {
      const q = customQuestion?.trim() ?? "";
      if (!q) {
        throw {
          code: "INVALID_ARGUMENT",
          message: "选择「自定义问答」时请填写具体问题。",
          hint: "请输入具体问题后再生成脱敏预览。",
        } satisfies AppError;
      }
      return `${base}\n任务：请围绕用户问题准确作答：\n${q}`;
    }
  }
}

export async function getSyntheticAiAnalysisConfig(): Promise<AiAnalysisConfigDto> {
  return { ...demoConfig };
}

export async function saveSyntheticAiAnalysisConfig(
  input: SaveAiAnalysisConfigInput,
): Promise<AiAnalysisConfigDto> {
  const { normalized, isLocal } = validateDemoBaseUrl(input.base_url);
  if (!input.model.trim()) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "模型名称不能为空。",
      hint: "请填写有效模型标识。",
    } satisfies AppError;
  }
  let hasApiKey = demoConfig.has_api_key;
  let fingerprint = demoConfig.api_key_fingerprint;
  if (input.clear_api_key) {
    hasApiKey = false;
    fingerprint = null;
  } else if (input.new_api_key?.trim()) {
    hasApiKey = true;
    fingerprint = syntheticFingerprint8(input.new_api_key.trim());
  }

  demoConfig = {
    enabled: input.enabled,
    provider: input.provider,
    base_url: normalized,
    model: input.model.trim(),
    max_context_tokens: Math.max(1000, Math.min(1_000_000, input.max_context_tokens)),
    temperature_x100: Math.max(0, Math.min(200, input.temperature_x100)),
    timeout_secs: Math.max(5, Math.min(600, input.timeout_secs)),
    auto_update_model_catalog:
      input.auto_update_model_catalog ?? demoConfig.auto_update_model_catalog,
    has_api_key: hasApiKey,
    api_key_fingerprint: fingerprint,
    is_local_endpoint: isLocal,
  };
  cachedDemoPreview = null;
  return { ...demoConfig };
}

export async function getSyntheticAiModelCatalog(): Promise<AiModelCatalogDto> {
  const now = Math.floor(Date.now() / 1000);
  const isStale =
    demoCatalog.model_count === 0 ||
    demoCatalog.updated_at_unix === null ||
    now - demoCatalog.updated_at_unix >= MODEL_CATALOG_TTL_SECS;
  return {
    ...demoCatalog,
    is_stale: isStale,
    entries: { ...demoCatalog.entries },
  };
}

export async function refreshSyntheticAiModelCatalog(
  force = false,
): Promise<AiModelCatalogDto> {
  if (!demoConfig.enabled) {
    throw {
      code: "AI_ANALYSIS_DISABLED",
      message: "AI 对话分析功能默认关闭，当前禁止联网同步模型参数库。",
      hint: "如需更新在线模型库，请先在顶部开启「启用 AI 对话分析」开关。",
    } satisfies AppError;
  }
  const current = await getSyntheticAiModelCatalog();
  if (!force && (!demoConfig.auto_update_model_catalog || !current.is_stale)) {
    return current;
  }
  await new Promise((r) => setTimeout(r, 100));
  const entries = getBundledModelsDevEntries();
  demoCatalog = {
    updated_at_unix: Math.floor(Date.now() / 1000),
    source: "models.dev",
    model_count: Object.keys(entries).length,
    is_stale: false,
    ttl_secs: MODEL_CATALOG_TTL_SECS,
    entries,
  };
  return {
    ...demoCatalog,
    entries: { ...demoCatalog.entries },
  };
}

export async function testSyntheticAiConnection(
  input?: TestAiConnectionInput,
): Promise<AiConnectionTestDto> {
  const effectiveEnabled = input?.enabled ?? demoConfig.enabled;
  if (!effectiveEnabled) {
    throw {
      code: "AI_ANALYSIS_DISABLED",
      message: "AI 对话分析功能默认关闭，当前禁止任何外部或本机模型网络探测。",
      hint: "如需使用，请先打开「启用 AI 对话分析」开关。",
    } satisfies AppError;
  }
  const effectiveBaseUrl = input?.base_url?.trim() || demoConfig.base_url;
  const effectiveProvider = input?.provider ?? demoConfig.provider;
  const { host, isLocal } = validateDemoBaseUrl(effectiveBaseUrl);
  await new Promise((r) => setTimeout(r, 80));

  let models: string[];
  const modelContexts: Record<string, number> = {};
  if (effectiveProvider === "openai_compatible") {
    const primaryDemo = getPrimaryProviderDemoModels(500);
    models = primaryDemo.models;
    Object.assign(modelContexts, primaryDemo.contexts);
  } else {
    models = LOCAL_PROVIDER_MODELS[effectiveProvider];
    for (const m of models) {
      if (LOCAL_MODEL_CONTEXTS[m]) {
        modelContexts[m] = LOCAL_MODEL_CONTEXTS[m];
      }
    }
  }
  return {
    reachable: true,
    endpoint_host: host,
    is_local_endpoint: isLocal,
    models,
    model_contexts: modelContexts,
    elapsed_ms: 80,
    message: `浏览器预览模式：模拟探测 ${host} 成功，返回 ${models.length} 个候选模型（零真实网络请求）。`,
  };
}

export async function prepareSyntheticAiAnalysisPreview(
  input: PrepareAiAnalysisPreviewInput,
): Promise<AiAnalysisPreviewDto> {
  const systemPrompt = buildDemoSystemPrompt(input.task, input.custom_question);
  const accounts = listSyntheticExportableAccounts();
  if (input.account_ids.length === 0 || accounts.length === 0) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "请至少选择一个已完成解密的导出账号。",
      hint: "勾选合成账号后重试。",
    } satisfies AppError;
  }
  const { host, isLocal } = validateDemoBaseUrl(demoConfig.base_url);
  const corpus = await previewSyntheticAiCorpus({
    account_ids: input.account_ids,
    session_ids: input.session_ids,
    start_timestamp: input.start_timestamp,
    end_timestamp: input.end_timestamp,
    max_preview_windows: 6,
    options: input.options,
  });

  const payloadLines = corpus.windows_preview.map((w, idx) => {
    const header = `=== 对话窗口 #${idx + 1} | ${w.session_title} | ${w.start_date} ~ ${w.end_date} (~${w.estimated_tokens} tokens) ===`;
    const body = w.turns
      .map((t) => `[${t.role}] ${t.speaker_label}: ${t.content}`)
      .join("\n");
    return `${header}\n${body}`;
  });
  const redactedPayload = payloadLines.join("\n\n");
  if (!redactedPayload.trim()) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "当前筛选条件下未产出有效对话窗口。",
      hint: "请放宽日期或会话筛选条件。",
    } satisfies AppError;
  }

  const hashSeed = `${demoConfig.base_url}|${demoConfig.model}|${input.task}|${systemPrompt}|${redactedPayload}`;
  const previewHash =
    syntheticFingerprint8(hashSeed) +
    syntheticFingerprint8(`v2:${hashSeed}`) +
    syntheticFingerprint8(`v3:${hashSeed}`) +
    syntheticFingerprint8(`v4:${hashSeed}`);

  cachedDemoPreview = {
    previewHash,
    task: input.task,
    customQuestion: input.custom_question?.trim() ?? "",
    redactionStats: corpus.redaction_stats,
    estimatedTokens: corpus.estimated_tokens + 40,
  };

  return {
    preview_hash: previewHash,
    task: input.task,
    endpoint_summary: host,
    is_local_endpoint: isLocal,
    model: demoConfig.model,
    system_prompt: systemPrompt,
    redacted_payload: redactedPayload,
    included_windows: corpus.windows_preview.length,
    total_windows: corpus.total_windows,
    truncated: corpus.windows_preview.length < corpus.total_windows,
    estimated_tokens: cachedDemoPreview.estimatedTokens,
    estimated_chars: systemPrompt.length + redactedPayload.length,
    source_message_count: corpus.total_source_messages,
    filtered_noise_count: corpus.filtered_noise_count,
    filtered_sessions_count: corpus.filtered_sessions_count ?? 0,
    merged_burst_count: corpus.merged_burst_count,
    redaction_stats: corpus.redaction_stats,
    windows_preview: corpus.windows_preview.slice(0, 3),
  };
}

export async function runSyntheticAiAnalysis(
  input: RunAiAnalysisInput,
): Promise<AiAnalysisResultDto> {
  if (!demoConfig.enabled) {
    throw {
      code: "AI_ANALYSIS_DISABLED",
      message: "AI 对话分析功能默认关闭，禁止向外发送任何聊天上下文。",
      hint: "请先在顶部开启「启用 AI 对话分析」开关。",
    } satisfies AppError;
  }
  if (
    !cachedDemoPreview ||
    cachedDemoPreview.previewHash !== input.confirmed_preview_hash.trim()
  ) {
    throw {
      code: "AI_PREVIEW_REQUIRED",
      message: "发送前必须先生成脱敏预览并确认一致的 preview_hash。",
      hint: "请重新生成脱敏预览并勾选确认后发送。",
    } satisfies AppError;
  }
  const { host, isLocal } = validateDemoBaseUrl(demoConfig.base_url);
  if (!isLocal && !demoConfig.has_api_key) {
    throw {
      code: "AI_API_KEY_MISSING",
      message: "远端 HTTPS 端点尚未配置 API Key。",
      hint: "请填入 API Key 并保存后重试。",
    } satisfies AppError;
  }
  if (demoRunning) {
    throw {
      code: "AI_ANALYSIS_BUSY",
      message: "当前已有 AI 分析任务运行中。",
      hint: "请等待完成或先中止。",
    } satisfies AppError;
  }

  demoRunning = true;
  demoCancelRequested = false;
  try {
    for (let step = 0; step < 6; step += 1) {
      await new Promise((r) => setTimeout(r, 100));
      if (demoCancelRequested) {
        throw {
          code: "AI_ANALYSIS_CANCELLED",
          message: "AI 对话分析请求已被用户取消。",
          hint: "可重新发起分析。",
        } satisfies AppError;
      }
    }

    const sessions = listSyntheticExportAccountSessions("wxid_synthetic_demo_01");
    const sampleTitle = sessions[0]?.title ?? "合成联系人会话";
    const taskAnswer: Record<AiAnalysisTaskKind, string> = {
      comprehensive_analysis: [
        `## 全面分析 · ${sampleTitle}`,
        "",
        "> 仅基于本地隐私脱敏后的合成对话窗口生成，未外泄原始手机号、邮箱或 `wxid`。",
        "",
        "### 1. 关系摘要",
        "- 双方为**高频项目协作搭档**，沟通直白、信息同步及时，关键节点会短连发补充背景。",
        "",
        "### 2. 话题聚类",
        "| 主题 | 关注焦点 | 隐私核验 |",
        "| --- | --- | --- |",
        "| 方案同步 | 文档确认与次日评审排期 | 保留 https://example.invalid/notes 链接 |",
        "| 联系渠道 | 备用联系方式备忘 | `[微信号]`、`[邮箱]`、`[手机号]` 已替换 |",
        "",
        "### 3. 待办提取",
        "1. **明日上午 10:00**：确认并评审最新离线方案文档。",
        "2. 核对脱敏预览输出并完成本地档案保存。",
        "",
        "### 4. 情绪趋势",
        "- 整体语气平稳务实、协作配合度高，结尾呈现明确共识与积极推进状态。",
      ].join("\n"),
      relationship_summary: [
        `## 关系摘要 · ${sampleTitle}`,
        "",
        "1. **关系定位**：偏向高频工作与项目协作搭档，信息同步节奏紧凑。",
        "2. **互动风格**：提问直白、响应及时，重要事项通过短连发消息补充细节。",
        "3. **隐私边界**：发送样本中的手机号、邮箱与微信号均已替换为标准占位符。",
      ].join("\n"),
      topic_clustering: [
        "## 话题聚类",
        "",
        "- **方案文档确认（占比高）**：对齐次日会议时间与离线技术方案归档。",
        "- **联系渠道核验**：仅出现脱敏占位符 `[微信号]`、`[邮箱]` 与 `[手机号]`。",
      ].join("\n"),
      todo_extraction: [
        "## 待办提取",
        "",
        "- **明日上午 10:00**：确认并评审最新离线方案文档。",
        "- 核对脱敏预览输出并完成本地档案保存。",
      ].join("\n"),
      sentiment_trend: [
        "## 情绪趋势",
        "",
        "整体对话情绪平稳务实、协作配合度高；前期以问题确认与细节补充为主，结尾呈现明确共识与积极推进状态。",
      ].join("\n"),
      custom_qa: [
        "## 自定义问答结果",
        "",
        `> 提问：${cachedDemoPreview.customQuestion}`,
        "",
        "基于脱敏样本窗口显示，核心协作焦点为方案文档同步与会议安排，过程中无未脱敏原始联系方式外泄。",
      ].join("\n"),
    };

    const promptTokens = cachedDemoPreview.estimatedTokens;
    const completionTokens = 128;
    return {
      preview_hash: cachedDemoPreview.previewHash,
      task: cachedDemoPreview.task,
      provider: demoConfig.provider,
      model: demoConfig.model,
      endpoint_host: host,
      is_local_endpoint: isLocal,
      content: taskAnswer[cachedDemoPreview.task],
      prompt_tokens: promptTokens,
      completion_tokens: completionTokens,
      total_tokens: promptTokens + completionTokens,
      elapsed_ms: 180,
      redaction_stats: cachedDemoPreview.redactionStats,
    };
  } finally {
    demoRunning = false;
    demoCancelRequested = false;
  }
}

export function cancelSyntheticAiAnalysis(): boolean {
  if (!demoRunning) {
    return false;
  }
  demoCancelRequested = true;
  return true;
}

function escapeDemoHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export async function exportSyntheticAiAnalysisHtml(
  input: ExportAiAnalysisHtmlInput,
  triggerBrowserDownload = false,
): Promise<AiAnalysisHtmlExportDto> {
  const stamp = new Date().toISOString().replace(/[:T]/g, "-").slice(0, 19);
  const fileName = `ai-analysis-${stamp}.html`;
  const escapedContent = escapeDemoHtml(input.content_markdown);
  const html = `<!DOCTYPE html><html lang="zh-CN"><head><meta charset="utf-8" /><title>${escapeDemoHtml(
    input.task_label,
  )}</title><style>body{font-family:system-ui,sans-serif;max-width:860px;margin:2rem auto;padding:0 1rem;line-height:1.7;background:#f7f5f0;color:#1c1917}pre{white-space:pre-wrap;background:#fff;padding:1.25rem;border-radius:12px;border:1px solid #e5e0d5}</style></head><body><h1>ChatFolio · ${escapeDemoHtml(
    input.task_label,
  )}</h1><p>模型：${escapeDemoHtml(input.model)} · 端点：${escapeDemoHtml(
    input.endpoint_host,
  )}</p><pre>${escapedContent}</pre></body></html>`;

  if (triggerBrowserDownload && typeof document !== "undefined") {
    const blob = new Blob([html], { type: "text/html;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = fileName;
    document.body.appendChild(link);
    link.click();
    document.body.removeChild(link);
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  return {
    output_dir: "C:\\ChatFolioExports\\ai-reports",
    html_path: `C:\\ChatFolioExports\\ai-reports\\${fileName}`,
    file_name: fileName,
    byte_len: new TextEncoder().encode(html).byteLength,
  };
}
