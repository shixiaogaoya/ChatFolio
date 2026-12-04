import {
  AlertCircle,
  Bot,
  Calendar,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Code2,
  Copy,
  Download,
  ExternalLink,
  Eye,
  FileText,
  FolderOpen,
  HelpCircle,
  KeyRound,
  ListTodo,
  Loader2,
  MessageSquare,
  MessageSquareText,
  PlugZap,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Send,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Square,
  Tags,
  Trash2,
  TrendingUp,
  Users,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { SafeMarkdownView } from "@/components/ai/SafeMarkdownView";
import {
  parseCustomKeywords,
  sumRedactionHits,
} from "@/components/export/AiCorpusOptionsCard";
import {
  formatSessionDisplayTitle,
  formatSessionTime,
} from "@/components/viewer/viewerUtils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { DateInput, type DateInputHandle } from "@/components/ui/date-input";
import { Input } from "@/components/ui/input";
import { Select, type SelectOption } from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import {
  buildContextQuickPresets,
  formatTokenCountShort,
  isLoopbackBaseUrl,
  resolveAiModelRecommendation,
} from "@/lib/aiModelPresets";
import {
  BUNDLED_MODELS_DEV_META,
  getBundledModelsDevPickerList,
} from "@/lib/modelsDevSnapshot";
import {
  type AiAnalysisConfigDto,
  type AiAnalysisHtmlExportDto,
  type AiAnalysisPreviewDto,
  type AiAnalysisResultDto,
  type AiAnalysisTaskKind,
  type AiConnectionTestDto,
  type AiCorpusOptions,
  type AiModelCatalogDto,
  type AiProviderKind,
  type AppError,
  cancelAiAnalysis,
  type ExportableAccountDto,
  exportAiAnalysisHtml,
  type ExportSessionItemDto,
  getAiAnalysisConfig,
  getAiModelCatalog,
  isDesktopHost,
  listExportableAccounts,
  listExportAccountSessions,
  openAiAnalysisReport,
  parseAppError,
  prepareAiAnalysisPreview,
  type PrivacyRedactionConfig,
  refreshAiModelCatalog,
  runAiAnalysis,
  saveAiAnalysisConfig,
  saveAiAnalysisHtmlAs,
  testAiConnection,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface AiAnalysisWorkspaceProps {
  activeAccountId: string | null;
  refreshNonce?: number;
  onNavigateToWizard: () => void;
}

const PROVIDER_PRESETS: {
  id: AiProviderKind;
  label: string;
  badge: string;
  defaultUrl: string;
  defaultModel: string;
  hint: string;
}[] = [
  {
    id: "openai_compatible",
    label: "OpenAI 兼容（自备密钥）",
    badge: "默认 · HTTPS",
    defaultUrl: "https://api.openai.com/v1",
    defaultModel: "gpt-5.4-mini",
    hint: "强制 HTTPS 传输，API Key 经系统 DPAPI 独立加密保存。",
  },
  {
    id: "ollama",
    label: "Ollama（本机）",
    badge: "零出网",
    defaultUrl: "http://127.0.0.1:11434/v1",
    defaultModel: "qwen2.5:7b",
    hint: "数据仅在本机回环端口推理，不离开设备。",
  },
  {
    id: "lm_studio",
    label: "LM Studio（本机）",
    badge: "零出网",
    defaultUrl: "http://127.0.0.1:1234/v1",
    defaultModel: "local-model",
    hint: "连接本机 LM Studio Local Server（OpenAI 兼容接口）。",
  },
];

const ISO_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

interface ManualParamOverrides {
  maxTokens: boolean;
  temp: boolean;
  timeout: boolean;
}

const NO_MANUAL_OVERRIDES: ManualParamOverrides = {
  maxTokens: false,
  temp: false,
  timeout: false,
};

type CustomDimensionId =
  | "relationship_summary"
  | "topic_clustering"
  | "todo_extraction"
  | "sentiment_trend";

const CUSTOM_DIMENSION_OPTIONS: {
  id: CustomDimensionId;
  label: string;
  promptDesc: string;
  icon: typeof Users;
}[] = [
  {
    id: "relationship_summary",
    label: "关系摘要",
    promptDesc: "关系摘要（梳理双方关系定位、沟通风格、核心互动阶段与关注焦点）",
    icon: Users,
  },
  {
    id: "topic_clustering",
    label: "话题聚类",
    promptDesc: "话题聚类（按主题聚类提取反复讨论的主要话题、时间脉络与关键结论）",
    icon: Tags,
  },
  {
    id: "todo_extraction",
    label: "待办提取",
    promptDesc: "待办提取（提取明确提到的待办事项、约定时间、责任人及未闭环跟进项）",
    icon: ListTodo,
  },
  {
    id: "sentiment_trend",
    label: "情绪趋势",
    promptDesc: "情绪趋势（分析整体情绪基调、语气变化阶段与关键转折点）",
    icon: TrendingUp,
  },
];

const DEFAULT_CUSTOM_DIMENSIONS: Record<CustomDimensionId, boolean> = {
  relationship_summary: true,
  topic_clustering: true,
  todo_extraction: true,
  sentiment_trend: true,
};

const CUSTOM_QA_TEMPLATES: { label: string; question: string }[] = [
  {
    label: "共识与分歧",
    question: "双方在这段对话中达成了哪些核心共识，还存在哪些未解决的分歧？",
  },
  {
    label: "关键时间线",
    question: "请按时间顺序梳理这段对话中的关键节点、决定与转折点。",
  },
  {
    label: "费用与约定",
    question: "对话中提到了哪些金额、费用分摊、时间约定或交付要求？",
  },
  {
    label: "沟通习惯",
    question: "基于这段对话，双方各自的表达习惯、关注重点与回应节奏有什么特点？",
  },
];

type DatePresetId = "all" | "7d" | "30d" | "90d" | "ytd" | "custom";

const DATE_PRESET_OPTIONS: { id: DatePresetId; label: string }[] = [
  { id: "all", label: "全部时间" },
  { id: "7d", label: "近 7 天" },
  { id: "30d", label: "近 30 天" },
  { id: "90d", label: "近 90 天" },
  { id: "ytd", label: "今年" },
  { id: "custom", label: "自定义" },
];

const WINDOW_GAP_PRESETS: { value: number; label: string }[] = [
  { value: 900, label: "15 分钟" },
  { value: 1800, label: "30 分钟" },
  { value: 3600, label: "1 小时" },
  { value: 7200, label: "2 小时" },
];

const MIN_TURNS_PRESETS: { value: number; label: string }[] = [
  { value: 1, label: "1 轮" },
  { value: 2, label: "2 轮" },
  { value: 4, label: "4 轮" },
];

function formatLocalIsoDate(date: Date): string {
  const yyyy = date.getFullYear();
  const mm = String(date.getMonth() + 1).padStart(2, "0");
  const dd = String(date.getDate()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd}`;
}

function resolveDatePresetRange(preset: Exclude<DatePresetId, "custom">): {
  start: string;
  end: string;
} {
  if (preset === "all") {
    return { start: "", end: "" };
  }
  const now = new Date();
  const end = formatLocalIsoDate(now);
  if (preset === "ytd") {
    return { start: `${now.getFullYear()}-01-01`, end };
  }
  const daysBack = preset === "7d" ? 6 : preset === "30d" ? 29 : 89;
  const startDt = new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBack);
  return { start: formatLocalIsoDate(startDt), end };
}

const KEEP_NAMES_URLS_REDACTION: Omit<PrivacyRedactionConfig, "custom_keywords"> = {
  redact_phones: true,
  redact_emails: true,
  redact_id_cards: true,
  redact_bank_cards: true,
  redact_wxids: true,
  redact_urls: false,
  anonymize_names: false,
};

const ALL_REDACTION: Omit<PrivacyRedactionConfig, "custom_keywords"> = {
  redact_phones: true,
  redact_emails: true,
  redact_id_cards: true,
  redact_bank_cards: true,
  redact_wxids: true,
  redact_urls: true,
  anonymize_names: true,
};

const DEFAULT_REDACTION: PrivacyRedactionConfig = {
  ...KEEP_NAMES_URLS_REDACTION,
  custom_keywords: [],
};

const DEFAULT_CORPUS_OPTIONS: AiCorpusOptions = {
  format: "prompt_bundle",
  session_gap_secs: 1800,
  burst_merge_secs: 120,
  max_turns_per_window: 40,
  min_turns_per_window: 2,
  filter_system_noise: true,
  filter_media_only: true,
  filter_non_chat_sessions: true,
  system_prompt: null,
  redaction: DEFAULT_REDACTION,
};

const AUTO_EXPORT_HTML_STORAGE_KEY = "chatfolio:ai-auto-export-html";

function isNonChatExportSession(sess: ExportSessionItemDto): boolean {
  if (
    sess.is_folded ||
    sess.session_kind === "folded_group" ||
    sess.session_kind === "service_account" ||
    sess.session_kind === "subscription_account" ||
    sess.session_kind === "system"
  ) {
    return true;
  }
  const lower = sess.session_id.trim().toLowerCase();
  return (
    lower.startsWith("gh_") ||
    lower.startsWith("chatroom_session_box") ||
    lower === "filehelper" ||
    lower === "notifymessage" ||
    lower === "newsapp" ||
    lower === "weixin" ||
    lower === "brandsessionholder" ||
    lower === "brandservicesessionholder"
  );
}

function getNonChatSessionBadge(sess: ExportSessionItemDto): string | null {
  if (sess.is_folded || sess.session_kind === "folded_group") return "折叠群";
  if (sess.session_kind === "service_account" || sess.session_id.startsWith("gh_")) return "服务号";
  if (sess.session_kind === "subscription_account") return "订阅号";
  if (sess.session_kind === "system" || sess.session_id === "filehelper") return "系统";
  return null;
}

function resolveTaskLabel(task: AiAnalysisTaskKind): string {
  switch (task) {
    case "comprehensive_analysis":
      return "全面分析";
    case "relationship_summary":
      return "关系摘要";
    case "topic_clustering":
      return "话题聚类";
    case "todo_extraction":
      return "待办提取";
    case "sentiment_trend":
      return "情绪趋势";
    case "custom_qa":
      return "自定义分析";
  }
}

const REDACTION_FIELDS: {
  key: keyof Omit<PrivacyRedactionConfig, "custom_keywords">;
  label: string;
}[] = [
  { key: "redact_phones", label: "手机号" },
  { key: "redact_emails", label: "邮箱" },
  { key: "redact_id_cards", label: "身份证号" },
  { key: "redact_bank_cards", label: "银行卡/长数字" },
  { key: "redact_wxids", label: "wxid_*" },
  { key: "redact_urls", label: "HTTP(S) 链接" },
  { key: "anonymize_names", label: "昵称匿名化" },
];

export function AiAnalysisWorkspace({
  activeAccountId,
  refreshNonce = 0,
  onNavigateToWizard,
}: AiAnalysisWorkspaceProps) {
  const desktopHost = isDesktopHost();

  const [config, setConfig] = useState<AiAnalysisConfigDto | null>(null);
  const [enabledDraft, setEnabledDraft] = useState(false);
  const [providerDraft, setProviderDraft] = useState<AiProviderKind>("openai_compatible");
  const [baseUrlDraft, setBaseUrlDraft] = useState("https://api.openai.com/v1");
  const [modelDraft, setModelDraft] = useState("gpt-5.4-mini");
  const [maxTokensDraft, setMaxTokensDraft] = useState(48000);
  const [tempDraft, setTempDraft] = useState(60);
  const [timeoutDraft, setTimeoutDraft] = useState(180);
  const [autoUpdateCatalog, setAutoUpdateCatalog] = useState(true);
  const [apiKeyDraft, setApiKeyDraft] = useState("");

  const [togglingEnabled, setTogglingEnabled] = useState(false);
  const [savingConfig, setSavingConfig] = useState(false);
  const [configNotice, setConfigNotice] = useState<string | null>(null);
  const [testingConn, setTestingConn] = useState(false);
  const [fetchingModels, setFetchingModels] = useState(false);
  const [fetchedModels, setFetchedModels] = useState<string[]>([]);
  const [probedModelContexts, setProbedModelContexts] = useState<Record<string, number>>({});
  const [catalog, setCatalog] = useState<AiModelCatalogDto | null>(null);
  const [refreshingCatalog, setRefreshingCatalog] = useState(false);
  const [catalogNotice, setCatalogNotice] = useState<string | null>(null);
  const [catalogError, setCatalogError] = useState<AppError | null>(null);
  const [modelDropdownOpen, setModelDropdownOpen] = useState(false);
  const [modelPickerTab, setModelPickerTab] = useState<"fetched" | "catalog">("catalog");
  const [modelFilter, setModelFilter] = useState("");
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [smartConfigEnabled, setSmartConfigEnabled] = useState(true);
  const [manualOverrides, setManualOverrides] = useState<ManualParamOverrides>(NO_MANUAL_OVERRIDES);
  const [smartHelpOpen, setSmartHelpOpen] = useState(false);
  const [connResult, setConnResult] = useState<AiConnectionTestDto | null>(null);
  const [connError, setConnError] = useState<AppError | null>(null);
  const [configError, setConfigError] = useState<AppError | null>(null);
  const [configExpanded, setConfigExpanded] = useState(true);
  const configExpandInitializedRef = useRef(false);
  const modelPickerRef = useRef<HTMLDivElement | null>(null);
  const sessionPickerRef = useRef<HTMLDivElement | null>(null);
  const previewCardRef = useRef<HTMLDivElement | null>(null);
  const autoRefreshAttemptedRef = useRef(false);

  const [accounts, setAccounts] = useState<ExportableAccountDto[]>([]);
  const [selectedAccountId, setSelectedAccountId] = useState("");
  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [selectedSessionIds, setSelectedSessionIds] = useState<string[]>([]);
  const [sessionPickerOpen, setSessionPickerOpen] = useState(false);
  const [sessionFilterQuery, setSessionFilterQuery] = useState("");
  const [sessionTypeFilter, setSessionTypeFilter] = useState<"all" | "direct" | "group">("all");
  const [datePreset, setDatePreset] = useState<DatePresetId>("all");
  const [startDate, setStartDate] = useState("");
  const [endDate, setEndDate] = useState("");
  const startDateInputRef = useRef<DateInputHandle | null>(null);
  const endDateInputRef = useRef<DateInputHandle | null>(null);
  const [windowTuningOpen, setWindowTuningOpen] = useState(false);
  const [sessionGapSecs, setSessionGapSecs] = useState(1800);
  const [minTurnsPerWindow, setMinTurnsPerWindow] = useState(2);
  const [filterSystemNoise, setFilterSystemNoise] = useState(true);
  const [filterMediaOnly, setFilterMediaOnly] = useState(true);
  const [filterNonChatSessions, setFilterNonChatSessions] = useState(true);
  const [showNonChatInPicker, setShowNonChatInPicker] = useState(false);
  const [taskMode, setTaskMode] = useState<"comprehensive" | "custom">("comprehensive");
  const [customDimensions, setCustomDimensions] = useState<
    Record<CustomDimensionId, boolean>
  >(DEFAULT_CUSTOM_DIMENSIONS);
  const [customQuestion, setCustomQuestion] = useState("");
  const [privacyMode, setPrivacyMode] = useState<"default" | "custom">("default");
  const [redaction, setRedaction] = useState<PrivacyRedactionConfig>(DEFAULT_REDACTION);
  const [customKeywordsText, setCustomKeywordsText] = useState("");

  const [previewLoading, setPreviewLoading] = useState(false);
  const [preview, setPreview] = useState<AiAnalysisPreviewDto | null>(null);
  const [previewConfirmed, setPreviewConfirmed] = useState(false);
  const [previewError, setPreviewError] = useState<AppError | null>(null);

  const [running, setRunning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [result, setResult] = useState<AiAnalysisResultDto | null>(null);
  const [runError, setRunError] = useState<AppError | null>(null);
  const [copiedResult, setCopiedResult] = useState(false);
  const [resultViewMode, setResultViewMode] = useState<"rendered" | "raw">("rendered");
  const [autoExportHtml, setAutoExportHtml] = useState<boolean>(() => {
    try {
      return localStorage.getItem(AUTO_EXPORT_HTML_STORAGE_KEY) !== "false";
    } catch {
      return true;
    }
  });
  const [htmlExportState, setHtmlExportState] = useState<{
    exporting: boolean;
    exported: AiAnalysisHtmlExportDto | null;
    error: AppError | null;
  }>({
    exporting: false,
    exported: null,
    error: null,
  });
  const previewReqSeqRef = useRef(0);
  const lastActivePropRef = useRef<string | null>(activeAccountId);

  const loadInitialState = useCallback(async () => {
    try {
      const [cfg, accList, cat] = await Promise.all([
        getAiAnalysisConfig(),
        listExportableAccounts(),
        getAiModelCatalog(),
      ]);
      setConfig(cfg);
      setCatalog(cat);
      setEnabledDraft(cfg.enabled);
      setProviderDraft(cfg.provider);
      setBaseUrlDraft(cfg.base_url);
      setModelDraft(cfg.model);
      setMaxTokensDraft(cfg.max_context_tokens);
      setTempDraft(cfg.temperature_x100);
      setTimeoutDraft(cfg.timeout_secs);
      setAutoUpdateCatalog(cfg.auto_update_model_catalog);
      if (!configExpandInitializedRef.current) {
        configExpandInitializedRef.current = true;
        const isEndpointReady =
          cfg.provider !== "openai_compatible" ||
          isLoopbackBaseUrl(cfg.base_url) ||
          cfg.has_api_key;
        setConfigExpanded(!isEndpointReady);
      }
      const initRec = resolveAiModelRecommendation({
        model: cfg.model,
        baseUrl: cfg.base_url,
        provider: cfg.provider,
        probedContextWindow: null,
        catalogEntries: cat.entries,
      });
      setManualOverrides({
        maxTokens: cfg.max_context_tokens !== initRec.recommendedContextTokens,
        temp: cfg.temperature_x100 !== initRec.recommendedTemperatureX100,
        timeout: cfg.timeout_secs !== initRec.recommendedTimeoutSecs,
      });
      setAccounts(accList);

      const activePropChanged = lastActivePropRef.current !== activeAccountId;
      lastActivePropRef.current = activeAccountId;
      const readyList = accList.filter((a) => a.has_decrypted_db);
      const preferredReady =
        readyList.find((a) => a.account_id === activeAccountId) ??
        readyList.find((a) => a.is_active) ??
        readyList[0];

      setSelectedAccountId((prev) => {
        const prevValid = Boolean(prev && readyList.some((a) => a.account_id === prev));
        if (activePropChanged && preferredReady) {
          if (prev !== preferredReady.account_id) {
            setSelectedSessionIds([]);
            setSessionPickerOpen(false);
            setSessionFilterQuery("");
            previewReqSeqRef.current += 1;
            setPreview(null);
            setPreviewConfirmed(false);
            setPreviewError(null);
            setRunError(null);
            setResult(null);
          }
          return preferredReady.account_id;
        }
        if (prevValid) {
          return prev;
        }
        return preferredReady ? preferredReady.account_id : "";
      });
    } catch (err) {
      setConfigError(parseAppError(err));
    }
  }, [activeAccountId]);

  useEffect(() => {
    void loadInitialState();
  }, [loadInitialState, refreshNonce]);

  useEffect(() => {
    if (!selectedAccountId) {
      setSessions([]);
      return;
    }
    let cancelled = false;
    void listExportAccountSessions(selectedAccountId)
      .then((list) => {
        if (!cancelled) {
          setSessions(list);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setSessions([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedAccountId]);

  useEffect(() => {
    if (!modelDropdownOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (
        modelPickerRef.current &&
        !modelPickerRef.current.contains(event.target as Node)
      ) {
        setModelDropdownOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setModelDropdownOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [modelDropdownOpen]);

  useEffect(() => {
    if (!sessionPickerOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (
        sessionPickerRef.current &&
        !sessionPickerRef.current.contains(event.target as Node)
      ) {
        setSessionPickerOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSessionPickerOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [sessionPickerOpen]);

  const invalidatePreview = useCallback(() => {
    previewReqSeqRef.current += 1;
    setPreview(null);
    setPreviewConfirmed(false);
    setPreviewError(null);
    setRunError(null);
    setResult(null);
    setHtmlExportState({ exporting: false, exported: null, error: null });
  }, []);

  const currentRecommendation = useMemo(
    () =>
      resolveAiModelRecommendation({
        model: modelDraft,
        baseUrl: baseUrlDraft,
        provider: providerDraft,
        probedContextWindow: probedModelContexts[modelDraft.trim()] ?? null,
        catalogEntries: catalog?.entries ?? null,
      }),
    [baseUrlDraft, catalog?.entries, modelDraft, probedModelContexts, providerDraft],
  );

  const contextQuickPresets = useMemo(
    () => buildContextQuickPresets(currentRecommendation),
    [currentRecommendation],
  );

  const applySmartRecommendation = useCallback(
    (
      nextModel: string,
      nextBaseUrl: string,
      nextProvider: AiProviderKind,
      contextsMap: Record<string, number>,
      overrides: ManualParamOverrides,
      forceAll = false,
      catalogMap = catalog?.entries ?? null,
    ) => {
      if (!smartConfigEnabled && !forceAll) {
        return;
      }
      const rec = resolveAiModelRecommendation({
        model: nextModel,
        baseUrl: nextBaseUrl,
        provider: nextProvider,
        probedContextWindow: contextsMap[nextModel.trim()] ?? null,
        catalogEntries: catalogMap,
      });
      if (forceAll || !overrides.maxTokens) {
        setMaxTokensDraft(rec.recommendedContextTokens);
      }
      if (forceAll || !overrides.temp) {
        setTempDraft(rec.recommendedTemperatureX100);
      }
      if (forceAll || !overrides.timeout) {
        setTimeoutDraft(rec.recommendedTimeoutSecs);
      }
      if (forceAll) {
        setManualOverrides(NO_MANUAL_OVERRIDES);
      }
    },
    [catalog?.entries, smartConfigEnabled],
  );

  const bundledPickerModels = useMemo(() => getBundledModelsDevPickerList(), []);

  const activePickerItems = useMemo(() => {
    const q = modelFilter.trim().toLowerCase();
    const useFetched = modelPickerTab === "fetched" && fetchedModels.length > 0;
    const rawItems = useFetched
      ? fetchedModels.map((id) => ({
          id,
          contextWindow:
            probedModelContexts[id] ??
            catalog?.entries[id.toLowerCase()]?.context_window ??
            undefined,
        }))
      : bundledPickerModels.map((item) => ({
          id: item.id,
          contextWindow:
            catalog?.entries[item.id]?.context_window ?? item.contextWindow,
        }));
    if (!q) {
      return rawItems;
    }
    return rawItems.filter((item) => item.id.toLowerCase().includes(q));
  }, [
    bundledPickerModels,
    catalog?.entries,
    fetchedModels,
    modelFilter,
    modelPickerTab,
    probedModelContexts,
  ]);

  const manualOverrideCount = useMemo(
    () =>
      Number(manualOverrides.maxTokens) +
      Number(manualOverrides.temp) +
      Number(manualOverrides.timeout),
    [manualOverrides],
  );

  const anyParamDiffersFromRecommended =
    maxTokensDraft !== currentRecommendation.recommendedContextTokens ||
    tempDraft !== currentRecommendation.recommendedTemperatureX100 ||
    timeoutDraft !== currentRecommendation.recommendedTimeoutSecs;

  const isConfigDirty = useMemo(() => {
    if (!config) {
      return false;
    }
    const safeMax = Math.max(0, Math.floor(Number.isFinite(maxTokensDraft) ? maxTokensDraft : 0));
    const safeTemp = Math.max(0, Math.floor(Number.isFinite(tempDraft) ? tempDraft : 0));
    const safeTimeout = Math.max(0, Math.floor(Number.isFinite(timeoutDraft) ? timeoutDraft : 0));
    return (
      providerDraft !== config.provider ||
      baseUrlDraft.trim().replace(/\/+$/, "") !== config.base_url.replace(/\/+$/, "") ||
      modelDraft.trim() !== config.model ||
      safeMax !== config.max_context_tokens ||
      safeTemp !== config.temperature_x100 ||
      safeTimeout !== config.timeout_secs ||
      apiKeyDraft.trim().length > 0
    );
  }, [
    config,
    providerDraft,
    baseUrlDraft,
    modelDraft,
    maxTokensDraft,
    tempDraft,
    timeoutDraft,
    apiKeyDraft,
  ]);

  const handleSelectProvider = (next: AiProviderKind) => {
    setProviderDraft(next);
    const preset = PROVIDER_PRESETS.find((p) => p.id === next);
    const nextUrl = preset ? preset.defaultUrl : baseUrlDraft;
    const nextModel = preset ? preset.defaultModel : modelDraft;
    if (preset) {
      setBaseUrlDraft(preset.defaultUrl);
      setModelDraft(preset.defaultModel);
    }
    setFetchedModels([]);
    setProbedModelContexts({});
    setModelPickerTab("catalog");
    setModelDropdownOpen(false);
    setModelFilter("");
    setConnResult(null);
    setConnError(null);
    setConfigNotice(null);
    applySmartRecommendation(nextModel, nextUrl, next, {}, manualOverrides);
    invalidatePreview();
  };

  const handleModelChange = (nextModel: string) => {
    setModelDraft(nextModel);
    applySmartRecommendation(
      nextModel,
      baseUrlDraft,
      providerDraft,
      probedModelContexts,
      manualOverrides,
    );
    invalidatePreview();
  };

  const persistImmediateSetting = async (patch: {
    enabled?: boolean;
    auto_update_model_catalog?: boolean;
  }) => {
    if (!config || togglingEnabled || savingConfig || running) {
      return;
    }
    const prevEnabled = enabledDraft;
    const prevAutoUpdate = autoUpdateCatalog;
    const nextEnabled = patch.enabled ?? config.enabled;
    const nextAutoUpdate =
      patch.auto_update_model_catalog ?? config.auto_update_model_catalog;

    if (patch.enabled !== undefined) {
      setEnabledDraft(nextEnabled);
    }
    if (patch.auto_update_model_catalog !== undefined) {
      setAutoUpdateCatalog(nextAutoUpdate);
      if (nextAutoUpdate) {
        autoRefreshAttemptedRef.current = false;
      }
    }
    setTogglingEnabled(true);
    setConfigError(null);
    setConfigNotice(null);
    setCatalogError(null);
    try {
      const saved = await saveAiAnalysisConfig({
        enabled: nextEnabled,
        provider: config.provider,
        base_url: config.base_url,
        model: config.model,
        max_context_tokens: config.max_context_tokens,
        temperature_x100: config.temperature_x100,
        timeout_secs: config.timeout_secs,
        auto_update_model_catalog: nextAutoUpdate,
        new_api_key: null,
        clear_api_key: false,
      });
      setConfig(saved);
      setEnabledDraft(saved.enabled);
      setAutoUpdateCatalog(saved.auto_update_model_catalog);
      invalidatePreview();
    } catch (err) {
      setEnabledDraft(prevEnabled);
      setAutoUpdateCatalog(prevAutoUpdate);
      setConfigError(parseAppError(err));
    } finally {
      setTogglingEnabled(false);
    }
  };

  const handleToggleEnabled = (checked: boolean) => {
    setConnResult(null);
    setConnError(null);
    void persistImmediateSetting({ enabled: checked });
  };

  const handleToggleAutoUpdateCatalog = (checked: boolean) => {
    void persistImmediateSetting({ auto_update_model_catalog: checked });
  };

  const handleRefreshCatalog = useCallback(
    async (force: boolean, silent = false) => {
      if (refreshingCatalog) {
        return;
      }
      setRefreshingCatalog(true);
      if (!silent) {
        setCatalogError(null);
        setCatalogNotice(null);
      }
      try {
        const nextCat = await refreshAiModelCatalog(force);
        setCatalog(nextCat);
        applySmartRecommendation(
          modelDraft,
          baseUrlDraft,
          providerDraft,
          probedModelContexts,
          manualOverrides,
          false,
          nextCat.entries,
        );
        if (!silent) {
          setCatalogNotice(`模型库已更新，当前共收录 ${nextCat.model_count} 个模型规格。`);
        }
      } catch (err) {
        if (silent) {
          setCatalogNotice("离线或网络受限，暂使用内置模型规则（联网后可点「立即更新」）。");
        } else {
          setCatalogError(parseAppError(err));
        }
      } finally {
        setRefreshingCatalog(false);
      }
    },
    [
      applySmartRecommendation,
      baseUrlDraft,
      manualOverrides,
      modelDraft,
      probedModelContexts,
      providerDraft,
      refreshingCatalog,
    ],
  );

  useEffect(() => {
    if (
      !config?.enabled ||
      !config.auto_update_model_catalog ||
      !catalog?.is_stale ||
      refreshingCatalog ||
      autoRefreshAttemptedRef.current
    ) {
      return;
    }
    autoRefreshAttemptedRef.current = true;
    void handleRefreshCatalog(false, true);
  }, [
    catalog?.is_stale,
    config?.auto_update_model_catalog,
    config?.enabled,
    handleRefreshCatalog,
    refreshingCatalog,
  ]);

  const handleSaveConfig = async (clearApiKey = false): Promise<boolean> => {
    setSavingConfig(true);
    setConfigError(null);
    setConfigNotice(null);
    try {
      const safeMaxTokens = Math.max(
        1000,
        Math.min(
          1_000_000,
          Math.floor(
            Number.isFinite(maxTokensDraft)
              ? maxTokensDraft
              : currentRecommendation.recommendedContextTokens,
          ),
        ),
      );
      const safeTemp = Math.max(
        0,
        Math.min(
          200,
          Math.floor(
            Number.isFinite(tempDraft)
              ? tempDraft
              : currentRecommendation.recommendedTemperatureX100,
          ),
        ),
      );
      const safeTimeout = Math.max(
        5,
        Math.min(
          600,
          Math.floor(
            Number.isFinite(timeoutDraft)
              ? timeoutDraft
              : currentRecommendation.recommendedTimeoutSecs,
          ),
        ),
      );
      const saved = await saveAiAnalysisConfig({
        enabled: enabledDraft,
        provider: providerDraft,
        base_url: baseUrlDraft.trim(),
        model: modelDraft.trim(),
        max_context_tokens: safeMaxTokens,
        temperature_x100: safeTemp,
        timeout_secs: safeTimeout,
        auto_update_model_catalog: autoUpdateCatalog,
        new_api_key: !clearApiKey && apiKeyDraft.trim() ? apiKeyDraft.trim() : null,
        clear_api_key: clearApiKey,
      });
      setConfig(saved);
      setEnabledDraft(saved.enabled);
      setProviderDraft(saved.provider);
      setBaseUrlDraft(saved.base_url);
      setModelDraft(saved.model);
      setMaxTokensDraft(saved.max_context_tokens);
      setTempDraft(saved.temperature_x100);
      setTimeoutDraft(saved.timeout_secs);
      setAutoUpdateCatalog(saved.auto_update_model_catalog);
      if (clearApiKey) {
        setApiKeyDraft("");
        setConfigNotice("已清除本地加密保存的 API Key 并保存配置。");
      } else {
        setApiKeyDraft("");
        setConfigNotice("AI 分析配置已安全保存。");
      }
      invalidatePreview();
      return true;
    } catch (err) {
      setConfigError(parseAppError(err));
      return false;
    } finally {
      setSavingConfig(false);
    }
  };

  const runEndpointProbe = async (mode: "fetch_models" | "test_connection") => {
    if (mode === "fetch_models") {
      setFetchingModels(true);
    } else {
      setTestingConn(true);
    }
    setConfigError(null);
    setConfigNotice(null);
    setConnResult(null);
    setConnError(null);
    try {
      const res = await testAiConnection({
        enabled: enabledDraft,
        provider: providerDraft,
        base_url: baseUrlDraft.trim(),
        api_key: apiKeyDraft.trim() ? apiKeyDraft.trim() : null,
        use_saved_api_key: true,
      });
      setConnResult(res);
      const nextContexts = res.model_contexts ?? {};
      if (res.models.length > 0) {
        setFetchedModels(res.models);
        setProbedModelContexts(nextContexts);
        setModelPickerTab("fetched");
        setModelFilter("");
        const nextModel = !modelDraft.trim() ? res.models[0] : modelDraft;
        if (!modelDraft.trim()) {
          setModelDraft(nextModel);
          invalidatePreview();
        }
        applySmartRecommendation(
          nextModel,
          baseUrlDraft,
          providerDraft,
          nextContexts,
          manualOverrides,
        );
        if (mode === "fetch_models") {
          setModelDropdownOpen(true);
        }
      } else if (mode === "fetch_models") {
        setFetchedModels([]);
        setProbedModelContexts({});
        setModelDropdownOpen(false);
      }
    } catch (err) {
      setConnError(parseAppError(err));
    } finally {
      if (mode === "fetch_models") {
        setFetchingModels(false);
      } else {
        setTestingConn(false);
      }
    }
  };

  const handlePreparePreview = async () => {
    if (!selectedAccountId || previewLoading || running) {
      return;
    }
    if (startDate && !ISO_DATE_RE.test(startDate)) {
      setPreviewError({
        code: "INVALID_ARGUMENT",
        message: `起始日期格式无效（${startDate}）。`,
        hint: "请输入完整 4 位年份日期（YYYY-MM-DD）。",
      });
      return;
    }
    if (endDate && !ISO_DATE_RE.test(endDate)) {
      setPreviewError({
        code: "INVALID_ARGUMENT",
        message: `结束日期格式无效（${endDate}）。`,
        hint: "请输入完整 4 位年份日期（YYYY-MM-DD）。",
      });
      return;
    }
    if (startDate && endDate && startDate > endDate) {
      setPreviewError({
        code: "INVALID_ARGUMENT",
        message: `起始日期 (${startDate}) 不能晚于结束日期 (${endDate})。`,
        hint: "请调整日期筛选区间后再生成脱敏预览。",
      });
      return;
    }
    const startMs = startDate ? new Date(`${startDate}T00:00:00`).getTime() : null;
    const endMs = endDate ? new Date(`${endDate}T23:59:59`).getTime() : null;
    if (
      (startMs !== null && !Number.isFinite(startMs)) ||
      (endMs !== null && !Number.isFinite(endMs))
    ) {
      setPreviewError({
        code: "INVALID_ARGUMENT",
        message: "日期区间解析失败，请重新选择有效的起止日期。",
        hint: "请确认年份为 4 位数字且日期合法。",
      });
      return;
    }
    let resolvedTask: AiAnalysisTaskKind = "comprehensive_analysis";
    let resolvedCustomQuestion: string | null = null;
    if (taskMode === "custom") {
      const selectedDims = CUSTOM_DIMENSION_OPTIONS.filter(
        (d) => customDimensions[d.id],
      );
      const trimmedQ = customQuestion.trim();
      if (selectedDims.length === 0 && !trimmedQ) {
        setPreviewError({
          code: "INVALID_ARGUMENT",
          message: "在「自定义」模式下请至少勾选一个分析维度，或填写具体提问。",
          hint: "勾选维度或输入问题后再生成脱敏预览。",
        });
        return;
      }
      if (!trimmedQ) {
        if (selectedDims.length === CUSTOM_DIMENSION_OPTIONS.length) {
          resolvedTask = "comprehensive_analysis";
          resolvedCustomQuestion = null;
        } else if (selectedDims.length === 1) {
          resolvedTask = selectedDims[0].id;
          resolvedCustomQuestion = null;
        } else {
          resolvedTask = "custom_qa";
          resolvedCustomQuestion = `请仅针对以下勾选维度分点分析：\n${selectedDims
            .map((d, idx) => `${idx + 1}. ${d.promptDesc}`)
            .join("\n")}`;
        }
      } else if (selectedDims.length === 0) {
        resolvedTask = "custom_qa";
        resolvedCustomQuestion = trimmedQ;
      } else {
        resolvedTask = "custom_qa";
        resolvedCustomQuestion = `请结合以下两个部分输出：\n（一）指定维度分析：\n${selectedDims
          .map((d, idx) => `${idx + 1}. ${d.promptDesc}`)
          .join("\n")}\n（二）重点回答用户问题：\n${trimmedQ}`;
      }
    }

    const reqSeq = ++previewReqSeqRef.current;
    setPreviewLoading(true);
    setPreviewError(null);
    setRunError(null);
    setPreviewConfirmed(false);
    setResult(null);
    try {
      const startUnix = startMs !== null ? Math.floor(startMs / 1000) : null;
      const endUnix = endMs !== null ? Math.floor(endMs / 1000) : null;
      const options: AiCorpusOptions = {
        ...DEFAULT_CORPUS_OPTIONS,
        session_gap_secs: sessionGapSecs,
        min_turns_per_window: minTurnsPerWindow,
        filter_system_noise: filterSystemNoise,
        filter_media_only: filterMediaOnly,
        filter_non_chat_sessions: filterNonChatSessions,
        redaction:
          privacyMode === "default"
            ? {
                ...KEEP_NAMES_URLS_REDACTION,
                custom_keywords: [],
              }
            : {
                ...redaction,
                custom_keywords: parseCustomKeywords(customKeywordsText),
              },
      };
      const res = await prepareAiAnalysisPreview({
        account_ids: [selectedAccountId],
        session_ids: selectedSessionIds.length > 0 ? selectedSessionIds : null,
        start_timestamp: startUnix,
        end_timestamp: endUnix,
        task: resolvedTask,
        custom_question: resolvedCustomQuestion,
        options,
      });
      if (reqSeq !== previewReqSeqRef.current) {
        return;
      }
      setPreview(res);
      requestAnimationFrame(() => {
        previewCardRef.current?.scrollIntoView({
          behavior: "smooth",
          block: "nearest",
        });
      });
    } catch (err) {
      if (reqSeq !== previewReqSeqRef.current) {
        return;
      }
      setPreviewError(parseAppError(err));
    } finally {
      if (reqSeq === previewReqSeqRef.current) {
        setPreviewLoading(false);
      }
    }
  };

  const buildExportHtmlInput = (res: AiAnalysisResultDto) => {
    const isDark = document.documentElement.classList.contains("dark");
    const themePreset = document.documentElement.getAttribute("data-theme-preset");
    return {
      task_label: resolveTaskLabel(res.task),
      model: res.model,
      endpoint_host: res.endpoint_host,
      is_local_endpoint: res.is_local_endpoint,
      account_id: selectedAccountId || null,
      account_label: selectedAccountMeta
        ? selectedAccountMeta.display_name || selectedAccountMeta.account_id
        : null,
      session_summary: selectedSessionSummary,
      content_markdown: res.content,
      prompt_tokens: res.prompt_tokens,
      completion_tokens: res.completion_tokens,
      total_tokens: res.total_tokens,
      elapsed_ms: res.elapsed_ms,
      redaction_stats: res.redaction_stats,
      theme_default: isDark ? "dark" : "light",
      theme_preset: themePreset,
    };
  };

  const runHtmlAutoExport = async (res: AiAnalysisResultDto) => {
    setHtmlExportState({ exporting: true, exported: null, error: null });
    try {
      const dto = await exportAiAnalysisHtml(buildExportHtmlInput(res));
      setHtmlExportState({ exporting: false, exported: dto, error: null });
    } catch (err) {
      setHtmlExportState({
        exporting: false,
        exported: null,
        error: parseAppError(err),
      });
    }
  };

  const handleSaveHtmlAs = async () => {
    if (!result || htmlExportState.exporting) {
      return;
    }
    setHtmlExportState((prev) => ({ ...prev, exporting: true, error: null }));
    try {
      const suggested = htmlExportState.exported?.file_name ?? "ai-analysis-report.html";
      const dto = await saveAiAnalysisHtmlAs(buildExportHtmlInput(result), suggested);
      if (dto) {
        setHtmlExportState({ exporting: false, exported: dto, error: null });
      } else {
        setHtmlExportState((prev) => ({ ...prev, exporting: false }));
      }
    } catch (err) {
      setHtmlExportState((prev) => ({
        ...prev,
        exporting: false,
        error: parseAppError(err),
      }));
    }
  };

  const handleOpenHtmlReport = async (revealOnly: boolean) => {
    if (!htmlExportState.exported?.html_path) {
      return;
    }
    try {
      await openAiAnalysisReport(htmlExportState.exported.html_path, revealOnly);
    } catch (err) {
      setHtmlExportState((prev) => ({
        ...prev,
        error: parseAppError(err),
      }));
    }
  };

  const handleToggleAutoExportHtml = (checked: boolean) => {
    setAutoExportHtml(checked);
    try {
      localStorage.setItem(AUTO_EXPORT_HTML_STORAGE_KEY, String(checked));
    } catch {
      // 忽略存储限制
    }
  };

  const handleRunAnalysis = async () => {
    if (!preview || !previewConfirmed || running) {
      return;
    }
    setRunning(true);
    setCancelling(false);
    setRunError(null);
    setCopiedResult(false);
    setResultViewMode("rendered");
    setHtmlExportState({ exporting: false, exported: null, error: null });
    try {
      const res = await runAiAnalysis({
        confirmed_preview_hash: preview.preview_hash,
      });
      setResult(res);
      if (autoExportHtml) {
        void runHtmlAutoExport(res);
      }
    } catch (err) {
      setRunError(parseAppError(err));
    } finally {
      setRunning(false);
      setCancelling(false);
    }
  };

  const handleCancelAnalysis = async () => {
    if (!running || cancelling) {
      return;
    }
    setCancelling(true);
    try {
      await cancelAiAnalysis();
    } catch {
      setCancelling(false);
    }
  };

  const handleCopyResult = async () => {
    if (!result?.content) {
      return;
    }
    try {
      await navigator.clipboard.writeText(result.content);
      setCopiedResult(true);
      setTimeout(() => setCopiedResult(false), 1800);
    } catch {
      setCopiedResult(false);
    }
  };

  const readyAccounts = useMemo(
    () => accounts.filter((a) => a.has_decrypted_db),
    [accounts],
  );
  const selectedAccountMeta = useMemo(
    () => readyAccounts.find((a) => a.account_id === selectedAccountId) ?? null,
    [readyAccounts, selectedAccountId],
  );
  const sessionMap = useMemo(
    () => new Map(sessions.map((s) => [s.session_id, s])),
    [sessions],
  );
  const nonChatSessionCount = useMemo(
    () => sessions.filter((s) => isNonChatExportSession(s)).length,
    [sessions],
  );
  const filteredSessions = useMemo(() => {
    const q = sessionFilterQuery.trim().toLowerCase();
    return sessions.filter((s) => {
      if (!showNonChatInPicker && !q && isNonChatExportSession(s)) {
        return false;
      }
      if (sessionTypeFilter === "direct" && s.is_group) return false;
      if (sessionTypeFilter === "group" && !s.is_group) return false;
      if (!q) return true;
      const title = formatSessionDisplayTitle(s).toLowerCase();
      return (
        title.includes(q) ||
        s.session_id.toLowerCase().includes(q)
      );
    });
  }, [sessionFilterQuery, sessionTypeFilter, sessions, showNonChatInPicker]);
  const selectedSessionSummary = useMemo(() => {
    if (selectedSessionIds.length === 0) {
      return filterNonChatSessions
        ? "全部常规对话（自动过滤折叠/推送群）"
        : "全部主要会话（按预算截取）";
    }
    if (selectedSessionIds.length === 1) {
      const first = sessionMap.get(selectedSessionIds[0]);
      return first ? formatSessionDisplayTitle(first) : selectedSessionIds[0];
    }
    const first = sessionMap.get(selectedSessionIds[0]);
    const firstLabel = first ? formatSessionDisplayTitle(first) : selectedSessionIds[0];
    return `已选 ${selectedSessionIds.length} 个会话（${firstLabel} 等）`;
  }, [selectedSessionIds, sessionMap]);
  const parsedCustomKeywords = useMemo(
    () => parseCustomKeywords(customKeywordsText),
    [customKeywordsText],
  );
  const enabledRedactionCount = useMemo(
    () => REDACTION_FIELDS.filter((f) => redaction[f.key]).length,
    [redaction],
  );
  const privacySummaryHint = useMemo(() => {
    if (privacyMode === "default") {
      return "自动脱敏手机号、邮箱、证件号、银行卡与 wxid";
    }
    const base = `已开启 ${enabledRedactionCount}/${REDACTION_FIELDS.length} 项脱敏`;
    return parsedCustomKeywords.length > 0
      ? `${base} · ${parsedCustomKeywords.length} 个敏感词`
      : base;
  }, [enabledRedactionCount, parsedCustomKeywords.length, privacyMode]);
  const selectedCustomDimensions = useMemo(
    () => CUSTOM_DIMENSION_OPTIONS.filter((d) => customDimensions[d.id]),
    [customDimensions],
  );
  const taskSummaryHint = useMemo(() => {
    if (taskMode === "comprehensive") {
      return "一次输出关系、话题、待办与情绪全维度报告";
    }
    const dimCount = selectedCustomDimensions.length;
    const hasQ = customQuestion.trim().length > 0;
    if (dimCount === 0 && !hasQ) {
      return "请勾选至少一个分析维度或填写提问";
    }
    if (dimCount > 0 && hasQ) {
      return `已选 ${dimCount} 项维度 + 自定义提问`;
    }
    if (dimCount > 0) {
      return `已选 ${dimCount}/${CUSTOM_DIMENSION_OPTIONS.length} 项分析维度`;
    }
    return "仅围绕自定义问题作答";
  }, [customQuestion, selectedCustomDimensions.length, taskMode]);
  const activeProviderPreset = useMemo(
    () => PROVIDER_PRESETS.find((p) => p.id === providerDraft) ?? PROVIDER_PRESETS[0],
    [providerDraft],
  );
  const draftIsLocalEndpoint =
    providerDraft !== "openai_compatible" || isLoopbackBaseUrl(baseUrlDraft);
  const showEndpointEditor =
    configExpanded || isConfigDirty || Boolean(configError);
  const activeEndpointHost = useMemo(() => {
    try {
      const parsed = new URL(baseUrlDraft.trim());
      return parsed.port ? `${parsed.hostname}:${parsed.port}` : parsed.hostname;
    } catch {
      return baseUrlDraft.trim() || "未填写";
    }
  }, [baseUrlDraft]);

  const handleApplyDatePreset = (preset: DatePresetId) => {
    setDatePreset(preset);
    if (preset !== "custom") {
      const range = resolveDatePresetRange(preset);
      setStartDate(range.start);
      setEndDate(range.end);
      invalidatePreview();
    }
  };

  const handleToggleSessionSelection = (sessionId: string) => {
    setSelectedSessionIds((prev) =>
      prev.includes(sessionId)
        ? prev.filter((id) => id !== sessionId)
        : [...prev, sessionId],
    );
    invalidatePreview();
  };

  const handleRemoveCustomKeyword = (keywordToRemove: string) => {
    const nextList = parsedCustomKeywords.filter((item) => item !== keywordToRemove);
    setCustomKeywordsText(nextList.join(", "));
    invalidatePreview();
  };

  const handleSaveAndPreview = async () => {
    const ok = await handleSaveConfig(false);
    if (ok) {
      await handlePreparePreview();
    }
  };
  const formattedCatalogDate = useMemo(() => {
    if (!catalog?.updated_at_unix) {
      return null;
    }
    const d = new Date(catalog.updated_at_unix * 1000);
    if (Number.isNaN(d.getTime())) {
      return null;
    }
    const yyyy = d.getFullYear();
    const mm = String(d.getMonth() + 1).padStart(2, "0");
    const dd = String(d.getDate()).padStart(2, "0");
    return `${yyyy}-${mm}-${dd}`;
  }, [catalog?.updated_at_unix]);

  return (
    <div className="space-y-5">
      {/* 顶部安全与隐私边界横幅 + 唯一启用总开关 */}
      <Card
        className={cn(
          enabledDraft
            ? draftIsLocalEndpoint
              ? "border-emerald-500/35 bg-emerald-500/5"
              : "border-amber-500/40 bg-amber-500/5"
            : "border-border bg-muted/25",
        )}
      >
        <CardContent className="flex flex-wrap items-center justify-between gap-4 py-4 text-xs">
          <div className="flex min-w-0 flex-1 items-start gap-3">
            <div
              className={cn(
                "mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg",
                enabledDraft
                  ? draftIsLocalEndpoint
                    ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                    : "bg-amber-500/15 text-amber-600 dark:text-amber-400"
                  : "bg-muted text-muted-foreground",
              )}
            >
              {enabledDraft && !draftIsLocalEndpoint ? (
                <ShieldAlert className="h-4 w-4" />
              ) : (
                <ShieldCheck className="h-4 w-4" />
              )}
            </div>
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-1.5 font-medium text-foreground">
                <span>
                  {!enabledDraft
                    ? "AI 对话分析未启用 · 零外部连接"
                    : draftIsLocalEndpoint
                      ? "AI 对话分析已启用 · 本机回环推理"
                      : "AI 对话分析已启用 · 远端 HTTPS 接口"}
                </span>
              </div>
              <div className="leading-relaxed text-muted-foreground">
                核心数据层严格零联网；仅开启并点击「确认发送并开始分析」后，才会向已配置端点提交脱敏正文。
                {!desktopHost && " 当前为浏览器演示模式，仅使用合成样本且不发起真实网络请求。"}
              </div>
            </div>
          </div>

          <label
            htmlFor="ai-enable-switch"
            className="flex shrink-0 cursor-pointer items-center gap-2.5 pl-1"
          >
            <span className="text-xs font-medium text-foreground">
              {togglingEnabled
                ? "切换中..."
                : enabledDraft
                  ? "已启用"
                  : "启用 AI 对话分析"}
            </span>
            <Switch
              id="ai-enable-switch"
              aria-label="启用 AI 对话分析"
              checked={enabledDraft}
              disabled={config === null || togglingEnabled || savingConfig || running}
              onCheckedChange={handleToggleEnabled}
            />
          </label>
        </CardContent>
      </Card>

      {/* 1. 模型端点与 DPAPI 凭据配置（已就绪默认折叠为单行紧凑条） */}
      <Card>
        {!showEndpointEditor ? (
          <div>
            <CardContent className="flex flex-wrap items-center justify-between gap-3 py-3.5 text-xs">
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <div className="flex items-center gap-1.5 font-medium text-foreground">
                  <Bot className="h-4 w-4 text-primary" />
                  <span>模型端点</span>
                </div>
                <Badge variant="outline" className="text-[11px]">
                  {activeProviderPreset.label}
                </Badge>
                <span className="truncate font-mono text-foreground">{modelDraft || "未选模型"}</span>
                <span className="hidden text-muted-foreground sm:inline">·</span>
                <span className="hidden truncate font-mono text-muted-foreground sm:inline">
                  {activeEndpointHost}
                </span>
                {config?.has_api_key ? (
                  <Badge variant="secondary" className="font-mono text-[10px]">
                    fp:{config.api_key_fingerprint}
                  </Badge>
                ) : draftIsLocalEndpoint ? (
                  <Badge variant="secondary" className="text-[10px]">
                    本机免密钥
                  </Badge>
                ) : null}

                {testingConn ? (
                  <Badge
                    variant="outline"
                    className="gap-1 border-primary/40 bg-primary/10 text-[10px] text-primary"
                  >
                    <Loader2 className="h-3 w-3 animate-spin" />
                    <span>测试中...</span>
                  </Badge>
                ) : connResult ? (
                  <Badge
                    variant="outline"
                    className="gap-1 border-emerald-500/45 bg-emerald-500/15 text-[10px] font-medium text-emerald-700 dark:text-emerald-300 tabular-nums"
                  >
                    <CheckCircle2 className="h-3 w-3" />
                    <span>
                      已连通 · {connResult.elapsed_ms} ms
                      {connResult.models.length > 0 ? ` · ${connResult.models.length} 模型` : ""}
                    </span>
                  </Badge>
                ) : connError ? (
                  <Badge
                    variant="outline"
                    className="gap-1 border-destructive/45 bg-destructive/15 text-[10px] font-medium text-destructive"
                  >
                    <AlertCircle className="h-3 w-3" />
                    <span>连接失败</span>
                  </Badge>
                ) : null}
              </div>

              <div className="flex shrink-0 items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-8 px-2.5 text-xs"
                  disabled={testingConn || fetchingModels || savingConfig || running}
                  onClick={() => void runEndpointProbe("test_connection")}
                >
                  {testingConn ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <PlugZap className="h-3.5 w-3.5" />
                  )}
                  <span>{testingConn ? "测试中..." : "测试连通性"}</span>
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-8 px-2.5 text-xs"
                  onClick={() => setConfigExpanded(true)}
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" />
                  <span>修改配置</span>
                </Button>
              </div>
            </CardContent>

            {connResult && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-emerald-500/25 bg-emerald-500/8 px-6 py-2 text-xs text-emerald-800 dark:text-emerald-200">
                <div className="flex min-w-0 items-center gap-2">
                  <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                  <span className="truncate">{connResult.message}</span>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <span className="font-mono text-[11px] opacity-80 tabular-nums">
                    {connResult.elapsed_ms} ms
                  </span>
                  <button
                    type="button"
                    aria-label="关闭连通提示"
                    onClick={() => setConnResult(null)}
                    className="cursor-pointer rounded p-0.5 opacity-70 hover:bg-emerald-500/15 hover:opacity-100"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            )}

            {connError && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-destructive/25 bg-destructive/10 px-6 py-2 text-xs text-destructive">
                <div className="flex min-w-0 flex-1 items-start gap-2">
                  <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                  <span className="break-words">
                    [{connError.code}] {connError.message}
                    {connError.hint ? `（${connError.hint}）` : ""}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 px-2 text-[11px] border-destructive/30 hover:bg-destructive/15"
                    onClick={() => setConfigExpanded(true)}
                  >
                    修改配置
                  </Button>
                  <button
                    type="button"
                    aria-label="关闭连接失败提示"
                    onClick={() => setConnError(null)}
                    className="cursor-pointer rounded p-0.5 opacity-75 hover:bg-destructive/15 hover:opacity-100"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            )}
          </div>
        ) : (
          <>
            <CardHeader className="pb-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="space-y-0.5">
                  <CardTitle className="flex items-center gap-2 text-base">
                    <Bot className="h-4 w-4 text-primary" />
                    <span>1. 模型端点与密钥配置</span>
                  </CardTitle>
                  <CardDescription>
                    支持 OpenAI 兼容 HTTPS 接口与本机 Ollama / LM Studio，API Key 经 Windows DPAPI 独立加密保存。
                  </CardDescription>
                </div>
                {!isConfigDirty && !configError && config && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-8 px-2.5 text-xs text-muted-foreground"
                    onClick={() => setConfigExpanded(false)}
                  >
                    <ChevronUp className="h-3.5 w-3.5" />
                    <span>收起</span>
                  </Button>
                )}
              </div>
            </CardHeader>

            <CardContent className="space-y-4">
              <div className="space-y-1.5">
                <div className="inline-flex w-full flex-wrap gap-1 rounded-lg border bg-muted/45 p-1 sm:w-auto">
                  {PROVIDER_PRESETS.map((preset) => {
                    const active = providerDraft === preset.id;
                    return (
                      <button
                        key={preset.id}
                        type="button"
                        disabled={savingConfig || running}
                        onClick={() => handleSelectProvider(preset.id)}
                        className={cn(
                          "inline-flex flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors disabled:opacity-50 sm:flex-initial",
                          active
                            ? "bg-background text-foreground shadow-xs"
                            : "text-muted-foreground hover:text-foreground",
                        )}
                      >
                        <span>{preset.label}</span>
                        <span className="text-[10px] opacity-75">{preset.badge}</span>
                      </button>
                    );
                  })}
                </div>
                <p className="text-[11px] text-muted-foreground">{activeProviderPreset.hint}</p>
              </div>

          {/* 第一行：请求地址 + API Key */}
          <div className="grid gap-3 md:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor="ai-base-url" className="block text-xs font-medium text-muted-foreground">
                请求地址（Base URL，本机允许 HTTP，远端强制 HTTPS）
              </label>
              <Input
                id="ai-base-url"
                className="font-mono text-xs"
                placeholder="例如 https://api.openai.com/v1"
                value={baseUrlDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  const nextUrl = e.target.value;
                  setBaseUrlDraft(nextUrl);
                  setConnResult(null);
                  setConnError(null);
                  applySmartRecommendation(
                    modelDraft,
                    nextUrl,
                    providerDraft,
                    probedModelContexts,
                    manualOverrides,
                  );
                  invalidatePreview();
                }}
              />
            </div>

            <div className="space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label
                  htmlFor="ai-api-key"
                  className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground"
                >
                  <KeyRound className="h-3.5 w-3.5" />
                  <span>API Key（本机可留空）</span>
                </label>
                {config?.has_api_key && (
                  <div className="flex items-center gap-1.5">
                    <Badge variant="secondary" className="font-mono text-[10px]">
                      已加密 fp:{config.api_key_fingerprint}
                    </Badge>
                    <button
                      type="button"
                      disabled={savingConfig || running}
                      onClick={() => void handleSaveConfig(true)}
                      className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                    >
                      <Trash2 className="h-3 w-3" />
                      <span>清除</span>
                    </button>
                  </div>
                )}
              </div>
              <Input
                id="ai-api-key"
                type="password"
                className="font-mono text-xs"
                placeholder={
                  config?.has_api_key
                    ? "已存在 DPAPI 加密密钥；留空保持不变，输入新值将覆盖"
                    : "可选输入 sk-...（仅本地加密存储）"
                }
                value={apiKeyDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  setApiKeyDraft(e.target.value);
                  setConnResult(null);
                  setConnError(null);
                }}
              />
            </div>
          </div>

          {/* 第二行：模型名称（含内置 models.dev + 接口已获取可筛选下拉）+ 获取模型按钮 */}
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <label htmlFor="ai-model-name" className="text-xs font-medium text-muted-foreground">
                模型名称
              </label>
              <span className="text-[11px] text-muted-foreground">
                {fetchedModels.length > 0
                  ? `当前接口已获取 ${fetchedModels.length} 个模型，也可切换查看内置 models.dev 模型库`
                  : `已内置 ${BUNDLED_MODELS_DEV_META.modelCount} 个 models.dev 模型可直接下拉选用，也可点击「获取模型」拉取当前接口清单`}
              </span>
            </div>
            <div className="flex flex-col gap-2 sm:flex-row sm:items-start">
              <div ref={modelPickerRef} className="relative flex-1">
                <Input
                  id="ai-model-name"
                  className="pr-9 font-mono text-xs"
                  placeholder="例如 gpt-5.4-mini、qwen3:8b 或 deepseek-v4"
                  value={modelDraft}
                  disabled={savingConfig || running}
                  onChange={(e) => handleModelChange(e.target.value)}
                />
                <button
                  type="button"
                  aria-label="展开模型选择列表"
                  aria-expanded={modelDropdownOpen}
                  disabled={savingConfig || running}
                  onClick={() => setModelDropdownOpen((prev) => !prev)}
                  className="absolute inset-y-0 right-0 flex w-9 cursor-pointer items-center justify-center rounded-r-lg text-muted-foreground hover:text-foreground disabled:opacity-50"
                >
                  <ChevronDown
                    className={cn(
                      "h-4 w-4 transition-transform",
                      modelDropdownOpen && "rotate-180",
                    )}
                  />
                </button>

                {modelDropdownOpen && (
                  <div className="absolute left-0 right-0 top-full z-40 mt-1.5 rounded-lg border border-border bg-popover p-1.5 text-popover-foreground shadow-xl">
                    {fetchedModels.length > 0 && (
                      <div className="mb-1.5 flex items-center gap-1 rounded-md bg-muted/60 p-0.5 text-[11px]">
                        <button
                          type="button"
                          onClick={() => setModelPickerTab("fetched")}
                          className={cn(
                            "flex-1 cursor-pointer rounded px-2 py-1 font-medium transition-colors",
                            modelPickerTab === "fetched"
                              ? "bg-background text-foreground shadow-xs"
                              : "text-muted-foreground hover:text-foreground",
                          )}
                        >
                          接口已获取 ({fetchedModels.length})
                        </button>
                        <button
                          type="button"
                          onClick={() => setModelPickerTab("catalog")}
                          className={cn(
                            "flex-1 cursor-pointer rounded px-2 py-1 font-medium transition-colors",
                            modelPickerTab === "catalog"
                              ? "bg-background text-foreground shadow-xs"
                              : "text-muted-foreground hover:text-foreground",
                          )}
                        >
                          本地 models.dev 库 ({bundledPickerModels.length})
                        </button>
                      </div>
                    )}

                    <div className="relative mb-1.5">
                      <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
                      <Input
                        aria-label="筛选模型"
                        className="h-8 rounded-md pl-8 font-mono text-xs"
                        placeholder="搜索筛选模型名称（如 claude-opus-5、deepseek-v4、gpt-6）..."
                        value={modelFilter}
                        onChange={(e) => setModelFilter(e.target.value)}
                      />
                    </div>

                    <div className="max-h-60 overflow-y-auto space-y-0.5">
                      {activePickerItems.length === 0 ? (
                        <div className="px-2.5 py-2 text-xs text-muted-foreground">
                          没有匹配「{modelFilter}」的模型，可直接在上方输入框手动填写
                        </div>
                      ) : (
                        activePickerItems.slice(0, 80).map((item) => {
                          const selected = modelDraft.trim() === item.id;
                          return (
                            <button
                              key={item.id}
                              type="button"
                              onClick={() => {
                                handleModelChange(item.id);
                                setModelDropdownOpen(false);
                              }}
                              className={cn(
                                "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left font-mono text-xs transition-colors",
                                selected
                                  ? "bg-primary/10 font-medium text-primary"
                                  : "hover:bg-accent",
                              )}
                            >
                              <span className="truncate">{item.id}</span>
                              <span className="flex shrink-0 items-center gap-1.5">
                                {item.contextWindow ? (
                                  <span className="text-[10px] text-muted-foreground tabular-nums">
                                    {formatTokenCountShort(item.contextWindow)}
                                  </span>
                                ) : null}
                                {selected && <Check className="h-3.5 w-3.5" />}
                              </span>
                            </button>
                          );
                        })
                      )}
                    </div>

                    {activePickerItems.length > 80 && (
                      <div className="mt-1 border-t border-border/60 px-2 py-1 text-[11px] text-muted-foreground">
                        仅显示前 80 / {activePickerItems.length} 项，输入关键词快速筛选全部模型
                      </div>
                    )}
                  </div>
                )}
              </div>

              <Button
                type="button"
                variant="outline"
                className="h-10 shrink-0 px-3.5"
                disabled={fetchingModels || testingConn || savingConfig || running}
                onClick={() => void runEndpointProbe("fetch_models")}
              >
                {fetchingModels ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                <span>{fetchingModels ? "获取中..." : "获取模型"}</span>
              </Button>
            </div>

            {smartConfigEnabled && (
              <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
                <span>
                  智能配置已匹配「{currentRecommendation.matchedLabel}」：推荐上下文{" "}
                  <span className="font-mono font-medium text-foreground tabular-nums">
                    {currentRecommendation.recommendedContextTokens.toLocaleString()}
                  </span>{" "}
                  Tokens（模型窗口{" "}
                  <span className="font-mono tabular-nums">
                    {formatTokenCountShort(currentRecommendation.modelContextWindow)}
                  </span>
                  ）· 温度 {(currentRecommendation.recommendedTemperatureX100 / 100).toFixed(2)} · 超时{" "}
                  {currentRecommendation.recommendedTimeoutSecs}s
                </span>
                {manualOverrideCount > 0 && (
                  <span className="text-amber-700 dark:text-amber-300">
                    已手动调整 {manualOverrideCount} 项
                  </span>
                )}
              </div>
            )}
          </div>

          {/* 第三行：默认折叠的高级设置（含 ZCode 风格智能配置与参考值） */}
          <div className="rounded-lg border bg-background/40">
            <button
              type="button"
              aria-expanded={advancedOpen}
              aria-controls="ai-advanced-settings-panel"
              onClick={() => setAdvancedOpen((prev) => !prev)}
              className="flex w-full cursor-pointer flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-left transition-colors hover:bg-accent/40"
            >
              <div className="flex items-center gap-2">
                <SlidersHorizontal className="h-3.5 w-3.5 text-muted-foreground" />
                <span className="text-xs font-medium">高级设置</span>
                <Badge variant="outline" className="text-[10px]">
                  {smartConfigEnabled
                    ? manualOverrideCount > 0
                      ? `智能配置 · 手动 ${manualOverrideCount} 项`
                      : "智能配置"
                    : "手动配置"}
                </Badge>
              </div>
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <span className="font-mono tabular-nums">
                  上下文 {maxTokensDraft.toLocaleString()} Tokens · 温度{" "}
                  {(tempDraft / 100).toFixed(2)} · 超时 {timeoutDraft}s
                </span>
                <ChevronDown
                  className={cn(
                    "h-4 w-4 shrink-0 transition-transform",
                    advancedOpen && "rotate-180",
                  )}
                />
              </div>
            </button>

            {advancedOpen && (
              <div
                id="ai-advanced-settings-panel"
                className="space-y-3 border-t px-3.5 py-3.5"
              >
                {/* 智能配置头部栏 */}
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-background/70 px-3 py-2">
                  <div className="space-y-1">
                    <div className="flex items-center gap-1.5">
                      <span className="text-xs font-medium">智能配置</span>
                      <button
                        type="button"
                        aria-label="查看智能配置说明"
                        aria-expanded={smartHelpOpen}
                        onClick={() => setSmartHelpOpen((prev) => !prev)}
                        className="inline-flex cursor-pointer items-center text-muted-foreground hover:text-foreground"
                        title="根据模型 ID、Base URL 和端点元数据自动匹配推荐配置；手动修改某项后该项将转为手动管理。"
                      >
                        <HelpCircle className="h-3.5 w-3.5" />
                      </button>
                      <Switch
                        aria-label="启用智能配置"
                        checked={smartConfigEnabled}
                        disabled={savingConfig || running}
                        onCheckedChange={(checked) => {
                          setSmartConfigEnabled(checked);
                          if (checked) {
                            applySmartRecommendation(
                              modelDraft,
                              baseUrlDraft,
                              providerDraft,
                              probedModelContexts,
                              NO_MANUAL_OVERRIDES,
                              true,
                            );
                            invalidatePreview();
                          }
                        }}
                      />
                    </div>
                    {smartHelpOpen && (
                      <p className="text-[11px] leading-relaxed text-muted-foreground">
                        根据模型 ID、Base URL 与接口返回元数据自动匹配最佳上下文预算、温度与超时；如果手动修改某项配置，该项将转为手动管理，不再被后续推荐覆盖，其余配置仍由智能配置管理。
                      </p>
                    )}
                  </div>

                  {anyParamDiffersFromRecommended && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={savingConfig || running}
                      onClick={() => {
                        setSmartConfigEnabled(true);
                        applySmartRecommendation(
                          modelDraft,
                          baseUrlDraft,
                          providerDraft,
                          probedModelContexts,
                          NO_MANUAL_OVERRIDES,
                          true,
                        );
                        invalidatePreview();
                      }}
                    >
                      <RotateCcw className="h-3.5 w-3.5" />
                      <span>应用推荐值</span>
                    </Button>
                  )}
                </div>

                {/* 当前模型参考条 */}
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-primary/20 bg-primary/5 px-3 py-2 text-[11px]">
                  <div className="space-y-0.5">
                    <div className="font-medium text-foreground">
                      推荐参考：{currentRecommendation.matchedLabel} · 原生上下文窗口{" "}
                      <span className="font-mono">
                        {currentRecommendation.modelContextWindow.toLocaleString()}
                      </span>{" "}
                      Tokens（
                      {currentRecommendation.source === "endpoint_metadata"
                        ? "接口实测元数据"
                        : currentRecommendation.source === "remote_catalog"
                          ? "在线模型库（models.dev）"
                          : currentRecommendation.source === "bundled_catalog"
                            ? "内置模型库（models.dev 快照）"
                            : currentRecommendation.source === "model_preset"
                              ? "内置模型预设"
                              : "端点默认"}
                      ）
                    </div>
                    <div className="text-muted-foreground">{currentRecommendation.note}</div>
                  </div>
                </div>

                <div className="grid gap-3 sm:grid-cols-3">
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-1 text-xs">
                      <label htmlFor="ai-max-tokens" className="text-muted-foreground">
                        上下文 Token 上限 (1000–1000000)
                      </label>
                      {manualOverrides.maxTokens ? (
                        <button
                          type="button"
                          onClick={() => {
                            setMaxTokensDraft(currentRecommendation.recommendedContextTokens);
                            setManualOverrides((prev) => ({ ...prev, maxTokens: false }));
                            invalidatePreview();
                          }}
                          className="cursor-pointer rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 hover:bg-amber-500/25 dark:text-amber-300"
                          title="点击恢复智能推荐值"
                        >
                          手动 · 还原
                        </button>
                      ) : (
                        <Badge variant="secondary" className="text-[10px]">
                          智能推荐
                        </Badge>
                      )}
                    </div>
                    <Input
                      id="ai-max-tokens"
                      type="number"
                      min={1000}
                      max={1000000}
                      className="font-mono text-xs tabular-nums"
                      value={maxTokensDraft}
                      disabled={savingConfig || running}
                      onChange={(e) => {
                        const n = Number(e.target.value);
                        if (Number.isFinite(n)) {
                          setMaxTokensDraft(n);
                          setManualOverrides((prev) => ({
                            ...prev,
                            maxTokens: n !== currentRecommendation.recommendedContextTokens,
                          }));
                          invalidatePreview();
                        }
                      }}
                    />
                    <div className="flex flex-wrap items-center gap-1">
                      {contextQuickPresets.map((presetVal) => {
                        const active = maxTokensDraft === presetVal;
                        const isRec =
                          presetVal === currentRecommendation.recommendedContextTokens;
                        return (
                          <button
                            key={presetVal}
                            type="button"
                            disabled={savingConfig || running}
                            onClick={() => {
                              setMaxTokensDraft(presetVal);
                              setManualOverrides((prev) => ({
                                ...prev,
                                maxTokens:
                                  presetVal !== currentRecommendation.recommendedContextTokens,
                              }));
                              invalidatePreview();
                            }}
                            className={cn(
                              "cursor-pointer rounded border px-1.5 py-0.5 font-mono text-[10px] tabular-nums transition-colors disabled:opacity-50",
                              active
                                ? "border-primary bg-primary/12 font-medium text-primary"
                                : "bg-background text-muted-foreground hover:border-primary/50 hover:text-foreground",
                            )}
                          >
                            {formatTokenCountShort(presetVal)}
                            {isRec ? " 推荐" : ""}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-1 text-xs">
                      <label htmlFor="ai-temp" className="text-muted-foreground">
                        Temperature × 100 (0–200)
                      </label>
                      {manualOverrides.temp ? (
                        <button
                          type="button"
                          onClick={() => {
                            setTempDraft(currentRecommendation.recommendedTemperatureX100);
                            setManualOverrides((prev) => ({ ...prev, temp: false }));
                          }}
                          className="cursor-pointer rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 hover:bg-amber-500/25 dark:text-amber-300"
                          title="点击恢复智能推荐值"
                        >
                          手动 · 还原
                        </button>
                      ) : (
                        <Badge variant="secondary" className="text-[10px]">
                          智能推荐
                        </Badge>
                      )}
                    </div>
                    <Input
                      id="ai-temp"
                      type="number"
                      min={0}
                      max={200}
                      className="font-mono text-xs tabular-nums"
                      value={tempDraft}
                      disabled={savingConfig || running}
                      onChange={(e) => {
                        const n = Number(e.target.value);
                        if (Number.isFinite(n)) {
                          setTempDraft(n);
                          setManualOverrides((prev) => ({
                            ...prev,
                            temp: n !== currentRecommendation.recommendedTemperatureX100,
                          }));
                        }
                      }}
                    />
                    <div className="text-[11px] text-muted-foreground tabular-nums">
                      实际采样温度 = {(tempDraft / 100).toFixed(2)}（参考推荐{" "}
                      {currentRecommendation.recommendedTemperatureX100}）
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-1 text-xs">
                      <label htmlFor="ai-timeout" className="text-muted-foreground">
                        请求超时（秒，5–600）
                      </label>
                      {manualOverrides.timeout ? (
                        <button
                          type="button"
                          onClick={() => {
                            setTimeoutDraft(currentRecommendation.recommendedTimeoutSecs);
                            setManualOverrides((prev) => ({ ...prev, timeout: false }));
                          }}
                          className="cursor-pointer rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 hover:bg-amber-500/25 dark:text-amber-300"
                          title="点击恢复智能推荐值"
                        >
                          手动 · 还原
                        </button>
                      ) : (
                        <Badge variant="secondary" className="text-[10px]">
                          智能推荐
                        </Badge>
                      )}
                    </div>
                    <Input
                      id="ai-timeout"
                      type="number"
                      min={5}
                      max={600}
                      className="font-mono text-xs tabular-nums"
                      value={timeoutDraft}
                      disabled={savingConfig || running}
                      onChange={(e) => {
                        const n = Number(e.target.value);
                        if (Number.isFinite(n)) {
                          setTimeoutDraft(n);
                          setManualOverrides((prev) => ({
                            ...prev,
                            timeout: n !== currentRecommendation.recommendedTimeoutSecs,
                          }));
                        }
                      }}
                    />
                    <div className="text-[11px] text-muted-foreground tabular-nums">
                      参考推荐 {currentRecommendation.recommendedTimeoutSecs} 秒
                    </div>
                  </div>
                </div>

                {/* 模型参数库状态与 7 天定期自动同步控制 */}
                <div className="flex flex-wrap items-center justify-between gap-3 border-t pt-2.5 text-[11px]">
                  <div className="min-w-0 space-y-0.5 text-muted-foreground">
                    <div>
                      {catalog && catalog.model_count > 0 && formattedCatalogDate ? (
                        <>
                          模型参数库：在线模型库已同步（共{" "}
                          <span className="font-mono font-medium text-foreground tabular-nums">
                            {catalog.model_count}
                          </span>{" "}
                          个模型 · 更新于{" "}
                          <span className="font-mono tabular-nums">{formattedCatalogDate}</span>）
                        </>
                      ) : (
                        <>
                          模型参数库：已内置 models.dev 快照（共{" "}
                          <span className="font-mono font-medium text-foreground tabular-nums">
                            {BUNDLED_MODELS_DEV_META.modelCount}
                          </span>{" "}
                          个模型 ·{" "}
                          <span className="font-mono tabular-nums">
                            {BUNDLED_MODELS_DEV_META.snapshotDate}
                          </span>
                          ），开启后每 7 天自动更新
                        </>
                      )}
                    </div>
                    {catalogNotice && !catalogError && (
                      <div className="text-emerald-700 dark:text-emerald-300">{catalogNotice}</div>
                    )}
                    {catalogError && (
                      <div className="text-destructive">
                        [{catalogError.code}] {catalogError.message}
                      </div>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-3">
                    <label
                      htmlFor="ai-catalog-auto-update-switch"
                      className="flex cursor-pointer items-center gap-1.5 text-muted-foreground"
                    >
                      <span>每 7 天自动更新</span>
                      <Switch
                        id="ai-catalog-auto-update-switch"
                        aria-label="每 7 天自动更新模型参数库"
                        checked={autoUpdateCatalog}
                        disabled={config === null || togglingEnabled || savingConfig || running}
                        onCheckedChange={handleToggleAutoUpdateCatalog}
                      />
                    </label>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-7 px-2.5 text-xs"
                      disabled={!enabledDraft || refreshingCatalog || savingConfig || running}
                      title={
                        !enabledDraft
                          ? "请先在顶部开启 AI 对话分析以允许联网更新模型参数库"
                          : "立即从 models.dev 拉取最新模型上下文与能力配置"
                      }
                      onClick={() => void handleRefreshCatalog(true, false)}
                    >
                      <RefreshCw
                        className={cn("h-3 w-3", refreshingCatalog && "animate-spin")}
                      />
                      <span>{refreshingCatalog ? "更新中..." : "立即更新"}</span>
                    </Button>
                  </div>
                </div>
              </div>
            )}
          </div>

          {configError && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div>
                [{configError.code}] {configError.message}
                {configError.hint ? `（${configError.hint}）` : ""}
              </div>
            </div>
          )}

          {isConfigDirty && (
            <div className="flex items-center gap-2 rounded-md border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
              <AlertCircle className="h-4 w-4 shrink-0" />
              <span>
                当前配置有未保存修改，可先点击「获取模型」或「测试连通性」验证当前端点；发送分析前请点击「保存配置」。
              </span>
            </div>
          )}

          {configNotice && (
            <div className="flex items-center gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-800 dark:text-emerald-200">
              <CheckCircle2 className="h-4 w-4 shrink-0" />
              <span>{configNotice}</span>
            </div>
          )}

          {connError && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/35 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="flex-1">
                [{connError.code}] {connError.message}
                {connError.hint ? `（${connError.hint}）` : ""}
              </div>
            </div>
          )}

          {connResult && (
            <div className="space-y-2 rounded-md border border-emerald-500/35 bg-emerald-500/8 p-3 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-2 font-medium text-emerald-800 dark:text-emerald-200">
                <div className="flex items-center gap-2">
                  <CheckCircle2 className="h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
                  <Badge
                    variant="outline"
                    className="border-emerald-500/40 bg-emerald-500/15 text-[10px] text-emerald-700 dark:text-emerald-300"
                  >
                    已连通
                  </Badge>
                  <span>{connResult.message}</span>
                </div>
                <span className="font-mono text-emerald-700/80 dark:text-emerald-300/80 tabular-nums">
                  {connResult.elapsed_ms} ms
                </span>
              </div>
              {connResult.models.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5">
                  {connResult.models.slice(0, 8).map((m) => (
                    <button
                      key={m}
                      type="button"
                      onClick={() => handleModelChange(m)}
                      className={cn(
                        "cursor-pointer rounded border px-2 py-0.5 font-mono text-[11px] transition-colors",
                        modelDraft.trim() === m
                          ? "border-primary bg-primary/10 text-primary"
                          : "bg-background hover:border-primary hover:text-primary",
                      )}
                    >
                      {m}
                    </button>
                  ))}
                  {connResult.models.length > 8 && (
                    <button
                      type="button"
                      onClick={() => setModelDropdownOpen(true)}
                      className="cursor-pointer rounded border border-dashed px-2 py-0.5 text-[11px] text-primary hover:bg-primary/5"
                    >
                      查看全部 {connResult.models.length} 个模型
                    </button>
                  )}
                </div>
              )}
            </div>
          )}
        </CardContent>

            <CardFooter className="flex-wrap justify-end gap-2 border-t pt-4">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={testingConn || fetchingModels || savingConfig || running}
                onClick={() => void runEndpointProbe("test_connection")}
              >
                {testingConn ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <PlugZap className="h-3.5 w-3.5" />
                )}
                <span>{testingConn ? "测试中..." : "测试连通性"}</span>
              </Button>
              <Button
                type="button"
                size="sm"
                disabled={savingConfig || running}
                onClick={() =>
                  void handleSaveConfig(false).then((ok) => {
                    if (ok) {
                      setConfigExpanded(false);
                    }
                  })
                }
              >
                {savingConfig ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Save className="h-3.5 w-3.5" />
                )}
                <span>保存配置</span>
              </Button>
            </CardFooter>
          </>
        )}
      </Card>

      {/* 2. 选择分析对象、分析任务与隐私脱敏规则 */}
      <Card>
        <CardHeader className="pb-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="space-y-0.5">
              <CardTitle className="flex items-center gap-2 text-base">
                <Sparkles className="h-4 w-4 text-primary" />
                <span>2. 选择对话窗口、分析任务与脱敏规则</span>
              </CardTitle>
              <CardDescription>
                纯本地零网络完成隐私脱敏与 Token 预算估算，确认无误后再提交给模型。
              </CardDescription>
            </div>
            {readyAccounts.length === 1 && selectedAccountMeta && (
              <Badge variant="outline" className="font-sans text-xs font-normal">
                账号：{selectedAccountMeta.display_name || selectedAccountMeta.account_id}
              </Badge>
            )}
          </div>
        </CardHeader>

        <CardContent className="space-y-5">
          {readyAccounts.length === 0 ? (
            <div className="flex items-center justify-between gap-3 rounded-lg border border-dashed p-4 text-xs">
              <span className="text-muted-foreground">
                暂无已完成解密的账号可供分析。
              </span>
              <Button type="button" size="sm" variant="outline" onClick={onNavigateToWizard}>
                前往引导与账号
              </Button>
            </div>
          ) : (
            <div className="space-y-3">
              <div
                className={cn(
                  "grid gap-3",
                  readyAccounts.length > 1 ? "md:grid-cols-12" : "md:grid-cols-1",
                )}
              >
                {readyAccounts.length > 1 && (
                  <div className="space-y-1.5 md:col-span-4">
                    <label
                      htmlFor="ai-acc-select"
                      className="block text-xs font-medium text-muted-foreground"
                    >
                      目标账号
                    </label>
                    <Select
                      id="ai-acc-select"
                      ariaLabel="选择目标账号"
                      searchable={readyAccounts.length > 8}
                      value={selectedAccountId}
                      disabled={running || previewLoading}
                      options={readyAccounts.map(
                        (acc): SelectOption => ({
                          value: acc.account_id,
                          label: acc.display_name || acc.account_id,
                        }),
                      )}
                      onChange={(val) => {
                        setSelectedAccountId(val);
                        setSelectedSessionIds([]);
                        setSessionPickerOpen(false);
                        setSessionFilterQuery("");
                        invalidatePreview();
                      }}
                    />
                  </div>
                )}

                <div
                  className={cn(
                    "space-y-1.5",
                    readyAccounts.length > 1 ? "md:col-span-8" : "",
                  )}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-xs font-medium text-muted-foreground">
                      会话范围
                    </span>
                    <span className="text-[11px] text-muted-foreground tabular-nums">
                      {selectedSessionIds.length === 0
                        ? filterNonChatSessions
                          ? `未指定时将自动过滤非聊天/广告群（${Math.max(0, sessions.length - nonChatSessionCount)} 个常规会话）`
                          : `未指定时将从全部 ${sessions.length} 个会话按时间倒序采样`
                        : `已精确限定 ${selectedSessionIds.length} 个会话`}
                    </span>
                  </div>

                  <div ref={sessionPickerRef} className="relative">
                    <button
                      id="ai-session-select"
                      type="button"
                      aria-label="选择会话范围"
                      aria-expanded={sessionPickerOpen}
                      disabled={running || previewLoading}
                      onClick={() => setSessionPickerOpen((prev) => !prev)}
                      className={cn(
                        "flex h-10 w-full cursor-pointer items-center justify-between gap-2 rounded-lg border border-input bg-background px-3.5 text-left text-sm shadow-xs transition-colors hover:border-foreground/25 disabled:cursor-not-allowed disabled:opacity-50",
                        sessionPickerOpen && "border-ring ring-2 ring-ring/30",
                      )}
                    >
                      <span className="flex min-w-0 flex-1 items-center gap-2">
                        <MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                        <span className="truncate">{selectedSessionSummary}</span>
                      </span>
                      <ChevronDown
                        className={cn(
                          "h-4 w-4 shrink-0 text-muted-foreground transition-transform",
                          sessionPickerOpen && "rotate-180",
                        )}
                      />
                    </button>

                    {sessionPickerOpen && (
                      <div className="absolute left-0 right-0 top-full z-40 mt-1.5 rounded-xl border border-border bg-popover p-2 text-popover-foreground shadow-xl">
                        <div className="flex flex-wrap items-center gap-1.5 pb-2">
                          <div className="relative min-w-44 flex-1">
                            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
                            <Input
                              aria-label="搜索会话名称或 ID"
                              className="h-8 rounded-md pl-8 text-xs"
                              placeholder="搜索联系人、群名或 wxid..."
                              value={sessionFilterQuery}
                              onChange={(e) => setSessionFilterQuery(e.target.value)}
                            />
                          </div>
                          <div className="inline-flex items-center gap-0.5 rounded-md bg-muted/60 p-0.5 text-[11px]">
                            {(
                              [
                                { id: "all", label: "全部" },
                                { id: "direct", label: "私聊" },
                                { id: "group", label: "群聊" },
                              ] as const
                            ).map((tab) => (
                              <button
                                key={tab.id}
                                type="button"
                                onClick={() => setSessionTypeFilter(tab.id)}
                                className={cn(
                                  "cursor-pointer rounded px-2 py-1 font-medium transition-colors",
                                  sessionTypeFilter === tab.id
                                    ? "bg-background text-foreground shadow-xs"
                                    : "text-muted-foreground hover:text-foreground",
                                )}
                              >
                                {tab.label}
                              </button>
                            ))}
                          </div>
                          {nonChatSessionCount > 0 && (
                            <Button
                              type="button"
                              variant={showNonChatInPicker ? "secondary" : "ghost"}
                              size="sm"
                              className="h-7 px-2 text-[11px]"
                              onClick={() => setShowNonChatInPicker((prev) => !prev)}
                            >
                              {showNonChatInPicker
                                ? "隐藏折叠/推送"
                                : `显示折叠/推送 (${nonChatSessionCount})`}
                            </Button>
                          )}
                          {selectedSessionIds.length > 0 && (
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="h-7 px-2 text-[11px]"
                              onClick={() => {
                                setSelectedSessionIds([]);
                                invalidatePreview();
                              }}
                            >
                              恢复全部
                            </Button>
                          )}
                        </div>

                        <div className="max-h-60 space-y-0.5 overflow-y-auto pr-0.5">
                          <button
                            type="button"
                            onClick={() => {
                              setSelectedSessionIds([]);
                              setSessionPickerOpen(false);
                              invalidatePreview();
                            }}
                            className={cn(
                              "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors",
                              selectedSessionIds.length === 0
                                ? "bg-primary/10 font-medium text-primary"
                                : "hover:bg-accent",
                            )}
                          >
                            <span>全部主要会话（按 Token 预算自动截取）</span>
                            {selectedSessionIds.length === 0 && (
                              <Check className="h-3.5 w-3.5 shrink-0" />
                            )}
                          </button>

                          {filteredSessions.length === 0 ? (
                            <div className="px-2.5 py-3 text-center text-xs text-muted-foreground">
                              没有匹配的会话
                            </div>
                          ) : (
                            filteredSessions.slice(0, 100).map((s) => {
                              const checked = selectedSessionIds.includes(s.session_id);
                              const title = formatSessionDisplayTitle(s);
                              return (
                                <button
                                  key={s.session_id}
                                  type="button"
                                  onClick={() => handleToggleSessionSelection(s.session_id)}
                                  className={cn(
                                    "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors",
                                    checked
                                      ? "bg-primary/10 font-medium text-primary"
                                      : "hover:bg-accent",
                                  )}
                                >
                                  <span className="flex min-w-0 flex-1 items-center gap-2">
                                    <span
                                      className={cn(
                                        "flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors",
                                        checked
                                          ? "border-primary bg-primary text-primary-foreground"
                                          : "border-input bg-background",
                                      )}
                                    >
                                      {checked && <Check className="h-3 w-3" />}
                                    </span>
                                    <span className="truncate">{title}</span>
                                    {getNonChatSessionBadge(s) ? (
                                      <Badge variant="outline" className="shrink-0 px-1.5 py-0 text-[10px]">
                                        {getNonChatSessionBadge(s)}
                                      </Badge>
                                    ) : (
                                      s.is_group && (
                                        <Badge variant="secondary" className="shrink-0 px-1.5 py-0 text-[10px]">
                                          群聊
                                        </Badge>
                                      )
                                    )}
                                  </span>
                                  <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
                                    {formatSessionTime(s.last_timestamp)}
                                  </span>
                                </button>
                              );
                            })
                          )}
                        </div>

                        {filteredSessions.length > 100 && (
                          <div className="mt-1 border-t px-2 pt-1.5 text-[11px] text-muted-foreground">
                            仅展示前 100 / {filteredSessions.length} 个会话，请输入关键词缩小范围
                          </div>
                        )}
                      </div>
                    )}
                  </div>

                  {selectedSessionIds.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                      {selectedSessionIds.map((sid) => {
                        const meta = sessionMap.get(sid);
                        const label = meta ? formatSessionDisplayTitle(meta) : sid;
                        return (
                          <span
                            key={sid}
                            className="inline-flex items-center gap-1 rounded-md border bg-muted/50 px-2 py-0.5 text-[11px] text-foreground"
                          >
                            <span className="max-w-44 truncate">{label}</span>
                            <button
                              type="button"
                              aria-label={`移除会话 ${label}`}
                              disabled={running || previewLoading}
                              onClick={() => handleToggleSessionSelection(sid)}
                              className="cursor-pointer text-muted-foreground hover:text-foreground disabled:opacity-50"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          </span>
                        );
                      })}
                      <button
                        type="button"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setSelectedSessionIds([]);
                          invalidatePreview();
                        }}
                        className="cursor-pointer px-1 text-[11px] text-muted-foreground hover:text-foreground disabled:opacity-50"
                      >
                        清空
                      </button>
                    </div>
                  )}
                </div>
              </div>

              {/* 快捷时间区间 + 可选自定义日期 */}
              <div className="space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="inline-flex items-center gap-1 text-xs font-medium text-muted-foreground mr-1">
                      <Calendar className="h-3.5 w-3.5" />
                      <span>时间范围</span>
                    </span>
                    {DATE_PRESET_OPTIONS.map((opt) => {
                      const active = datePreset === opt.id;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          disabled={running || previewLoading}
                          onClick={() => handleApplyDatePreset(opt.id)}
                          className={cn(
                            "cursor-pointer rounded-full border px-2.5 py-1 text-xs font-medium transition-colors disabled:opacity-50",
                            active
                              ? "border-primary bg-primary/10 text-primary"
                              : "border-border bg-background/60 text-muted-foreground hover:bg-accent/60 hover:text-foreground",
                          )}
                        >
                          {opt.label}
                        </button>
                      );
                    })}
                  </div>

                  {(startDate || endDate) && datePreset !== "custom" && (
                    <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                      {startDate || "最早"} ~ {endDate || "最新"}
                    </span>
                  )}
                </div>

                {datePreset === "custom" && (
                  <div className="grid gap-3 rounded-lg border bg-background/50 p-3 sm:grid-cols-2">
                    <div className="space-y-1">
                      <label
                        htmlFor="ai-start-date"
                        className="block text-[11px] font-medium text-muted-foreground"
                      >
                        起始日期（可选）
                      </label>
                      <DateInput
                        ref={startDateInputRef}
                        id="ai-start-date"
                        ariaLabel="起始日期"
                        value={startDate}
                        disabled={running || previewLoading}
                        onChange={(next) => {
                          setStartDate(next);
                          invalidatePreview();
                        }}
                        onComplete={() => endDateInputRef.current?.focusYear()}
                      />
                    </div>
                    <div className="space-y-1">
                      <div className="flex items-center justify-between gap-2">
                        <label
                          htmlFor="ai-end-date"
                          className="block text-[11px] font-medium text-muted-foreground"
                        >
                          结束日期（可选）
                        </label>
                        {(startDate || endDate) && (
                          <button
                            type="button"
                            onClick={() => handleApplyDatePreset("all")}
                            className="cursor-pointer text-[11px] text-muted-foreground hover:text-foreground"
                          >
                            清除日期
                          </button>
                        )}
                      </div>
                      <DateInput
                        ref={endDateInputRef}
                        id="ai-end-date"
                        ariaLabel="结束日期"
                        value={endDate}
                        disabled={running || previewLoading}
                        onChange={(next) => {
                          setEndDate(next);
                          invalidatePreview();
                        }}
                        onBackspaceFromStart={() =>
                          startDateInputRef.current?.focusDay()
                        }
                      />
                    </div>
                  </div>
                )}
              </div>

              {/* 轻量对话切窗微调（默认收起） */}
              <div className="rounded-lg border bg-background/40">
                <button
                  type="button"
                  aria-expanded={windowTuningOpen}
                  onClick={() => setWindowTuningOpen((prev) => !prev)}
                  className="flex w-full cursor-pointer flex-wrap items-center justify-between gap-2 px-3 py-2 text-left text-xs transition-colors hover:bg-accent/40"
                >
                  <span className="flex items-center gap-1.5 font-medium text-foreground">
                    <SlidersHorizontal className="h-3.5 w-3.5 text-muted-foreground" />
                    <span>对话切窗微调</span>
                  </span>
                  <span className="flex items-center gap-2 text-[11px] text-muted-foreground tabular-nums">
                    <span>
                      {WINDOW_GAP_PRESETS.find((g) => g.value === sessionGapSecs)?.label ??
                        `${Math.round(sessionGapSecs / 60)} 分钟`}
                      切窗 · 最少 {minTurnsPerWindow} 轮
                      {filterNonChatSessions ? " · 已过滤推送/广告群" : ""}
                      {filterSystemNoise || filterMediaOnly ? " · 已过滤噪声" : ""}
                    </span>
                    <ChevronDown
                      className={cn(
                        "h-3.5 w-3.5 transition-transform",
                        windowTuningOpen && "rotate-180",
                      )}
                    />
                  </span>
                </button>

                {windowTuningOpen && (
                  <div className="space-y-3 border-t px-3 py-3 text-xs">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div className="space-y-1">
                        <div className="text-[11px] text-muted-foreground">对话分段间隔</div>
                        <div className="flex flex-wrap gap-1">
                          {WINDOW_GAP_PRESETS.map((opt) => (
                            <button
                              key={opt.value}
                              type="button"
                              disabled={running || previewLoading}
                              onClick={() => {
                                setSessionGapSecs(opt.value);
                                invalidatePreview();
                              }}
                              className={cn(
                                "cursor-pointer rounded border px-2 py-1 text-[11px] transition-colors disabled:opacity-50",
                                sessionGapSecs === opt.value
                                  ? "border-primary bg-primary/10 font-medium text-primary"
                                  : "bg-background text-muted-foreground hover:text-foreground",
                              )}
                            >
                              {opt.label}
                            </button>
                          ))}
                        </div>
                      </div>

                      <div className="space-y-1">
                        <div className="text-[11px] text-muted-foreground">单窗口最少轮次</div>
                        <div className="flex flex-wrap gap-1">
                          {MIN_TURNS_PRESETS.map((opt) => (
                            <button
                              key={opt.value}
                              type="button"
                              disabled={running || previewLoading}
                              onClick={() => {
                                setMinTurnsPerWindow(opt.value);
                                invalidatePreview();
                              }}
                              className={cn(
                                "cursor-pointer rounded border px-2 py-1 text-[11px] transition-colors disabled:opacity-50",
                                minTurnsPerWindow === opt.value
                                  ? "border-primary bg-primary/10 font-medium text-primary"
                                  : "bg-background text-muted-foreground hover:text-foreground",
                              )}
                            >
                              {opt.label}
                            </button>
                          ))}
                        </div>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-4 pt-1">
                      <label className="flex cursor-pointer items-center gap-2 text-xs">
                        <Switch
                          aria-label="过滤系统提示消息"
                          checked={filterSystemNoise}
                          disabled={running || previewLoading}
                          onCheckedChange={(checked) => {
                            setFilterSystemNoise(checked);
                            invalidatePreview();
                          }}
                        />
                        <span>过滤撤回/拍一拍等系统提示</span>
                      </label>
                      <label className="flex cursor-pointer items-center gap-2 text-xs">
                        <Switch
                          aria-label="过滤纯图片表情占位"
                          checked={filterMediaOnly}
                          disabled={running || previewLoading}
                          onCheckedChange={(checked) => {
                            setFilterMediaOnly(checked);
                            invalidatePreview();
                          }}
                        />
                        <span>过滤纯图片/表情无文本消息</span>
                      </label>
                      <label className="flex cursor-pointer items-center gap-2 text-xs">
                        <Switch
                          aria-label="过滤非聊天会话与广告推送群"
                          checked={filterNonChatSessions}
                          disabled={running || previewLoading}
                          onCheckedChange={(checked) => {
                            setFilterNonChatSessions(checked);
                            invalidatePreview();
                          }}
                        />
                        <span>过滤折叠群、服务号与无本人发言的广告/推送群</span>
                      </label>
                    </div>
                  </div>
                )}
              </div>
            </div>
          )}

          <Separator />

          {/* 分析任务类型（默认全面分析 + 自定义子菜单） */}
          <div className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2.5">
                <span className="text-xs font-medium text-muted-foreground">分析任务</span>
                <div
                  role="tablist"
                  aria-label="分析任务模式"
                  className="inline-flex items-center gap-1 rounded-lg border bg-muted/45 p-1"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={taskMode === "comprehensive"}
                    disabled={running || previewLoading}
                    onClick={() => {
                      setTaskMode("comprehensive");
                      invalidatePreview();
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-colors disabled:opacity-50",
                      taskMode === "comprehensive"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <Sparkles className="h-3.5 w-3.5 text-primary" />
                    <span>全面分析</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={taskMode === "custom"}
                    disabled={running || previewLoading}
                    onClick={() => {
                      setTaskMode("custom");
                      invalidatePreview();
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-colors disabled:opacity-50",
                      taskMode === "custom"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <SlidersHorizontal className="h-3.5 w-3.5" />
                    <span>自定义</span>
                  </button>
                </div>
              </div>
              <span className="text-[11px] text-muted-foreground">{taskSummaryHint}</span>
            </div>

            {taskMode === "custom" && (
              <div className="space-y-3 rounded-lg border bg-background/50 p-3">
                <div className="space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-[11px] font-medium text-muted-foreground">
                      分析维度（可多选组合）
                    </span>
                    <div className="flex items-center gap-1">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setCustomDimensions({ ...DEFAULT_CUSTOM_DIMENSIONS });
                          invalidatePreview();
                        }}
                      >
                        全选
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setCustomDimensions({
                            relationship_summary: false,
                            topic_clustering: false,
                            todo_extraction: false,
                            sentiment_trend: false,
                          });
                          invalidatePreview();
                        }}
                      >
                        清空
                      </Button>
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {CUSTOM_DIMENSION_OPTIONS.map((dim) => {
                      const Icon = dim.icon;
                      const active = customDimensions[dim.id];
                      return (
                        <button
                          key={dim.id}
                          type="button"
                          aria-pressed={active}
                          disabled={running || previewLoading}
                          onClick={() => {
                            setCustomDimensions((prev) => ({
                              ...prev,
                              [dim.id]: !prev[dim.id],
                            }));
                            invalidatePreview();
                          }}
                          className={cn(
                            "inline-flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs transition-colors disabled:opacity-50",
                            active
                              ? "border-primary/45 bg-primary/10 font-medium text-foreground"
                              : "border-border bg-background/60 text-muted-foreground hover:bg-accent/50",
                          )}
                        >
                          <Icon
                            className={cn(
                              "h-3 w-3 shrink-0",
                              active ? "text-primary" : "opacity-60",
                            )}
                          />
                          <span>{dim.label}</span>
                          {active && <Check className="h-3 w-3 shrink-0 text-primary" />}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <Separator />

                <div className="space-y-2">
                  <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
                    <MessageSquareText className="h-3.5 w-3.5" />
                    <span>自定义提问（选填；不选维度时必填）</span>
                  </div>
                  <Textarea
                    aria-label="自定义分析问题"
                    className="min-h-20 text-xs leading-relaxed"
                    placeholder="例如：双方最终确定的交付时间和分工是什么？留空则仅按上方勾选维度输出..."
                    value={customQuestion}
                    disabled={running || previewLoading}
                    onChange={(e) => {
                      setCustomQuestion(e.target.value);
                      invalidatePreview();
                    }}
                  />
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[11px] text-muted-foreground">常用提问：</span>
                    {CUSTOM_QA_TEMPLATES.map((tpl) => (
                      <button
                        key={tpl.label}
                        type="button"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setCustomQuestion(tpl.question);
                          invalidatePreview();
                        }}
                        className="cursor-pointer rounded-full border bg-background px-2.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:border-primary/50 hover:text-foreground disabled:opacity-50"
                      >
                        {tpl.label}
                      </button>
                    ))}
                  </div>
                </div>
              </div>
            )}
          </div>

          <Separator />

          {/* 轻便隐私脱敏规则（默认保留昵称与链接 + 自定义展开） */}
          <div className="space-y-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2.5">
                <span className="text-xs font-medium text-muted-foreground">
                  发送前本地隐私脱敏
                </span>
                <div
                  role="tablist"
                  aria-label="隐私脱敏模式"
                  className="inline-flex items-center gap-1 rounded-lg border bg-muted/45 p-1"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={privacyMode === "default"}
                    disabled={running || previewLoading}
                    onClick={() => {
                      setPrivacyMode("default");
                      invalidatePreview();
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-colors disabled:opacity-50",
                      privacyMode === "default"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <ShieldCheck className="h-3.5 w-3.5 text-primary" />
                    <span>保留昵称与链接</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={privacyMode === "custom"}
                    disabled={running || previewLoading}
                    onClick={() => {
                      setPrivacyMode("custom");
                      invalidatePreview();
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-colors disabled:opacity-50",
                      privacyMode === "custom"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <SlidersHorizontal className="h-3.5 w-3.5" />
                    <span>自定义</span>
                  </button>
                </div>
              </div>
              <span className="text-[11px] text-muted-foreground tabular-nums">
                {privacySummaryHint}
              </span>
            </div>

            {privacyMode === "custom" && (
              <div className="space-y-3 rounded-lg border bg-background/50 p-3">
                <div className="space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-[11px] font-medium text-muted-foreground">
                      脱敏规则（可按需开关）
                    </span>
                    <div className="flex items-center gap-1">
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setRedaction((prev) => ({
                            ...ALL_REDACTION,
                            custom_keywords: prev.custom_keywords,
                          }));
                          invalidatePreview();
                        }}
                      >
                        全部脱敏
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-[11px]"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setRedaction((prev) => ({
                            ...KEEP_NAMES_URLS_REDACTION,
                            custom_keywords: prev.custom_keywords,
                          }));
                          invalidatePreview();
                        }}
                      >
                        保留昵称与链接
                      </Button>
                    </div>
                  </div>

                  <div className="flex flex-wrap gap-1.5">
                    {REDACTION_FIELDS.map((field) => {
                      const active = redaction[field.key];
                      return (
                        <button
                          key={field.key}
                          type="button"
                          aria-pressed={active}
                          disabled={running || previewLoading}
                          onClick={() => {
                            setRedaction((prev) => ({
                              ...prev,
                              [field.key]: !prev[field.key],
                            }));
                            invalidatePreview();
                          }}
                          className={cn(
                            "inline-flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs transition-colors disabled:opacity-50",
                            active
                              ? "border-primary/45 bg-primary/10 font-medium text-foreground"
                              : "border-border bg-background/60 text-muted-foreground hover:bg-accent/50",
                          )}
                        >
                          <Check
                            className={cn(
                              "h-3 w-3 shrink-0",
                              active ? "text-primary opacity-100" : "opacity-30",
                            )}
                          />
                          <span>{field.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <Separator />

                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium text-muted-foreground">
                    额外自定义敏感词（可选）
                  </div>
                  <div className="flex items-center gap-2">
                    <Input
                      aria-label="额外自定义敏感词"
                      className="h-9 text-xs"
                      placeholder="输入敏感词，英文逗号分隔（将统一替换为 [已脱敏]）"
                      value={customKeywordsText}
                      disabled={running || previewLoading}
                      onChange={(e) => {
                        setCustomKeywordsText(e.target.value);
                        invalidatePreview();
                      }}
                    />
                    {customKeywordsText.trim() && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-9 shrink-0 px-2.5 text-xs text-muted-foreground"
                        disabled={running || previewLoading}
                        onClick={() => {
                          setCustomKeywordsText("");
                          invalidatePreview();
                        }}
                      >
                        清空
                      </Button>
                    )}
                  </div>
                  {parsedCustomKeywords.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                      {parsedCustomKeywords.map((kw) => (
                        <span
                          key={kw}
                          className="inline-flex items-center gap-1 rounded-md border bg-muted/50 px-2 py-0.5 font-mono text-[11px]"
                        >
                          <span>{kw}</span>
                          <button
                            type="button"
                            aria-label={`移除敏感词 ${kw}`}
                            disabled={running || previewLoading}
                            onClick={() => handleRemoveCustomKeyword(kw)}
                            className="cursor-pointer text-muted-foreground hover:text-foreground disabled:opacity-50"
                          >
                            <X className="h-3 w-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>

          {previewError && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div>
                [{previewError.code}] {previewError.message}
                {previewError.hint ? `（${previewError.hint}）` : ""}
              </div>
            </div>
          )}
        </CardContent>

        <CardFooter className="flex-wrap justify-between gap-3 border-t pt-4">
          <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
            {isConfigDirty ? (
              <>
                <AlertCircle className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
                <span>端点或模型有未保存修改，可一键保存并生成预览</span>
              </>
            ) : (
              <>
                <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                <span>纯本地完成脱敏与 Token 估算，不会发起网络请求</span>
              </>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {isConfigDirty ? (
              <>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!selectedAccountId || previewLoading || running}
                  onClick={() => void handlePreparePreview()}
                >
                  {previewLoading ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Eye className="h-3.5 w-3.5" />
                  )}
                  <span>仅生成预览</span>
                </Button>
                <Button
                  type="button"
                  size="sm"
                  className="gap-1.5 px-4"
                  disabled={!selectedAccountId || savingConfig || previewLoading || running}
                  onClick={() => void handleSaveAndPreview()}
                >
                  {savingConfig || previewLoading ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Save className="h-3.5 w-3.5" />
                  )}
                  <span>保存并生成预览</span>
                </Button>
              </>
            ) : (
              <Button
                type="button"
                variant={preview ? "outline" : "default"}
                size="sm"
                className="gap-1.5 px-4"
                disabled={!selectedAccountId || previewLoading || running}
                onClick={() => void handlePreparePreview()}
              >
                {previewLoading ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : preview ? (
                  <RefreshCw className="h-3.5 w-3.5" />
                ) : (
                  <Eye className="h-3.5 w-3.5" />
                )}
                <span>
                  {previewLoading
                    ? "生成预览中..."
                    : preview
                      ? "重新生成预览"
                      : "生成脱敏预览"}
                </span>
              </Button>
            )}
          </div>
        </CardFooter>
      </Card>

      {/* 3. 发送前强制脱敏预览确认区 */}
      {preview && (
        <Card ref={previewCardRef} className="border-primary/35">
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-base">
                <ShieldCheck className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                <span>3. 强制发送前脱敏预览与二次确认</span>
              </CardTitle>
              <Badge variant="outline" className="font-mono text-[11px]">
                hash: {preview.preview_hash.slice(0, 12)}
              </Badge>
            </div>
            <CardDescription>
              目标端点：{preview.endpoint_summary}（{preview.model}）·{" "}
              {preview.is_local_endpoint ? "本机回环推理" : "远端 HTTPS 接口"}
            </CardDescription>
          </CardHeader>

          <CardContent className="space-y-3">
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4 text-xs">
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">估算 Token / 字符</div>
                <div className="font-mono font-semibold">
                  ~{preview.estimated_tokens.toLocaleString()} / {preview.estimated_chars.toLocaleString()}
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">纳入窗口</div>
                <div className="font-mono font-semibold">
                  {preview.included_windows} / {preview.total_windows} 窗口
                  {preview.truncated ? "（已按预算截断）" : ""}
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">源消息清洗</div>
                <div className="font-mono font-semibold">
                  {preview.source_message_count} 条 · 滤 {preview.filtered_noise_count} · 合 {preview.merged_burst_count}
                </div>
              </div>
              <div className="rounded border bg-background/70 px-2.5 py-1.5">
                <div className="text-[11px] text-muted-foreground">隐私脱敏命中</div>
                <div className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
                  {sumRedactionHits(preview.redaction_stats)} 处
                </div>
              </div>
            </div>

            <div className="flex flex-wrap gap-1.5 font-mono text-[11px]">
              {(preview.filtered_sessions_count ?? 0) > 0 && (
                <Badge
                  variant="secondary"
                  className="border-amber-500/35 bg-amber-500/10 font-sans text-amber-800 dark:text-amber-200 tabular-nums"
                >
                  已过滤 {preview.filtered_sessions_count} 个折叠/推送/广告群
                </Badge>
              )}
              {(
                [
                  { label: "手机号", count: preview.redaction_stats.phones_redacted },
                  { label: "邮箱", count: preview.redaction_stats.emails_redacted },
                  { label: "身份证", count: preview.redaction_stats.id_cards_redacted },
                  { label: "银行卡", count: preview.redaction_stats.bank_cards_redacted },
                  { label: "wxid", count: preview.redaction_stats.wxids_redacted },
                  { label: "URL", count: preview.redaction_stats.urls_redacted },
                  { label: "昵称匿名", count: preview.redaction_stats.names_anonymized },
                  { label: "自定义词", count: preview.redaction_stats.custom_keywords_redacted },
                ] as const
              ).map((stat) => (
                <Badge
                  key={stat.label}
                  variant={stat.count > 0 ? "secondary" : "outline"}
                  className={cn(
                    "tabular-nums",
                    stat.count > 0
                      ? "border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                      : "opacity-55",
                  )}
                >
                  {stat.label} {stat.count}
                </Badge>
              ))}
            </div>

            <div className="space-y-1">
              <div className="text-xs font-medium text-muted-foreground">
                以下为将实际提交给模型的完整脱敏对话正文（请仔细审阅）：
              </div>
              <pre className="max-h-72 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words">
                {preview.redacted_payload}
              </pre>
            </div>

            <label className="flex cursor-pointer items-center gap-2.5 rounded-md border bg-background px-3 py-2 text-xs font-medium">
              <input
                type="checkbox"
                checked={previewConfirmed}
                disabled={running}
                onChange={(e) => setPreviewConfirmed(e.target.checked)}
                className="h-4 w-4 accent-primary"
              />
              <span>
                我已审阅上述脱敏后的待发正文与目标端点（{preview.endpoint_summary}），确认发送执行分析。
              </span>
            </label>

            {runError && (
              <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                <div className="flex-1 space-y-1.5">
                  <div>
                    [{runError.code}] {runError.message}
                    {runError.hint ? `（${runError.hint}）` : ""}
                  </div>
                  {runError.code === "AI_ANALYSIS_BUSY" && (
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      disabled={cancelling}
                      onClick={() => void handleCancelAnalysis()}
                    >
                      <Square className="h-3 w-3" />
                      <span>{cancelling ? "正在中止..." : "中止当前运行中的分析"}</span>
                    </Button>
                  )}
                </div>
              </div>
            )}
          </CardContent>

          <CardFooter className="flex-wrap items-center justify-between gap-3 border-t pt-4">
            <label className="flex cursor-pointer items-center gap-2 text-xs text-muted-foreground">
              <Switch
                aria-label="分析完成后自动导出 HTML 报告"
                checked={autoExportHtml}
                disabled={running}
                onCheckedChange={handleToggleAutoExportHtml}
              />
              <span>分析完成后自动导出离线 HTML 报告</span>
            </label>
            <div className="flex items-center gap-2">
              {running && (
                <Button
                  type="button"
                  variant="destructive"
                  size="sm"
                  disabled={cancelling}
                  onClick={() => void handleCancelAnalysis()}
                >
                  <Square className="h-3.5 w-3.5" />
                  <span>{cancelling ? "正在中止..." : "中止分析"}</span>
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                disabled={!previewConfirmed || running || previewLoading || !config?.enabled}
                onClick={() => void handleRunAnalysis()}
              >
                {running ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Send className="h-3.5 w-3.5" />
                )}
                <span>{running ? "正在分析中..." : "确认发送并开始分析"}</span>
              </Button>
            </div>
          </CardFooter>
        </Card>
      )}

      {/* 4. 分析结果安全 Markdown 渲染与 HTML 报告导出 */}
      {result && (
        <Card className="border-emerald-500/35">
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-base">
                <CheckCircle2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                <span>分析结果（{result.model}）</span>
              </CardTitle>
              <div className="flex flex-wrap items-center gap-2">
                <Badge variant="secondary" className="font-mono text-[11px] tabular-nums">
                  耗时 {result.elapsed_ms} ms
                  {result.total_tokens != null ? ` · Tokens ${result.total_tokens}` : ""}
                </Badge>
                <div
                  role="tablist"
                  aria-label="结果视图切换"
                  className="inline-flex items-center gap-0.5 rounded-md border bg-muted/45 p-0.5 text-xs"
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={resultViewMode === "rendered"}
                    onClick={() => setResultViewMode("rendered")}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1 rounded px-2 py-1 text-[11px] font-medium transition-colors",
                      resultViewMode === "rendered"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <FileText className="h-3 w-3" />
                    <span>渲染</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={resultViewMode === "raw"}
                    onClick={() => setResultViewMode("raw")}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1 rounded px-2 py-1 text-[11px] font-medium transition-colors",
                      resultViewMode === "raw"
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <Code2 className="h-3 w-3" />
                    <span>原文</span>
                  </button>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => void handleCopyResult()}
                >
                  <Copy className="h-3.5 w-3.5" />
                  <span>{copiedResult ? "已复制" : "复制 Markdown"}</span>
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={htmlExportState.exporting}
                  onClick={() => void handleSaveHtmlAs()}
                >
                  {htmlExportState.exporting ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Download className="h-3.5 w-3.5" />
                  )}
                  <span>{desktopHost ? "另存为 HTML" : "下载 HTML"}</span>
                </Button>
              </div>
            </div>
          </CardHeader>
          <CardContent className="space-y-3">
            {htmlExportState.exporting && (
              <div className="flex items-center gap-2 rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
                <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
                <span>正在导出单文件离线 HTML 报告...</span>
              </div>
            )}

            {htmlExportState.error && (
              <div className="flex items-center justify-between gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                <span className="flex items-center gap-2">
                  <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                  <span>
                    自动导出 HTML 失败：[{htmlExportState.error.code}] {htmlExportState.error.message}
                  </span>
                </span>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-7 px-2 text-[11px]"
                  onClick={() => result && void runHtmlAutoExport(result)}
                >
                  重试导出
                </Button>
              </div>
            )}

            {htmlExportState.exported && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/8 px-3 py-2 text-xs">
                <div className="flex min-w-0 items-center gap-2 text-emerald-800 dark:text-emerald-200">
                  <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
                  <span className="truncate font-mono" title={htmlExportState.exported.html_path}>
                    {desktopHost
                      ? `已导出报告：${htmlExportState.exported.file_name}`
                      : `已生成离线 HTML 报告：${htmlExportState.exported.file_name}`}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  {desktopHost ? (
                    <>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-7 px-2 text-[11px]"
                        onClick={() => void handleOpenHtmlReport(false)}
                      >
                        <ExternalLink className="h-3 w-3" />
                        <span>打开报告</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 px-2 text-[11px]"
                        onClick={() => void handleOpenHtmlReport(true)}
                      >
                        <FolderOpen className="h-3 w-3" />
                        <span>打开目录</span>
                      </Button>
                    </>
                  ) : (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-7 px-2 text-[11px]"
                      onClick={() => void handleSaveHtmlAs()}
                    >
                      <Download className="h-3 w-3" />
                      <span>下载 HTML 文件</span>
                    </Button>
                  )}
                </div>
              </div>
            )}

            <div className="rounded-md border bg-background/70 p-4">
              {resultViewMode === "rendered" ? (
                <SafeMarkdownView content={result.content} />
              ) : (
                <pre className="font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground">
                  {result.content}
                </pre>
              )}
            </div>
          </CardContent>
        </Card>
      )}
    </div>
  );
}
