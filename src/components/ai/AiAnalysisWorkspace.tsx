import {
  AlertCircle,
  Bot,
  Check,
  CheckCircle2,
  ChevronDown,
  Copy,
  Eye,
  HelpCircle,
  KeyRound,
  Loader2,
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
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  parseCustomKeywords,
  sumRedactionHits,
} from "@/components/export/AiCorpusOptionsCard";
import { formatSessionDisplayTitle } from "@/components/viewer/viewerUtils";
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
  type ExportSessionItemDto,
  getAiAnalysisConfig,
  getAiModelCatalog,
  isDesktopHost,
  listExportableAccounts,
  listExportAccountSessions,
  parseAppError,
  prepareAiAnalysisPreview,
  type PrivacyRedactionConfig,
  refreshAiModelCatalog,
  runAiAnalysis,
  saveAiAnalysisConfig,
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

const TASK_OPTIONS: {
  id: AiAnalysisTaskKind;
  label: string;
  desc: string;
}[] = [
  {
    id: "relationship_summary",
    label: "关系摘要",
    desc: "梳理关系定位、沟通风格与核心阶段",
  },
  {
    id: "topic_clustering",
    label: "话题聚类",
    desc: "聚合高频讨论主题、脉络与关键结论",
  },
  {
    id: "todo_extraction",
    label: "待办提取",
    desc: "提取约定时间、待办与未闭环跟进项",
  },
  {
    id: "sentiment_trend",
    label: "情绪趋势",
    desc: "分析语气基调、情绪起伏与关键转折",
  },
  {
    id: "custom_qa",
    label: "自定义问答",
    desc: "围绕脱敏后的对话历史回答指定问题",
  },
];

const DEFAULT_REDACTION: PrivacyRedactionConfig = {
  redact_phones: true,
  redact_emails: true,
  redact_id_cards: true,
  redact_bank_cards: true,
  redact_wxids: true,
  redact_urls: true,
  anonymize_names: true,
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
  system_prompt: null,
  redaction: DEFAULT_REDACTION,
};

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
  const [configError, setConfigError] = useState<AppError | null>(null);
  const modelPickerRef = useRef<HTMLDivElement | null>(null);
  const autoRefreshAttemptedRef = useRef(false);

  const [accounts, setAccounts] = useState<ExportableAccountDto[]>([]);
  const [selectedAccountId, setSelectedAccountId] = useState("");
  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [selectedSessionId, setSelectedSessionId] = useState("");
  const [startDate, setStartDate] = useState("");
  const [endDate, setEndDate] = useState("");
  const startDateInputRef = useRef<DateInputHandle | null>(null);
  const endDateInputRef = useRef<DateInputHandle | null>(null);
  const [task, setTask] = useState<AiAnalysisTaskKind>("relationship_summary");
  const [customQuestion, setCustomQuestion] = useState("");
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
            setSelectedSessionId("");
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

  const invalidatePreview = useCallback(() => {
    previewReqSeqRef.current += 1;
    setPreview(null);
    setPreviewConfirmed(false);
    setPreviewError(null);
    setRunError(null);
    setResult(null);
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

  const handleSaveConfig = async (clearApiKey = false) => {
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
    } catch (err) {
      setConfigError(parseAppError(err));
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
      setConfigError(parseAppError(err));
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
        redaction: {
          ...redaction,
          custom_keywords: parseCustomKeywords(customKeywordsText),
        },
      };
      const res = await prepareAiAnalysisPreview({
        account_ids: [selectedAccountId],
        session_ids: selectedSessionId ? [selectedSessionId] : null,
        start_timestamp: startUnix,
        end_timestamp: endUnix,
        task,
        custom_question: task === "custom_qa" ? customQuestion : null,
        options,
      });
      if (reqSeq !== previewReqSeqRef.current) {
        return;
      }
      setPreview(res);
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

  const handleRunAnalysis = async () => {
    if (!preview || !previewConfirmed || running) {
      return;
    }
    setRunning(true);
    setCancelling(false);
    setRunError(null);
    setCopiedResult(false);
    try {
      const res = await runAiAnalysis({
        confirmed_preview_hash: preview.preview_hash,
      });
      setResult(res);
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
  const draftIsLocalEndpoint =
    providerDraft !== "openai_compatible" || isLoopbackBaseUrl(baseUrlDraft);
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

      {/* 1. 模型端点与 DPAPI 凭据配置 */}
      <Card>
        <CardHeader className="pb-4">
          <div className="space-y-1">
            <CardTitle className="flex items-center gap-2 text-base">
              <Bot className="h-4 w-4 text-primary" />
              <span>1. 模型端点与密钥配置</span>
            </CardTitle>
            <CardDescription>
              默认接入 OpenAI 兼容 HTTPS 接口，也支持切换至本机 Ollama / LM Studio（API Key 经 Windows DPAPI 独立加密保存）。
            </CardDescription>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          <div className="grid gap-2.5 sm:grid-cols-3">
            {PROVIDER_PRESETS.map((preset) => {
              const active = providerDraft === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  disabled={savingConfig || running}
                  onClick={() => handleSelectProvider(preset.id)}
                  className={cn(
                    "cursor-pointer rounded-lg border p-3 text-left transition-colors disabled:opacity-50",
                    active
                      ? "border-primary bg-primary/8"
                      : "border-border bg-background/50 hover:bg-accent/50",
                  )}
                >
                  <div className="flex items-center justify-between gap-1 text-sm font-medium">
                    <span>{preset.label}</span>
                    <Badge variant={active ? "default" : "outline"} className="text-[10px]">
                      {preset.badge}
                    </Badge>
                  </div>
                  <div className="mt-1 text-xs text-muted-foreground">{preset.hint}</div>
                </button>
              );
            })}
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
                onChange={(e) => setApiKeyDraft(e.target.value)}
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

          {connResult && (
            <div className="space-y-2 rounded-md border bg-background/60 p-3 text-xs">
              <div className="flex items-center justify-between gap-2 font-medium">
                <span>{connResult.message}</span>
                <span className="font-mono text-muted-foreground">{connResult.elapsed_ms} ms</span>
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
            <span>测试连通性</span>
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={savingConfig || running}
            onClick={() => void handleSaveConfig(false)}
          >
            {savingConfig ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Save className="h-3.5 w-3.5" />
            )}
            <span>保存配置</span>
          </Button>
        </CardFooter>
      </Card>

      {/* 2. 选择分析对象、分析任务与隐私脱敏规则 */}
      <Card>
        <CardHeader className="pb-4">
          <CardTitle className="flex items-center gap-2 text-base">
            <Sparkles className="h-4 w-4 text-primary" />
            <span>2. 选择对话窗口、分析任务与脱敏规则</span>
          </CardTitle>
          <CardDescription>
            此步骤纯本地运行（零网络），先在工作区只读数据库中完成隐私脱敏与 Token 预算估算。
          </CardDescription>
        </CardHeader>

        <CardContent className="space-y-4">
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
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
              <div className="space-y-1.5">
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
                    setSelectedSessionId("");
                    invalidatePreview();
                  }}
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="ai-session-select"
                  className="block text-xs font-medium text-muted-foreground"
                >
                  会话范围
                </label>
                <Select
                  id="ai-session-select"
                  ariaLabel="选择会话范围"
                  value={selectedSessionId}
                  disabled={running || previewLoading}
                  options={[
                    { value: "", label: "全部主要会话（按预算截取）" },
                    ...sessions.map(
                      (s): SelectOption => ({
                        value: s.session_id,
                        label: formatSessionDisplayTitle(s),
                      }),
                    ),
                  ]}
                  onChange={(val) => {
                    setSelectedSessionId(val);
                    invalidatePreview();
                  }}
                />
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="ai-start-date"
                  className="block text-xs font-medium text-muted-foreground"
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

              <div className="space-y-1.5">
                <label
                  htmlFor="ai-end-date"
                  className="block text-xs font-medium text-muted-foreground"
                >
                  结束日期（可选）
                </label>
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

          <Separator />

          <div className="space-y-2">
            <div className="text-xs font-medium text-muted-foreground">分析任务类型</div>
            <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-5">
              {TASK_OPTIONS.map((item) => {
                const active = task === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    disabled={running || previewLoading}
                    onClick={() => {
                      setTask(item.id);
                      invalidatePreview();
                    }}
                    className={cn(
                      "flex cursor-pointer flex-col justify-start rounded-lg border p-3 text-left transition-colors disabled:opacity-50",
                      active
                        ? "border-primary bg-primary/8"
                        : "border-border bg-background/50 hover:bg-accent/50",
                    )}
                  >
                    <div className="text-xs font-medium text-foreground">{item.label}</div>
                    <div className="mt-1 text-[11px] leading-relaxed text-muted-foreground">
                      {item.desc}
                    </div>
                  </button>
                );
              })}
            </div>
            {task === "custom_qa" && (
              <Input
                placeholder="输入你想问这段聊天记录的问题，例如：双方最终确定的交付时间和分工是什么？"
                value={customQuestion}
                disabled={running || previewLoading}
                onChange={(e) => {
                  setCustomQuestion(e.target.value);
                  invalidatePreview();
                }}
              />
            )}
          </div>

          <Separator />

          <div className="space-y-2.5">
            <div className="text-xs font-medium text-muted-foreground">
              发送前强制本地隐私脱敏开关
            </div>
            <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
              {REDACTION_FIELDS.map((field) => (
                <div
                  key={field.key}
                  className="flex h-10 items-center justify-between gap-2 rounded-lg border bg-background/50 px-3 text-xs"
                >
                  <span>{field.label}</span>
                  <Switch
                    aria-label={field.label}
                    checked={redaction[field.key]}
                    disabled={running || previewLoading}
                    onCheckedChange={(checked) => {
                      setRedaction((prev) => ({ ...prev, [field.key]: checked }));
                      invalidatePreview();
                    }}
                  />
                </div>
              ))}
            </div>
            <Input
              placeholder="额外自定义敏感词（英文/中文逗号分隔，将统一替换为 [已脱敏]）"
              value={customKeywordsText}
              disabled={running || previewLoading}
              onChange={(e) => {
                setCustomKeywordsText(e.target.value);
                invalidatePreview();
              }}
            />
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

        <CardFooter className="justify-end border-t pt-4">
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={!selectedAccountId || previewLoading || running}
            onClick={() => void handlePreparePreview()}
          >
            {previewLoading ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Eye className="h-3.5 w-3.5" />
            )}
            <span>生成脱敏预览与 Token 估算</span>
          </Button>
        </CardFooter>
      </Card>

      {/* 3. 发送前强制脱敏预览确认区 */}
      {preview && (
        <Card className="border-primary/35">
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
              <Badge variant="outline">手机号 {preview.redaction_stats.phones_redacted}</Badge>
              <Badge variant="outline">邮箱 {preview.redaction_stats.emails_redacted}</Badge>
              <Badge variant="outline">身份证 {preview.redaction_stats.id_cards_redacted}</Badge>
              <Badge variant="outline">银行卡 {preview.redaction_stats.bank_cards_redacted}</Badge>
              <Badge variant="outline">wxid {preview.redaction_stats.wxids_redacted}</Badge>
              <Badge variant="outline">URL {preview.redaction_stats.urls_redacted}</Badge>
              <Badge variant="outline">昵称匿名 {preview.redaction_stats.names_anonymized}</Badge>
              <Badge variant="outline">自定义词 {preview.redaction_stats.custom_keywords_redacted}</Badge>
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

          <CardFooter className="justify-end gap-2 border-t pt-4">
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
          </CardFooter>
        </Card>
      )}

      {/* 4. 分析结果纯文本安全展示 */}
      {result && (
        <Card className="border-emerald-500/35">
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="flex items-center gap-2 text-base">
                <CheckCircle2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                <span>分析结果（{result.model}）</span>
              </CardTitle>
              <div className="flex items-center gap-2">
                <Badge variant="secondary" className="font-mono text-[11px]">
                  耗时 {result.elapsed_ms} ms
                  {result.total_tokens != null ? ` · Tokens ${result.total_tokens}` : ""}
                </Badge>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => void handleCopyResult()}
                >
                  <Copy className="h-3.5 w-3.5" />
                  <span>{copiedResult ? "已复制" : "复制结果"}</span>
                </Button>
              </div>
            </div>
          </CardHeader>
          <CardContent>
            <div className="rounded-md border bg-background/70 p-4 text-sm leading-relaxed whitespace-pre-wrap break-words">
              {result.content}
            </div>
          </CardContent>
        </Card>
      )}
    </div>
  );
}
