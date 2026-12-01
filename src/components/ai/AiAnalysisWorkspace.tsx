import {
  AlertCircle,
  Bot,
  CheckCircle2,
  Copy,
  Eye,
  KeyRound,
  Loader2,
  PlugZap,
  Save,
  Send,
  ShieldAlert,
  ShieldCheck,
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
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  type AiAnalysisConfigDto,
  type AiAnalysisPreviewDto,
  type AiAnalysisResultDto,
  type AiAnalysisTaskKind,
  type AiConnectionTestDto,
  type AiCorpusOptions,
  type AiProviderKind,
  type AppError,
  cancelAiAnalysis,
  type ExportableAccountDto,
  type ExportSessionItemDto,
  getAiAnalysisConfig,
  isDesktopHost,
  listExportableAccounts,
  listExportAccountSessions,
  parseAppError,
  prepareAiAnalysisPreview,
  type PrivacyRedactionConfig,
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
  {
    id: "openai_compatible",
    label: "OpenAI 兼容（BYOK HTTPS）",
    badge: "HTTPS + DPAPI",
    defaultUrl: "https://api.openai.com/v1",
    defaultModel: "gpt-4o-mini",
    hint: "强制 HTTPS 传输，API Key 仅加密存于 ai-api-key.dpapi。",
  },
];

const TASK_OPTIONS: {
  id: AiAnalysisTaskKind;
  label: string;
  desc: string;
}[] = [
  {
    id: "relationship_summary",
    label: "关系摘要",
    desc: "梳理双方定位、沟通风格与核心互动阶段",
  },
  {
    id: "topic_clustering",
    label: "话题聚类",
    desc: "聚合高频讨论主题、脉络与关键结论",
  },
  {
    id: "todo_extraction",
    label: "待办提取",
    desc: "抽取约定时间、待办跟进与未闭环事项",
  },
  {
    id: "sentiment_trend",
    label: "情绪趋势",
    desc: "分析语气基调、情绪起伏与转折点",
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
  const [providerDraft, setProviderDraft] = useState<AiProviderKind>("ollama");
  const [baseUrlDraft, setBaseUrlDraft] = useState("http://127.0.0.1:11434/v1");
  const [modelDraft, setModelDraft] = useState("qwen2.5:7b");
  const [maxTokensDraft, setMaxTokensDraft] = useState(12000);
  const [tempDraft, setTempDraft] = useState(30);
  const [timeoutDraft, setTimeoutDraft] = useState(90);
  const [apiKeyDraft, setApiKeyDraft] = useState("");

  const [savingConfig, setSavingConfig] = useState(false);
  const [configNotice, setConfigNotice] = useState<string | null>(null);
  const [testingConn, setTestingConn] = useState(false);
  const [connResult, setConnResult] = useState<AiConnectionTestDto | null>(null);
  const [configError, setConfigError] = useState<AppError | null>(null);

  const [accounts, setAccounts] = useState<ExportableAccountDto[]>([]);
  const [selectedAccountId, setSelectedAccountId] = useState("");
  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [selectedSessionId, setSelectedSessionId] = useState("");
  const [startDate, setStartDate] = useState("");
  const [endDate, setEndDate] = useState("");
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
      const [cfg, accList] = await Promise.all([
        getAiAnalysisConfig(),
        listExportableAccounts(),
      ]);
      setConfig(cfg);
      setEnabledDraft(cfg.enabled);
      setProviderDraft(cfg.provider);
      setBaseUrlDraft(cfg.base_url);
      setModelDraft(cfg.model);
      setMaxTokensDraft(cfg.max_context_tokens);
      setTempDraft(cfg.temperature_x100);
      setTimeoutDraft(cfg.timeout_secs);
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

  const invalidatePreview = useCallback(() => {
    previewReqSeqRef.current += 1;
    setPreview(null);
    setPreviewConfirmed(false);
    setPreviewError(null);
    setRunError(null);
    setResult(null);
  }, []);

  const isConfigDirty = useMemo(() => {
    if (!config) {
      return false;
    }
    const safeMax = Math.max(0, Math.floor(Number.isFinite(maxTokensDraft) ? maxTokensDraft : 0));
    const safeTemp = Math.max(0, Math.floor(Number.isFinite(tempDraft) ? tempDraft : 0));
    const safeTimeout = Math.max(0, Math.floor(Number.isFinite(timeoutDraft) ? timeoutDraft : 0));
    return (
      enabledDraft !== config.enabled ||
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
    enabledDraft,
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
    if (preset) {
      setBaseUrlDraft(preset.defaultUrl);
      setModelDraft(preset.defaultModel);
    }
    setConnResult(null);
    setConfigNotice(null);
    invalidatePreview();
  };

  const handleSaveConfig = async (clearApiKey = false) => {
    setSavingConfig(true);
    setConfigError(null);
    setConfigNotice(null);
    try {
      const safeMaxTokens = Math.max(
        0,
        Math.floor(Number.isFinite(maxTokensDraft) ? maxTokensDraft : 12000),
      );
      const safeTemp = Math.max(
        0,
        Math.floor(Number.isFinite(tempDraft) ? tempDraft : 30),
      );
      const safeTimeout = Math.max(
        0,
        Math.floor(Number.isFinite(timeoutDraft) ? timeoutDraft : 90),
      );
      const saved = await saveAiAnalysisConfig({
        enabled: enabledDraft,
        provider: providerDraft,
        base_url: baseUrlDraft.trim(),
        model: modelDraft.trim(),
        max_context_tokens: safeMaxTokens,
        temperature_x100: safeTemp,
        timeout_secs: safeTimeout,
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
      if (clearApiKey) {
        setApiKeyDraft("");
        setConfigNotice("已清除 DPAPI 加密保存的 BYOK API Key 并保存配置。");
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

  const handleTestConnection = async () => {
    setTestingConn(true);
    setConfigError(null);
    setConnResult(null);
    try {
      const res = await testAiConnection();
      setConnResult(res);
    } catch (err) {
      setConfigError(parseAppError(err));
    } finally {
      setTestingConn(false);
    }
  };

  const handlePreparePreview = async () => {
    if (!selectedAccountId || previewLoading || running) {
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
    const reqSeq = ++previewReqSeqRef.current;
    setPreviewLoading(true);
    setPreviewError(null);
    setRunError(null);
    setPreviewConfirmed(false);
    setResult(null);
    try {
      const startUnix = startDate
        ? Math.floor(new Date(`${startDate}T00:00:00`).getTime() / 1000)
        : null;
      const endUnix = endDate
        ? Math.floor(new Date(`${endDate}T23:59:59`).getTime() / 1000)
        : null;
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

  return (
    <div className="space-y-5">
      {/* 顶部安全与隐私边界横幅 */}
      <Card
        className={cn(
          config?.enabled
            ? config.is_local_endpoint
              ? "border-emerald-500/35 bg-emerald-500/5"
              : "border-amber-500/40 bg-amber-500/5"
            : "border-border bg-muted/25",
        )}
      >
        <CardContent className="flex flex-wrap items-center justify-between gap-3 py-4 text-xs">
          <div className="flex items-start gap-2.5">
            {config?.enabled && !config.is_local_endpoint ? (
              <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
            ) : (
              <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
            )}
            <div className="space-y-0.5">
              <div className="font-medium text-foreground">
                {!config?.enabled
                  ? "默认关闭保护中：当前零 AI 网络连接"
                  : config.is_local_endpoint
                    ? "已开启 · 本机回环模型推理（数据不离开设备）"
                    : "已开启 · 远端 HTTPS BYOK 推理（发送前必须勾选脱敏预览确认）"}
              </div>
              <div className="text-muted-foreground">
                核心数据层严格零联网；仅您点击「确认发送并开始分析」后，才会向已配置的桌面端推理接口提交已脱敏正文。
                {!desktopHost && " 当前为浏览器合成演示模式，全程仅使用 wxid_synthetic_* 样本且不发起真实请求。"}
              </div>
            </div>
          </div>

          <Badge variant={config?.enabled ? "secondary" : "outline"} className="font-mono">
            {config?.enabled ? `已启用 · ${config.model}` : "默认关闭 (Disabled)"}
          </Badge>
        </CardContent>
      </Card>

      {/* 1. 模型端点与 DPAPI 凭据配置 */}
      <Card>
        <CardHeader className="pb-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-1">
              <CardTitle className="flex items-center gap-2 text-base">
                <Bot className="h-4 w-4 text-primary" />
                <span>1. 模型端点与 BYOK 凭据配置（默认关闭）</span>
              </CardTitle>
              <CardDescription>
                支持本机 Ollama / LM Studio 或自备 HTTPS OpenAI 兼容 API Key（经 Windows DPAPI 独立加密保存）。
              </CardDescription>
            </div>
            <div className="flex items-center gap-2.5 rounded-lg border bg-background px-3 py-1.5">
              <span className="text-xs font-medium">启用 AI 对话分析</span>
              <Switch
                aria-label="启用 AI 对话分析"
                checked={enabledDraft}
                disabled={savingConfig || running}
                onCheckedChange={(checked) => {
                  setEnabledDraft(checked);
                  setConfigNotice(null);
                }}
              />
            </div>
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

          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1">
              <label htmlFor="ai-base-url" className="text-xs font-medium text-muted-foreground">
                Base URL（本机允许 HTTP；非回环地址强制 HTTPS）
              </label>
              <Input
                id="ai-base-url"
                className="font-mono text-xs"
                value={baseUrlDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  setBaseUrlDraft(e.target.value);
                  invalidatePreview();
                }}
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="ai-model-name" className="text-xs font-medium text-muted-foreground">
                模型名称
              </label>
              <Input
                id="ai-model-name"
                className="font-mono text-xs"
                value={modelDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  setModelDraft(e.target.value);
                  invalidatePreview();
                }}
              />
            </div>
          </div>

          <div className="grid gap-3 sm:grid-cols-3">
            <div className="space-y-1">
              <label htmlFor="ai-max-tokens" className="text-xs text-muted-foreground">
                上下文 Token 上限 (1000–128000)
              </label>
              <Input
                id="ai-max-tokens"
                type="number"
                min={1000}
                max={128000}
                value={maxTokensDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  const n = Number(e.target.value);
                  if (Number.isFinite(n)) {
                    setMaxTokensDraft(n);
                    invalidatePreview();
                  }
                }}
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="ai-temp" className="text-xs text-muted-foreground">
                Temperature × 100 (0–200)
              </label>
              <Input
                id="ai-temp"
                type="number"
                min={0}
                max={200}
                value={tempDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  const n = Number(e.target.value);
                  if (Number.isFinite(n)) {
                    setTempDraft(n);
                  }
                }}
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="ai-timeout" className="text-xs text-muted-foreground">
                请求超时（秒，5–600）
              </label>
              <Input
                id="ai-timeout"
                type="number"
                min={5}
                max={600}
                value={timeoutDraft}
                disabled={savingConfig || running}
                onChange={(e) => {
                  const n = Number(e.target.value);
                  if (Number.isFinite(n)) {
                    setTimeoutDraft(n);
                  }
                }}
              />
            </div>
          </div>

          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <label htmlFor="ai-api-key" className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                <KeyRound className="h-3.5 w-3.5" />
                <span>BYOK API Key（本机 Ollama 可留空；保存后仅展示 8 位 SHA-256 指纹）</span>
              </label>
              {config?.has_api_key && (
                <div className="flex items-center gap-2">
                  <Badge variant="secondary" className="font-mono text-[11px]">
                    已加密存储 fp:{config.api_key_fingerprint}
                  </Badge>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={savingConfig || running}
                    onClick={() => void handleSaveConfig(true)}
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    <span>清除密钥</span>
                  </Button>
                </div>
              )}
            </div>
            <Input
              id="ai-api-key"
              type="password"
              className="font-mono text-xs"
              placeholder={
                config?.has_api_key
                  ? "已存在 DPAPI 加密密钥；留空则保持不变，输入新值将覆盖"
                  : "可选输入 sk-...（明文绝不写入 ai-analysis.json）"
              }
              value={apiKeyDraft}
              disabled={savingConfig || running}
              onChange={(e) => setApiKeyDraft(e.target.value)}
            />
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
              <span>当前端点或开关参数有未保存修改，请点击右下角「保存配置」后再测试或发送分析。</span>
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
                <div className="flex flex-wrap gap-1.5">
                  {connResult.models.map((m) => (
                    <button
                      key={m}
                      type="button"
                      onClick={() => {
                        setModelDraft(m);
                        invalidatePreview();
                      }}
                      className="cursor-pointer rounded border bg-background px-2 py-0.5 font-mono text-[11px] hover:border-primary hover:text-primary"
                    >
                      {m}
                    </button>
                  ))}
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
            disabled={testingConn || savingConfig || running}
            onClick={() => void handleTestConnection()}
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
              <div className="space-y-1">
                <label htmlFor="ai-acc-select" className="text-xs text-muted-foreground">
                  目标账号
                </label>
                <select
                  id="ai-acc-select"
                  className="h-9 w-full rounded-md border bg-background px-2.5 text-xs"
                  value={selectedAccountId}
                  disabled={running || previewLoading}
                  onChange={(e) => {
                    setSelectedAccountId(e.target.value);
                    setSelectedSessionId("");
                    invalidatePreview();
                  }}
                >
                  {readyAccounts.map((acc) => (
                    <option key={acc.account_id} value={acc.account_id}>
                      {acc.display_name || acc.account_id}
                    </option>
                  ))}
                </select>
              </div>

              <div className="space-y-1">
                <label htmlFor="ai-session-select" className="text-xs text-muted-foreground">
                  会话范围
                </label>
                <select
                  id="ai-session-select"
                  className="h-9 w-full rounded-md border bg-background px-2.5 text-xs"
                  value={selectedSessionId}
                  disabled={running || previewLoading}
                  onChange={(e) => {
                    setSelectedSessionId(e.target.value);
                    invalidatePreview();
                  }}
                >
                  <option value="">全部主要会话（按预算截取）</option>
                  {sessions.map((s) => (
                    <option key={s.session_id} value={s.session_id}>
                      {formatSessionDisplayTitle(s)}
                    </option>
                  ))}
                </select>
              </div>

              <div className="space-y-1">
                <label htmlFor="ai-start-date" className="text-xs text-muted-foreground">
                  起始日期（可选）
                </label>
                <Input
                  id="ai-start-date"
                  type="date"
                  value={startDate}
                  disabled={running || previewLoading}
                  onChange={(e) => {
                    setStartDate(e.target.value);
                    invalidatePreview();
                  }}
                />
              </div>

              <div className="space-y-1">
                <label htmlFor="ai-end-date" className="text-xs text-muted-foreground">
                  结束日期（可选）
                </label>
                <Input
                  id="ai-end-date"
                  type="date"
                  value={endDate}
                  disabled={running || previewLoading}
                  onChange={(e) => {
                    setEndDate(e.target.value);
                    invalidatePreview();
                  }}
                />
              </div>
            </div>
          )}

          <Separator />

          <div className="space-y-2">
            <div className="text-xs font-medium text-muted-foreground">分析任务类型</div>
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-5">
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
                      "cursor-pointer rounded-lg border p-2.5 text-left transition-colors disabled:opacity-50",
                      active
                        ? "border-primary bg-primary/8"
                        : "border-border bg-background/50 hover:bg-accent/50",
                    )}
                  >
                    <div className="text-xs font-medium">{item.label}</div>
                    <div className="mt-1 text-[11px] leading-snug text-muted-foreground">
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
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
              {REDACTION_FIELDS.map((field) => (
                <div
                  key={field.key}
                  className="flex items-center justify-between gap-2 rounded-lg border bg-background/50 px-3 py-2 text-xs"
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
              {preview.is_local_endpoint ? "本机回环推理" : "远端 HTTPS BYOK 端点"}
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
