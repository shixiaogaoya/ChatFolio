import rawSnapshot from "@/data/modelsDevSnapshot.json";
import type { AiModelCatalogEntryDto } from "@/lib/tauri";

type CompactSnapshotTuple = [
  name: string,
  contextWindow: number,
  maxOutput: number | null,
  reasoningBit: number,
  supportsTempBit: number,
  tier: number,
];

interface RawSnapshotFile {
  schema_version: number;
  snapshot_date: string;
  updated_at_unix: number;
  source: string;
  model_count: number;
  entries: Record<string, CompactSnapshotTuple>;
}

export interface BundledModelPickerItem {
  id: string;
  name: string;
  contextWindow: number;
  reasoning: boolean;
  tier: number;
}

const NON_CHAT_MODEL_RE =
  /(?:^|[-_/.:])(?:embedding|embed|tts|whisper|dall-e|gpt-image|imagen|veo|sora|moderation|rerank|transcribe|speech|audio|realtime|music|flux|sdxl|stable-diffusion|midjourney|wanx|kling|seedance|seedream|jimeng|cogview|cogvideo)(?:$|[-_/.:\d])/i;

const typedSnapshot = rawSnapshot as unknown as RawSnapshotFile;

export const BUNDLED_MODELS_DEV_META = {
  snapshotDate: typedSnapshot.snapshot_date,
  updatedAtUnix: typedSnapshot.updated_at_unix,
  source: typedSnapshot.source,
  modelCount: typedSnapshot.model_count,
};

let cachedEntries: Record<string, AiModelCatalogEntryDto> | null = null;
let cachedPickerList: BundledModelPickerItem[] | null = null;

export function getBundledModelsDevEntries(): Record<string, AiModelCatalogEntryDto> {
  if (cachedEntries) {
    return cachedEntries;
  }
  const out: Record<string, AiModelCatalogEntryDto> = {};
  for (const [id, tuple] of Object.entries(typedSnapshot.entries)) {
    if (!Array.isArray(tuple) || tuple.length < 6) {
      continue;
    }
    const [name, contextWindow, maxOutput, reasoningBit, supportsTempBit] = tuple;
    out[id] = {
      name: typeof name === "string" && name.trim() ? name : id,
      context_window: Number(contextWindow) || 128_000,
      max_output: typeof maxOutput === "number" && maxOutput > 0 ? maxOutput : null,
      reasoning: Number(reasoningBit) === 1,
      supports_temperature: Number(supportsTempBit) !== 0,
    };
  }
  cachedEntries = out;
  return cachedEntries;
}

export function getBundledModelsDevPickerList(): BundledModelPickerItem[] {
  if (cachedPickerList) {
    return cachedPickerList;
  }
  const list: BundledModelPickerItem[] = [];
  for (const [id, tuple] of Object.entries(typedSnapshot.entries)) {
    if (!Array.isArray(tuple) || tuple.length < 6) {
      continue;
    }
    if (NON_CHAT_MODEL_RE.test(id)) {
      continue;
    }
    const [name, contextWindow, , reasoningBit, , tier] = tuple;
    list.push({
      id,
      name: typeof name === "string" && name.trim() ? name : id,
      contextWindow: Number(contextWindow) || 128_000,
      reasoning: Number(reasoningBit) === 1,
      tier: Number(tier) || 0,
    });
  }
  list.sort((a, b) => {
    if (b.tier !== a.tier) {
      return b.tier - a.tier;
    }
    return a.id.localeCompare(b.id);
  });
  cachedPickerList = list;
  return cachedPickerList;
}

export function getPrimaryProviderDemoModels(limit = 500): {
  models: string[];
  contexts: Record<string, number>;
} {
  const picker = getBundledModelsDevPickerList();
  const primary = picker.filter((item) => item.tier >= 2).slice(0, limit);
  const models: string[] = [];
  const contexts: Record<string, number> = {};
  for (const item of primary) {
    models.push(item.id);
    contexts[item.id] = item.contextWindow;
  }
  return { models, contexts };
}
