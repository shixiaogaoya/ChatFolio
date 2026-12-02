import { getBundledModelsDevEntries } from "@/lib/modelsDevSnapshot";
import type { AiModelCatalogEntryDto, AiProviderKind } from "@/lib/tauri";

export type RecommendationSource =
  | "endpoint_metadata"
  | "remote_catalog"
  | "bundled_catalog"
  | "model_preset"
  | "provider_default";

export interface AiModelRecommendation {
  matchedLabel: string;
  source: RecommendationSource;
  modelContextWindow: number;
  recommendedContextTokens: number;
  recommendedTemperatureX100: number;
  recommendedTimeoutSecs: number;
  note: string;
}

export interface ResolveAiModelRecommendationInput {
  model: string;
  baseUrl: string;
  provider: AiProviderKind;
  probedContextWindow?: number | null;
  catalogEntries?: Record<string, AiModelCatalogEntryDto> | null;
  bundledCatalogEntries?: Record<string, AiModelCatalogEntryDto> | null;
}

const MULTI_SEGMENT_PREFIXES = [
  "accounts/fireworks/models/",
  "publishers/google/models/",
  "publishers/anthropic/models/",
  "publishers/meta/models/",
  "models/",
  "pro/",
  "free/",
];

const ROUTER_TAG_SUFFIXES = [
  ":free",
  ":beta",
  ":nitro",
  ":online",
  ":exacto",
  ":extended",
  ":thinking",
];

const QUICK_PRESET_LADDER = [
  6_000,
  8_000,
  12_000,
  16_000,
  24_000,
  32_000,
  48_000,
  64_000,
  128_000,
  200_000,
  500_000,
  1_000_000,
];

interface NormalizedModelInfo {
  norm: string;
  rawLower: string;
  hasThinkingTag: boolean;
}

function normalizeModelId(raw: string): NormalizedModelInfo {
  const rawLower = raw.trim().toLowerCase();
  let clean = rawLower;

  for (const prefix of MULTI_SEGMENT_PREFIXES) {
    if (clean.startsWith(prefix)) {
      clean = clean.slice(prefix.length);
      break;
    }
  }

  // 通用剥离聚合网关的单段组织前缀（例如 openai/、anthropic/、z-ai/、stepfun/ 等）
  const slashIdx = clean.indexOf("/");
  if (slashIdx > 0 && slashIdx < clean.length - 1) {
    clean = clean.slice(slashIdx + 1);
  }

  let hasThinkingTag = false;
  for (const suffix of ROUTER_TAG_SUFFIXES) {
    if (clean.endsWith(suffix)) {
      if (suffix === ":thinking") {
        hasThinkingTag = true;
      }
      clean = clean.slice(0, -suffix.length);
      break;
    }
  }

  return { norm: clean, rawLower, hasThinkingTag };
}

export function isLoopbackBaseUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl.trim());
    const host = parsed.hostname.toLowerCase();
    return (
      host === "localhost" ||
      host === "127.0.0.1" ||
      host === "::1" ||
      host === "[::1]" ||
      host.startsWith("127.")
    );
  } catch {
    return false;
  }
}

export function formatTokenCountShort(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) {
    return "0";
  }
  if (tokens >= 1_000_000 && tokens % 1_000_000 === 0) {
    return `${tokens / 1_000_000}M`;
  }
  if (tokens >= 1_000_000) {
    return `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  }
  if (tokens >= 1_000) {
    return `${Math.round(tokens / 1_000)}K`;
  }
  return String(Math.round(tokens));
}

function clampInt(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, Math.round(value)));
}

function roundToThousand(value: number): number {
  return Math.max(1000, Math.round(value / 1000) * 1000);
}

interface PresetMatch {
  matchedLabel: string;
  modelContextWindow: number;
  recommendedContextTokens: number;
  recommendedTemperatureX100: number;
  recommendedTimeoutSecs: number;
  note: string;
  isDefaultFallback?: boolean;
}

interface CloudModelRule {
  test: (norm: string, rawLower: string) => boolean;
  matchedLabel: string;
  modelContextWindow: number;
  recommendedContextTokens: number;
  recommendedTemperatureX100: number;
  recommendedTimeoutSecs: number;
  note: string;
}

const CLOUD_MODEL_RULES: CloudModelRule[] = [
  // --- OpenAI ---
  {
    test: (n) => n.startsWith("gpt-6"),
    matchedLabel: "OpenAI GPT-6 系列",
    modelContextWindow: 1_050_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 100,
    recommendedTimeoutSecs: 150,
    note: "支持百万级上下文的最新一代旗舰系列，推荐 64K 语料预算。",
  },
  {
    test: (n) =>
      n.startsWith("gpt-5.6") || n.startsWith("gpt-5.5") || n.startsWith("gpt-5.4"),
    matchedLabel: "OpenAI GPT-5.4 / 5.5 / 5.6",
    modelContextWindow: 1_050_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 100,
    recommendedTimeoutSecs: 150,
    note: "支持百万级上下文的高代旗舰模型，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("gpt-5"),
    matchedLabel: "OpenAI GPT-5 系列",
    modelContextWindow: 400_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 100,
    recommendedTimeoutSecs: 150,
    note: "400K 上下文模型，推荐 64K 预算与标准温度配置。",
  },
  {
    test: (n) => n.startsWith("gpt-4.5"),
    matchedLabel: "OpenAI GPT-4.5",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "128K 窗口通用语言模型，推荐 32K 预算与低温度稳定归纳。",
  },
  {
    test: (n) => n.startsWith("gpt-4.1"),
    matchedLabel: "OpenAI GPT-4.1 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "支持 1M 上下文，分析长聊天窗口推荐 64K 预算兼顾准确率与成本。",
  },
  {
    test: (n) => n.startsWith("o1-mini"),
    matchedLabel: "OpenAI o1-mini",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 100,
    recommendedTimeoutSecs: 150,
    note: "轻量推理模型，兼容接口建议保留温度 1.00 与 150s 超时。",
  },
  {
    test: (n) => /^o[134](?:$|-)/.test(n),
    matchedLabel: "OpenAI o1 / o3 / o4 推理系列",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 100,
    recommendedTimeoutSecs: 180,
    note: "200K 推理系列耗时较长，推荐 48K 预算与 180s 请求超时。",
  },
  {
    test: (n) =>
      n.startsWith("gpt-4o") ||
      n.startsWith("chatgpt-4o") ||
      n.startsWith("gpt-4-turbo"),
    matchedLabel: "OpenAI GPT-4o / Turbo",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 主力模型，32K 上下文在总结质量与费用间最均衡。",
  },
  {
    test: (n) => n.startsWith("gpt-4-32k"),
    matchedLabel: "OpenAI GPT-4 32K",
    modelContextWindow: 32_768,
    recommendedContextTokens: 16_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 上下文上限，建议控制在 16K 预算内避免超限。",
  },
  {
    test: (n) => n === "gpt-4" || n.startsWith("gpt-4-0"),
    matchedLabel: "OpenAI GPT-4 (8K)",
    modelContextWindow: 8_192,
    recommendedContextTokens: 6_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "经典 8K 窗口版本，推荐预留 6K 上下文给脱敏对话。",
  },
  {
    test: (n) => n.startsWith("gpt-3.5"),
    matchedLabel: "OpenAI GPT-3.5",
    modelContextWindow: 16_385,
    recommendedContextTokens: 8_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "16K 原生窗口上限较小，推荐控制在 8K 预算内避免报错。",
  },
  {
    test: (n) => n.startsWith("gpt-oss"),
    matchedLabel: "OpenAI gpt-oss 开源系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "128K 开源权重推理模型，推荐 32K 预算。",
  },

  // --- Anthropic Claude ---
  {
    test: (n) =>
      n.includes("claude-opus-5") ||
      n.includes("claude-sonnet-5") ||
      n.includes("claude-haiku-5") ||
      n.includes("claude-fable-5") ||
      n.includes("claude-5"),
    matchedLabel: "Claude 5 / Fable 5 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "原生百万级上下文新一代 Claude，推荐 64K 语料预算。",
  },
  {
    test: (n) =>
      n.includes("claude-opus-4-8") ||
      n.includes("claude-opus-4.8") ||
      n.includes("claude-sonnet-4-8") ||
      n.includes("claude-sonnet-4.8") ||
      n.includes("claude-4.8") ||
      n.includes("claude-opus-4-6") ||
      n.includes("claude-opus-4.6") ||
      n.includes("claude-sonnet-4-6") ||
      n.includes("claude-sonnet-4.6") ||
      n.includes("claude-4.6"),
    matchedLabel: "Claude 4.6 / 4.8 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "支持最高 1M 窗口且长对话归纳稳定，推荐 64K 语料预算。",
  },
  {
    test: (n) =>
      n.includes("claude-opus-4") ||
      n.includes("claude-sonnet-4") ||
      n.includes("claude-haiku-4") ||
      n.includes("claude-4"),
    matchedLabel: "Claude 4 / 4.5 系列",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 上下文长文本理解稳定，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("claude-"),
    matchedLabel: "Claude 3.x 系列",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 上下文长文本理解稳定，推荐 48K 语料预算。",
  },

  // --- Google Gemini & Gemma ---
  {
    test: (n) => n.startsWith("gemini-4"),
    matchedLabel: "Google Gemini 4 系列",
    modelContextWindow: 1_048_576,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "百万级上下文最新代 Gemini 4（Argon/Carbon/Hydrogen），推荐 64K 预算。",
  },
  {
    test: (n) =>
      n.startsWith("gemini-3.8") || n.startsWith("gemini-3.1") || n.startsWith("gemini-3"),
    matchedLabel: "Google Gemini 3 / 3.8 系列",
    modelContextWindow: 1_048_576,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万级上下文窗口，推荐 64K 预算高效梳理长跨度对话。",
  },
  {
    test: (n) => n.startsWith("gemini-2.5-pro"),
    matchedLabel: "Google Gemini 2.5 Pro",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "含默认思考过程的旗舰长窗口模型，建议超时设为 150s。",
  },
  {
    test: (n) => n.startsWith("gemini-2.0-flash-thinking"),
    matchedLabel: "Google Gemini 2.0 Thinking",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 150,
    note: "思维链版 Gemini，建议适度放宽超时至 150s。",
  },
  {
    test: (n) => n.startsWith("gemini-1.5-pro"),
    matchedLabel: "Google Gemini 1.5 Pro",
    modelContextWindow: 2_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "2M 超长上下文窗口，分析语料推荐 64K 预算兼顾响应速度。",
  },
  {
    test: (n) => n.startsWith("gemini-"),
    matchedLabel: "Google Gemini 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万级上下文窗口，推荐 64K 预算高效覆盖跨周多段对话。",
  },
  {
    test: (n) => n.startsWith("gemma-3") || n.startsWith("gemma3"),
    matchedLabel: "Google Gemma 3",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 开源系列，推荐 24K 上下文预算。",
  },
  {
    test: (n) => n.startsWith("gemma-2") || n.startsWith("gemma2"),
    matchedLabel: "Google Gemma 2",
    modelContextWindow: 8_192,
    recommendedContextTokens: 6_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "8K 窗口限制较紧，推荐控制在 6K 预算内。",
  },

  // --- xAI Grok ---
  {
    test: (n) => n.startsWith("grok-5"),
    matchedLabel: "xAI Grok 5 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "百万级上下文最新 Grok 系列，推荐 64K 语料预算与 150s 超时。",
  },
  {
    test: (n) => n.startsWith("grok-4"),
    matchedLabel: "xAI Grok 4 系列",
    modelContextWindow: 256_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 150,
    note: "256K 大窗口模型，推荐 64K 语料预算与 150s 超时。",
  },
  {
    test: (n) => n.startsWith("grok-3-mini"),
    matchedLabel: "xAI Grok 3 Mini",
    modelContextWindow: 131_072,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 150,
    note: "推理优化版本，建议适度调高超时至 150s。",
  },
  {
    test: (n) => n.startsWith("grok-3") || n.startsWith("grok-code"),
    matchedLabel: "xAI Grok 3 系列",
    modelContextWindow: 131_072,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "131K 上下文窗口，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("grok"),
    matchedLabel: "xAI Grok 系列",
    modelContextWindow: 131_072,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "131K 上下文兼容模型，推荐 32K 语料预算。",
  },

  // --- DeepSeek ---
  {
    test: (n) => n.includes("deepseek-r2"),
    matchedLabel: "DeepSeek R2 推理",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "新一代百万窗口深度推理模型，推荐 48K 预算与 180s 超时。",
  },
  {
    test: (n) =>
      n.includes("deepseek-v4") && (n.includes("thinking") || n.includes("reason")),
    matchedLabel: "DeepSeek V4 Thinking",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "DeepSeek V4 推理模式支持 1M 上下文，推荐 48K 预算与 180s 超时。",
  },
  {
    test: (n) => n.includes("deepseek-v4"),
    matchedLabel: "DeepSeek V4 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "1M 上下文最新旗舰 DeepSeek V4，推荐 64K 语料预算与低温度稳定归纳。",
  },
  {
    test: (n) =>
      n.includes("deepseek-reasoner") || n.includes("deepseek-r1"),
    matchedLabel: "DeepSeek R1 / Reasoner",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "深度思考模型响应时间较长，建议超时设为 180s。",
  },
  {
    test: (n) =>
      n.includes("deepseek-v3") ||
      n.includes("deepseek-chat") ||
      n.includes("deepseek-v2.5"),
    matchedLabel: "DeepSeek V3 / Chat",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 上下文性价比高，推荐 32K 语料预算与 0.30 低温度。",
  },
  {
    test: (n) => n.includes("deepseek"),
    matchedLabel: "DeepSeek 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 上下文通用版本，推荐 24K 语料预算。",
  },

  // --- 阿里通义 Qwen ---
  {
    test: (n) => n.startsWith("qwen4") || n.startsWith("qwen-4"),
    matchedLabel: "通义千问 Qwen 4 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "新一代百万级上下文 Qwen 4，推荐 64K 语料预算梳理超长跨度对话。",
  },
  {
    test: (n) =>
      (n.startsWith("qwen3.8") || n.startsWith("qwen3.5")) &&
      (n.includes("plus") || n.includes("max") || n.includes("long")),
    matchedLabel: "通义千问 Qwen 3.5 / 3.8 长窗口",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "支持最高 1M 窗口，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("qwen3.8") || n.startsWith("qwen3.5"),
    matchedLabel: "通义千问 Qwen 3.5 / 3.8",
    modelContextWindow: 262_144,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 原生上下文，推荐 48K 语料预算深度梳理对话。",
  },
  {
    test: (n) => n.startsWith("qwen-long"),
    matchedLabel: "通义千问 Qwen-Long",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "面向超长文本归档优化，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("qwq") || n.startsWith("qvq"),
    matchedLabel: "通义 QwQ 推理模型",
    modelContextWindow: 131_072,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "长思维链模型，推荐将请求超时设为 180s。",
  },
  {
    test: (n) =>
      n.startsWith("qwen3") && (n.includes("thinking") || n.includes("reason")),
    matchedLabel: "通义千问 Qwen3 Thinking",
    modelContextWindow: 131_072,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "Qwen3 思考模式响应较慢，建议超时设为 180s。",
  },
  {
    test: (n) =>
      n.startsWith("qwen3-max") ||
      n.startsWith("qwen3-plus") ||
      n.startsWith("qwen3-coder") ||
      n.startsWith("qwen3-next") ||
      n.startsWith("qwen3-235b"),
    matchedLabel: "通义千问 Qwen3 旗舰/长窗口",
    modelContextWindow: 262_144,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 级原生上下文，推荐 48K 语料预算深度梳理对话。",
  },
  {
    test: (n) =>
      n.startsWith("qwen-plus") ||
      n.startsWith("qwen-turbo") ||
      n.startsWith("qwen-flash"),
    matchedLabel: "通义千问 Qwen-Plus / Turbo",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "支持最高 1M 窗口，日常会话汇总推荐 48K 预算。",
  },
  {
    test: (n) => n.startsWith("qwen"),
    matchedLabel: "通义千问 Qwen 系列",
    modelContextWindow: 131_072,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 中文对话理解能力均衡，推荐 32K 预算与低温度输出。",
  },

  // --- 智谱 GLM ---
  {
    test: (n) =>
      n.startsWith("glm-5.3") || n.startsWith("glm-5.2") || n.startsWith("glm-5.1"),
    matchedLabel: "智谱 GLM-5.1 / 5.2 / 5.3",
    modelContextWindow: 256_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 上下文新一代 GLM，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("glm-5"),
    matchedLabel: "智谱 GLM-5",
    modelContextWindow: 200_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "新一代长上下文中文模型，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("glm-4.7") || n.startsWith("glm-4.6"),
    matchedLabel: "智谱 GLM-4.6 / 4.7",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 上下文中文模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("glm-z1"),
    matchedLabel: "智谱 GLM-Z1 推理系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "深度推理模型，推荐超时设为 180s。",
  },
  {
    test: (n) => n.startsWith("glm-4-long"),
    matchedLabel: "智谱 GLM-4-Long",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万上下文长文本专版，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("glm-") || n.startsWith("codegeex"),
    matchedLabel: "智谱 GLM-4 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 中文窗口表现稳定，推荐 32K 语料预算。",
  },

  // --- 月之暗面 Kimi / Moonshot ---
  {
    test: (n) => n.includes("kimi-k3"),
    matchedLabel: "Kimi K3 / K3.1 系列",
    modelContextWindow: 1_048_576,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "支持 1M 级长上下文的最新一代 Kimi，推荐 64K 语料预算。",
  },
  {
    test: (n) =>
      n.includes("kimi-k2-thinking") ||
      (n.includes("kimi-k2.5") && n.includes("thinking")),
    matchedLabel: "Kimi K2 Thinking",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "256K 推理版 Kimi，建议将超时设为 180s。",
  },
  {
    test: (n) => n.includes("kimi-k2.6") || n.includes("kimi-k2.5"),
    matchedLabel: "Kimi K2.5 / K2.6",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 长上下文中文模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.includes("moonshot-v1-8k"),
    matchedLabel: "Moonshot 8K",
    modelContextWindow: 8_192,
    recommendedContextTokens: 6_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "8K 窗口限制较紧，推荐预留 6K 上下文给脱敏对话。",
  },
  {
    test: (n) => n.includes("moonshot-v1-32k"),
    matchedLabel: "Moonshot 32K",
    modelContextWindow: 32_768,
    recommendedContextTokens: 20_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 窗口推荐控制在 20K 输入预算，留足回复空间。",
  },
  {
    test: (n) => n.includes("kimi") || n.includes("moonshot"),
    matchedLabel: "Kimi / Moonshot 系列",
    modelContextWindow: 131_072,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "长上下文中文对话梳理能力强，推荐 48K 预算。",
  },

  // --- 字节豆包 Doubao ---
  {
    test: (n) => n.includes("doubao-seed-2") || n.includes("doubao-2"),
    matchedLabel: "豆包 Seed 2 系列",
    modelContextWindow: 256_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "新一代 256K 大窗口模型，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.includes("doubao") && n.includes("thinking"),
    matchedLabel: "豆包 Thinking 推理版",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "深度思考模型响应时间较长，建议超时设为 180s。",
  },
  {
    test: (n) =>
      n.includes("doubao-seed") ||
      n.includes("doubao-1.6") ||
      n.includes("doubao-1-6") ||
      (n.includes("doubao") && n.includes("256k")),
    matchedLabel: "豆包 Seed / 256K 系列",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 大窗口模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.includes("doubao") && n.includes("32k"),
    matchedLabel: "豆包 32K",
    modelContextWindow: 32_768,
    recommendedContextTokens: 20_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 窗口版本，推荐控制在 20K 语料预算内。",
  },
  {
    test: (n) => n.includes("doubao") && n.includes("4k"),
    matchedLabel: "豆包 4K",
    modelContextWindow: 4_096,
    recommendedContextTokens: 3_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "4K 轻量版上限较小，推荐 3K 预算。",
  },
  {
    test: (n) => n.includes("doubao"),
    matchedLabel: "字节豆包 Doubao 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 中文语义模型，推荐 32K 预算与低温度稳健提取。",
  },

  // --- MiniMax ---
  {
    test: (n) => n.includes("minimax-m3"),
    matchedLabel: "MiniMax M3 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万上下文最新一代 MiniMax M3，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.includes("minimax-m1"),
    matchedLabel: "MiniMax-M1 推理模型",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "百万上下文开源推理模型，推荐 64K 预算与 180s 超时。",
  },
  {
    test: (n) => n.includes("minimax-text-01"),
    matchedLabel: "MiniMax-Text-01",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万长上下文模型，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.includes("minimax-m2") || n.includes("abab6.5") || n.includes("minimax"),
    matchedLabel: "MiniMax M2 / 系列",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 级长上下文模型，推荐 48K 语料预算。",
  },

  // --- 阶跃星辰 / 混元 / 文心 / 零一 / 百川 / 星火 / 小米 / 书生 ---
  {
    test: (n) => n.startsWith("step-3"),
    matchedLabel: "阶跃星辰 Step 3 系列",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 新一代推理与长文本模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("step-1-256k"),
    matchedLabel: "阶跃星辰 Step-1 256K",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 窗口模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("step-1-32k"),
    matchedLabel: "阶跃星辰 Step-1 32K",
    modelContextWindow: 32_768,
    recommendedContextTokens: 20_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 窗口推荐控制在 20K 语料预算内。",
  },
  {
    test: (n) => n.startsWith("step-1-8k"),
    matchedLabel: "阶跃星辰 Step-1 8K",
    modelContextWindow: 8_192,
    recommendedContextTokens: 6_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "8K 窗口建议控制在 6K 语料预算内。",
  },
  {
    test: (n) => n.startsWith("step-"),
    matchedLabel: "阶跃星辰 Step 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 中文模型，推荐 32K 语料预算。",
  },
  {
    test: (n) => n.startsWith("hunyuan-t1"),
    matchedLabel: "腾讯混元 T1 推理",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "深度思考模型响应较慢，建议超时设为 180s。",
  },
  {
    test: (n) => n.startsWith("hunyuan") && n.includes("256k"),
    matchedLabel: "腾讯混元 256K",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 长文本窗口，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("hunyuan"),
    matchedLabel: "腾讯混元 Hunyuan 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "中文对话表现稳健，推荐 24K 语料预算。",
  },
  {
    test: (n) => n.startsWith("ernie-x1"),
    matchedLabel: "百度文心 ERNIE-X1 推理",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "深度推理版文心模型，推荐超时设为 180s。",
  },
  {
    test: (n) => n.startsWith("ernie"),
    matchedLabel: "百度文心 ERNIE 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "中文语义理解稳定，推荐 24K 语料预算。",
  },
  {
    test: (n) => n.startsWith("yi-medium-200k"),
    matchedLabel: "零一万物 Yi-200K",
    modelContextWindow: 200_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 长上下文模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("yi-"),
    matchedLabel: "零一万物 Yi 系列",
    modelContextWindow: 32_768,
    recommendedContextTokens: 16_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "常用窗口 16K–32K，推荐控制在 16K 预算内。",
  },
  {
    test: (n) => n.startsWith("baichuan"),
    matchedLabel: "百川 Baichuan 系列",
    modelContextWindow: 32_768,
    recommendedContextTokens: 20_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 中文模型，推荐 20K 语料预算。",
  },
  {
    test: (n) => n.startsWith("spark-x1") || (n.startsWith("spark") && n.includes("x1")),
    matchedLabel: "讯飞星火 X1 推理",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "星火深度推理版本，建议超时设为 180s。",
  },
  {
    test: (n) => n.startsWith("spark"),
    matchedLabel: "讯飞星火 Spark 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "星火通用系列，推荐 24K 语料预算。",
  },
  {
    test: (n) => n.startsWith("mimo"),
    matchedLabel: "小米 MiMo 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "128K 开源/API 模型，推荐 32K 语料预算。",
  },
  {
    test: (n) => n.startsWith("internlm"),
    matchedLabel: "书生 InternLM 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "书生浦语系列，推荐 24K 语料预算。",
  },

  // --- Meta Llama / Mistral / Cohere / Perplexity / Phi / Nova / Nemotron ---
  {
    test: (n) => n.startsWith("llama-4") || n.startsWith("llama4"),
    matchedLabel: "Meta Llama 4 系列",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "超长原生上下文，推荐 64K 语料预算。",
  },
  {
    test: (n) =>
      n.startsWith("llama-3.3") ||
      n.startsWith("llama-3.2") ||
      n.startsWith("llama-3.1") ||
      n.startsWith("llama3.3") ||
      n.startsWith("llama3.2") ||
      n.startsWith("llama3.1"),
    matchedLabel: "Meta Llama 3.1 / 3.2 / 3.3",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 上下文开源系列，推荐 32K 语料预算。",
  },
  {
    test: (n) => n.startsWith("llama-3") || n.startsWith("llama3"),
    matchedLabel: "Meta Llama 3 (8K)",
    modelContextWindow: 8_192,
    recommendedContextTokens: 6_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 60,
    note: "初代 Llama 3 原生窗口 8K，推荐 6K 预算避免截断异常。",
  },
  {
    test: (n) => n.startsWith("magistral"),
    matchedLabel: "Mistral Magistral 推理",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "Mistral 推理系列，建议超时设为 180s。",
  },
  {
    test: (n) => n.startsWith("codestral") || n.startsWith("devstral"),
    matchedLabel: "Mistral Codestral / Devstral",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 长窗口版本，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("mixtral"),
    matchedLabel: "Mistral Mixtral 系列",
    modelContextWindow: 32_768,
    recommendedContextTokens: 20_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "32K 上下文系列，推荐控制在 20K 语料预算内。",
  },
  {
    test: (n) =>
      n.startsWith("mistral") ||
      n.startsWith("ministral") ||
      n.startsWith("pixtral"),
    matchedLabel: "Mistral 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 上下文兼容模型，推荐 32K 语料预算。",
  },
  {
    test: (n) => n.startsWith("command-a"),
    matchedLabel: "Cohere Command A",
    modelContextWindow: 256_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "256K 企业分析模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.startsWith("command-r"),
    matchedLabel: "Cohere Command R",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 上下文模型，推荐 32K 语料预算。",
  },
  {
    test: (n) =>
      n.startsWith("sonar-reasoning") || n.startsWith("sonar-deep-research"),
    matchedLabel: "Perplexity Sonar 推理",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 60,
    recommendedTimeoutSecs: 180,
    note: "推理增强版 Sonar，推荐 180s 请求超时。",
  },
  {
    test: (n) => n.startsWith("sonar"),
    matchedLabel: "Perplexity Sonar 系列",
    modelContextWindow: 200_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "200K 上下文模型，推荐 32K 语料预算。",
  },
  {
    test: (n) => n.startsWith("phi-4") || n.startsWith("phi4"),
    matchedLabel: "Microsoft Phi-4",
    modelContextWindow: 16_384,
    recommendedContextTokens: 12_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "16K 原生上下文窗口，推荐控制在 12K 语料预算内。",
  },
  {
    test: (n) => n.startsWith("phi-3") || n.startsWith("phi3"),
    matchedLabel: "Microsoft Phi-3 / 3.5",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "128K 轻量模型，推荐 24K 语料预算。",
  },
  {
    test: (n) => n.startsWith("nova-premier"),
    matchedLabel: "Amazon Nova Premier",
    modelContextWindow: 1_000_000,
    recommendedContextTokens: 64_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "百万级上下文版本，推荐 64K 语料预算。",
  },
  {
    test: (n) => n.startsWith("nova-"),
    matchedLabel: "Amazon Nova 系列",
    modelContextWindow: 300_000,
    recommendedContextTokens: 48_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "300K 上下文模型，推荐 48K 语料预算。",
  },
  {
    test: (n) => n.includes("nemotron"),
    matchedLabel: "NVIDIA Nemotron 系列",
    modelContextWindow: 128_000,
    recommendedContextTokens: 32_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 120,
    note: "128K 推理/指令模型，推荐 32K 语料预算。",
  },
];

function matchLocalModelPreset(info: NormalizedModelInfo): PresetMatch {
  const { norm, hasThinkingTag } = info;
  const isReasoning =
    hasThinkingTag ||
    norm.includes("r1") ||
    norm.includes("qwq") ||
    norm.includes("glm-z1") ||
    norm.includes("thinking") ||
    norm.includes("reasoner");
  const isLargeLocal = /(?:^|[:\-_/])(?:14b|20b|24b|27b|30b|32b|70b|72b|120b)\b/.test(
    norm,
  );

  if (norm === "qwen2.5:7b" || norm.startsWith("qwen2.5:7b")) {
    return {
      matchedLabel: "Qwen2.5 7B（本机）",
      modelContextWindow: 32_768,
      recommendedContextTokens: 12_000,
      recommendedTemperatureX100: 30,
      recommendedTimeoutSecs: 90,
      note: "本机 7B 推荐控制在 12K 上下文以内，兼顾推理速度与显存占用。",
    };
  }
  if (isReasoning) {
    return {
      matchedLabel: "本机推理模型",
      modelContextWindow: 32_768,
      recommendedContextTokens: 16_000,
      recommendedTemperatureX100: 60,
      recommendedTimeoutSecs: 180,
      note: "推理模型思维链耗时较长，已适当调高温度与请求超时。",
    };
  }
  if (isLargeLocal) {
    return {
      matchedLabel: "本机中大型模型",
      modelContextWindow: 32_768,
      recommendedContextTokens: 16_000,
      recommendedTemperatureX100: 30,
      recommendedTimeoutSecs: 150,
      note: "本机 14B+ 参数模型单轮处理较慢，建议适度放宽超时至 150s。",
    };
  }
  if (
    norm.startsWith("qwen3") ||
    norm.startsWith("llama3.3") ||
    norm.startsWith("llama3.2") ||
    norm.startsWith("llama-3.2") ||
    norm.startsWith("llama3.1") ||
    norm.startsWith("gemma3") ||
    norm.startsWith("gemma-3") ||
    norm.startsWith("gpt-oss")
  ) {
    return {
      matchedLabel: "本机新版长上下文模型",
      modelContextWindow: 128_000,
      recommendedContextTokens: 16_000,
      recommendedTemperatureX100: 30,
      recommendedTimeoutSecs: 120,
      note: "原生支持 128K 上下文，本机运行推荐取 16K 语料预算以平衡显存。",
    };
  }
  if (norm.startsWith("phi4") || norm.startsWith("phi-4")) {
    return {
      matchedLabel: "Phi-4（本机）",
      modelContextWindow: 16_384,
      recommendedContextTokens: 12_000,
      recommendedTemperatureX100: 30,
      recommendedTimeoutSecs: 90,
      note: "16K 窗口轻量模型，本机推荐 12K 语料预算。",
    };
  }
  if (norm.startsWith("gemma2") || norm.startsWith("gemma-2")) {
    return {
      matchedLabel: "Gemma 2（本机）",
      modelContextWindow: 8_192,
      recommendedContextTokens: 6_000,
      recommendedTemperatureX100: 30,
      recommendedTimeoutSecs: 60,
      note: "8K 上下文窗口较小，推荐控制在 6K 预算内。",
    };
  }
  return {
    matchedLabel: "本机默认模型",
    modelContextWindow: 32_768,
    recommendedContextTokens: 12_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "本机回环服务默认推荐 12K 上下文预算与低温度稳定输出。",
    isDefaultFallback: true,
  };
}

function inferWindowFromModelSuffix(info: NormalizedModelInfo): PresetMatch | null {
  const { norm, hasThinkingTag } = info;
  const isThinking =
    hasThinkingTag ||
    norm.includes("thinking") ||
    norm.includes("reasoner") ||
    /(?:^|[-_:])r1(?:$|[-_:])/.test(norm);

  const match = norm.match(/(?:^|[-_:/])(\d+)(m|k)(?:$|[-_:/])/);
  if (!match) {
    if (!isThinking) {
      return null;
    }
    return {
      matchedLabel: "通用推理模型（按名称识别）",
      modelContextWindow: 128_000,
      recommendedContextTokens: 32_000,
      recommendedTemperatureX100: 60,
      recommendedTimeoutSecs: 180,
      note: "模型名称含推理标识，推荐 32K 语料预算与 180s 超时。",
    };
  }

  const num = Number(match[1]);
  const unit = match[2];
  const windowTokens = unit === "m" ? num * 1_000_000 : num * 1_000;
  if (!Number.isFinite(windowTokens) || windowTokens < 2_048 || windowTokens > 10_000_000) {
    return null;
  }
  const recTokens = clampInt(
    Math.min(roundToThousand(windowTokens * 0.35), 64_000, Math.floor(windowTokens * 0.75)),
    2_000,
    1_000_000,
  );
  return {
    matchedLabel: `模型标识 (${formatTokenCountShort(windowTokens)} 窗口)`,
    modelContextWindow: windowTokens,
    recommendedContextTokens: recTokens,
    recommendedTemperatureX100: isThinking ? 60 : 30,
    recommendedTimeoutSecs: isThinking ? 180 : windowTokens >= 200_000 ? 120 : 90,
    note: `根据模型名后缀识别参考窗口 ${formatTokenCountShort(windowTokens)} Tokens，已计算安全分析预算。`,
  };
}

function matchCloudModelPreset(info: NormalizedModelInfo): PresetMatch {
  for (const rule of CLOUD_MODEL_RULES) {
    if (rule.test(info.norm, info.rawLower)) {
      if (info.hasThinkingTag) {
        return {
          matchedLabel: `${rule.matchedLabel}（Thinking）`,
          modelContextWindow: rule.modelContextWindow,
          recommendedContextTokens: rule.recommendedContextTokens,
          recommendedTemperatureX100: Math.max(rule.recommendedTemperatureX100, 60),
          recommendedTimeoutSecs: Math.max(rule.recommendedTimeoutSecs, 180),
          note: `${rule.note} 已按思考模式放宽超时至 180s。`,
        };
      }
      return {
        matchedLabel: rule.matchedLabel,
        modelContextWindow: rule.modelContextWindow,
        recommendedContextTokens: rule.recommendedContextTokens,
        recommendedTemperatureX100: rule.recommendedTemperatureX100,
        recommendedTimeoutSecs: rule.recommendedTimeoutSecs,
        note: rule.note,
      };
    }
  }

  const inferred = inferWindowFromModelSuffix(info);
  if (inferred) {
    return inferred;
  }

  return {
    matchedLabel: "远端 OpenAI 兼容通用默认",
    modelContextWindow: 128_000,
    recommendedContextTokens: 24_000,
    recommendedTemperatureX100: 30,
    recommendedTimeoutSecs: 90,
    note: "未命中特定模型预设，已按主流 128K 兼容端点给出 24K 安全参考预算。",
    isDefaultFallback: true,
  };
}

function computeRecommendedContextFromWindow(
  windowTokens: number,
  isLocal: boolean,
): number {
  if (isLocal) {
    const safeCap = Math.min(16_000, Math.floor(windowTokens * 0.6));
    return clampInt(roundToThousand(safeCap), 2_000, 32_000);
  }
  let target: number;
  if (windowTokens >= 900_000) {
    target = 64_000;
  } else if (windowTokens >= 200_000) {
    target = 48_000;
  } else if (windowTokens >= 100_000) {
    target = 32_000;
  } else if (windowTokens >= 32_000) {
    target = 20_000;
  } else if (windowTokens >= 16_000) {
    target = 10_000;
  } else {
    target = roundToThousand(windowTokens * 0.6);
  }
  return clampInt(Math.min(target, Math.floor(windowTokens * 0.75)), 1_000, 1_000_000);
}

function lookupCatalogEntry(
  info: NormalizedModelInfo,
  catalogEntries?: Record<string, AiModelCatalogEntryDto> | null,
): AiModelCatalogEntryDto | null {
  if (!catalogEntries) {
    return null;
  }
  const candidates = [info.rawLower, info.norm];
  if (info.norm.startsWith("claude-")) {
    candidates.push(
      info.norm.replace(/(\d+)\.(\d+)/g, "$1-$2"),
      info.norm.replace(/(\d+)-(\d+)/g, "$1.$2"),
    );
  }
  for (const key of candidates) {
    const found = catalogEntries[key];
    if (found && Number.isFinite(found.context_window) && found.context_window >= 2_048) {
      return found;
    }
  }
  return null;
}

function buildRecommendationFromCatalog(
  entry: AiModelCatalogEntryDto,
  info: NormalizedModelInfo,
  isLocal: boolean,
  sourceKind: "remote_catalog" | "bundled_catalog",
): AiModelRecommendation {
  const isReasoning = entry.reasoning || info.hasThinkingTag;
  const recommendedContextTokens = computeRecommendedContextFromWindow(
    entry.context_window,
    isLocal,
  );
  const recommendedTemperatureX100 = !entry.supports_temperature
    ? 100
    : isReasoning
      ? 60
      : 30;
  const recommendedTimeoutSecs = isReasoning
    ? 180
    : entry.context_window >= 400_000
      ? 150
      : entry.context_window >= 180_000
        ? 120
        : entry.context_window <= 16_385
          ? 60
          : 90;
  const catalogTitle = sourceKind === "remote_catalog" ? "在线模型库" : "内置模型库快照";
  const label = entry.name.trim() || info.norm || catalogTitle;
  const tempHint = !entry.supports_temperature
    ? "该模型固定采样温度，已锁定推荐温度 1.00。"
    : isReasoning
      ? "具备推理能力，已适当放宽请求超时。"
      : `已按${catalogTitle}窗口计算均衡语料预算。`;
  return {
    matchedLabel: label,
    source: sourceKind,
    modelContextWindow: entry.context_window,
    recommendedContextTokens,
    recommendedTemperatureX100,
    recommendedTimeoutSecs,
    note: `已从${catalogTitle}匹配窗口 ${formatTokenCountShort(entry.context_window)} Tokens，${tempHint}`,
  };
}

export function resolveAiModelRecommendation({
  model,
  baseUrl,
  provider,
  probedContextWindow,
  catalogEntries,
  bundledCatalogEntries,
}: ResolveAiModelRecommendationInput): AiModelRecommendation {
  const info = normalizeModelId(model);
  const isLocal = provider !== "openai_compatible" || isLoopbackBaseUrl(baseUrl);
  const preset = isLocal ? matchLocalModelPreset(info) : matchCloudModelPreset(info);
  const remoteEntry = lookupCatalogEntry(info, catalogEntries);
  const bundledMap =
    bundledCatalogEntries === undefined
      ? getBundledModelsDevEntries()
      : bundledCatalogEntries;
  const bundledEntry = remoteEntry ? null : lookupCatalogEntry(info, bundledMap);
  const catalogRec = remoteEntry
    ? buildRecommendationFromCatalog(remoteEntry, info, isLocal, "remote_catalog")
    : bundledEntry
      ? buildRecommendationFromCatalog(bundledEntry, info, isLocal, "bundled_catalog")
      : null;

  const validProbed =
    typeof probedContextWindow === "number" &&
    Number.isFinite(probedContextWindow) &&
    probedContextWindow >= 2_048
      ? Math.round(probedContextWindow)
      : null;

  if (validProbed !== null) {
    const baseRec = catalogRec && preset.isDefaultFallback ? catalogRec : preset;
    const baseLabel =
      catalogRec && preset.isDefaultFallback
        ? catalogRec.matchedLabel
        : preset.isDefaultFallback
          ? model.trim() || preset.matchedLabel
          : preset.matchedLabel;
    const diffRatio =
      Math.abs(validProbed - baseRec.modelContextWindow) /
      Math.max(1, baseRec.modelContextWindow);
    let recTokens = baseRec.recommendedContextTokens;
    if (diffRatio > 0.1 || preset.isDefaultFallback) {
      recTokens = computeRecommendedContextFromWindow(validProbed, isLocal);
    } else {
      recTokens = clampInt(
        Math.min(recTokens, Math.floor(validProbed * 0.85)),
        1000,
        1_000_000,
      );
    }
    return {
      matchedLabel: baseLabel,
      source: "endpoint_metadata",
      modelContextWindow: validProbed,
      recommendedContextTokens: recTokens,
      recommendedTemperatureX100: baseRec.recommendedTemperatureX100,
      recommendedTimeoutSecs: baseRec.recommendedTimeoutSecs,
      note: `接口实测上下文窗口 ${formatTokenCountShort(validProbed)} Tokens，已据此自动计算推荐分析预算。`,
    };
  }

  if (catalogRec && (!isLocal || preset.isDefaultFallback)) {
    return catalogRec;
  }

  return {
    matchedLabel: preset.matchedLabel,
    source: preset.isDefaultFallback ? "provider_default" : "model_preset",
    modelContextWindow: preset.modelContextWindow,
    recommendedContextTokens: preset.recommendedContextTokens,
    recommendedTemperatureX100: preset.recommendedTemperatureX100,
    recommendedTimeoutSecs: preset.recommendedTimeoutSecs,
    note: preset.note,
  };
}

export function buildContextQuickPresets(rec: AiModelRecommendation): number[] {
  const maxAllowed = Math.min(
    1_000_000,
    Math.max(12_000, Math.floor(rec.modelContextWindow * 0.85)),
  );
  const candidates = new Set<number>([rec.recommendedContextTokens]);
  for (const step of QUICK_PRESET_LADDER) {
    if (step <= maxAllowed) {
      candidates.add(step);
    }
  }
  const sorted = Array.from(candidates).sort((a, b) => a - b);
  if (sorted.length <= 5) {
    return sorted;
  }
  const picked = new Set<number>([
    sorted[0],
    rec.recommendedContextTokens,
    sorted[sorted.length - 1],
  ]);
  for (const val of [12_000, 32_000, 48_000, 64_000, 128_000]) {
    if (picked.size >= 5) break;
    if (sorted.includes(val)) {
      picked.add(val);
    }
  }
  for (const val of sorted) {
    if (picked.size >= 5) break;
    picked.add(val);
  }
  return Array.from(picked).sort((a, b) => a - b);
}
