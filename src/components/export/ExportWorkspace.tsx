import {
  AlertCircle,
  AlertTriangle,
  Archive,
  Calendar,
  CheckCircle2,
  CheckSquare,
  Clock,
  FileCode2,
  FileJson2,
  FileText,
  Film,
  FolderOpen,
  HardDriveDownload,
  History,
  Image as ImageIcon,
  KeyRound,
  Loader2,
  MessageSquare,
  Monitor,
  Moon,
  RefreshCw,
  Search,
  Smile,
  Sparkles,
  Square,
  Sun,
  UserCircle2,
  Volume2,
  XCircle,
} from "lucide-react";
import type { ComponentType } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AiCorpusOptionsCard,
  parseCustomKeywords,
  sumRedactionHits,
} from "@/components/export/AiCorpusOptionsCard";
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
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  formatByteSize,
  formatMessageTime,
  formatSessionDisplayTitle,
  formatSessionTime,
} from "@/components/viewer/viewerUtils";
import {
  type AiCorpusExportReportDto,
  type AiCorpusOptions,
  type AiCorpusPreviewDto,
  type AppError,
  cancelExport,
  type ExportableAccountDto,
  type ExportMediaOptionsInput,
  type ExportProgressDto,
  type ExportSessionItemDto,
  getDefaultExportDir,
  type HtmlExportReportDto,
  isDesktopHost,
  type JsonExportReportDto,
  listExportableAccounts,
  listExportAccountSessions,
  type MarkdownExportReportDto,
  type OfficeExportFormat,
  type OfficeExportReportDto,
  onExportProgress,
  parseAppError,
  pickDirectory,
  previewAiCorpus,
  runAiCorpusExport,
  runHtmlExport,
  runJsonExport,
  runMarkdownExport,
  runOfficeExport,
  type ThemePreference,
  validateExportCursorPathInput,
  validateExportOutputDirInput,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface ExportWorkspaceProps {
  activeAccountId: string | null;
  defaultTheme?: ThemePreference;
  refreshNonce?: number;
  isActive?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onNavigateToWizard: () => void;
}

type ExportFormatTab =
  | "html"
  | "markdown"
  | "json"
  | "ai_corpus"
  | OfficeExportFormat;

type ExportReportState =
  | { format: "html"; report: HtmlExportReportDto }
  | { format: "markdown"; report: MarkdownExportReportDto }
  | { format: "json"; report: JsonExportReportDto }
  | { format: "ai_corpus"; report: AiCorpusExportReportDto }
  | { format: OfficeExportFormat; report: OfficeExportReportDto };

const OFFICE_FORMAT_TABS: readonly OfficeExportFormat[] = [
  "csv",
  "xlsx",
  "docx",
  "txt",
  "contacts",
];

function isOfficeFormatTab(tab: ExportFormatTab): tab is OfficeExportFormat {
  return (OFFICE_FORMAT_TABS as readonly string[]).includes(tab);
}

const FORMAT_TABS: {
  id: ExportFormatTab;
  label: string;
  badge: string;
  icon: ComponentType<{ className?: string }>;
}[] = [
  {
    id: "html",
    label: "分片 HTML",
    badge: "file:// 直开",
    icon: FileCode2,
  },
  {
    id: "markdown",
    label: "Markdown 归档",
    badge: "笔记 / Git",
    icon: FileText,
  },
  {
    id: "json",
    label: "增量游标 JSON",
    badge: "游标续导",
    icon: FileJson2,
  },
  {
    id: "csv",
    label: "CSV 表格",
    badge: "BOM 防注入",
    icon: FileText,
  },
  {
    id: "xlsx",
    label: "Excel (XLSX)",
    badge: "OOXML 工作簿",
    icon: Archive,
  },
  {
    id: "docx",
    label: "Word (DOCX)",
    badge: "按日排版",
    icon: FileText,
  },
  {
    id: "txt",
    label: "TXT 纯文本",
    badge: "轻量阅读",
    icon: FileText,
  },
  {
    id: "contacts",
    label: "联系人名录",
    badge: "CSV + XLSX",
    icon: UserCircle2,
  },
  {
    id: "ai_corpus",
    label: "AI 语料",
    badge: "脱敏 / JSONL",
    icon: Sparkles,
  },
];

const EXPORT_THEME_OPTIONS: {
  value: ThemePreference;
  label: string;
  icon: ComponentType<{ className?: string }>;
}[] = [
  { value: "system", label: "跟随系统", icon: Monitor },
  { value: "light", label: "浅色", icon: Sun },
  { value: "dark", label: "深色", icon: Moon },
];

type ExportBooleanMediaKey =
  | "include_images"
  | "include_avatars"
  | "include_emojis"
  | "include_voices"
  | "include_videos"
  | "include_files";

const DEFAULT_MEDIA_OPTIONS: ExportMediaOptionsInput = {
  include_images: true,
  include_avatars: true,
  include_emojis: true,
  include_voices: true,
  include_videos: false,
  include_files: false,
  max_single_file_bytes: null,
  max_total_media_bytes: null,
};

const TEXT_ONLY_MEDIA_OPTIONS: ExportMediaOptionsInput = {
  include_images: false,
  include_avatars: false,
  include_emojis: false,
  include_voices: false,
  include_videos: false,
  include_files: false,
  max_single_file_bytes: null,
  max_total_media_bytes: null,
};

function parseOptionalMibLimit(
  rawInput: string,
  label: string,
): { bytes: number | null; error: string | null } {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    return { bytes: null, error: null };
  }
  const mib = Number(trimmed);
  if (!Number.isFinite(mib) || mib <= 0) {
    return { bytes: null, error: `${label} 必须为大于 0 的数字（单位 MiB）。` };
  }
  const bytes = Math.round(mib * 1024 * 1024);
  if (!Number.isSafeInteger(bytes) || bytes <= 0) {
    return { bytes: null, error: `${label} 数值超出安全范围。` };
  }
  return { bytes, error: null };
}

const DEMO_DEFAULT_OUTPUT_DIRS: Record<ExportFormatTab, string> = {
  html: "C:\\ChatFolio\\exports\\html-archive",
  markdown: "C:\\ChatFolio\\exports\\markdown-archive",
  json: "C:\\ChatFolio\\exports\\json-archive",
  csv: "C:\\ChatFolio\\exports\\csv-archive",
  xlsx: "C:\\ChatFolio\\exports\\xlsx-archive",
  docx: "C:\\ChatFolio\\exports\\docx-archive",
  txt: "C:\\ChatFolio\\exports\\txt-archive",
  contacts: "C:\\ChatFolio\\exports\\contacts-directory",
  ai_corpus: "C:\\ChatFolio\\exports\\ai-corpus",
};

const DEFAULT_AI_CORPUS_OPTIONS: AiCorpusOptions = {
  format: "chatml_jsonl",
  session_gap_secs: 1800,
  burst_merge_secs: 120,
  max_turns_per_window: 40,
  min_turns_per_window: 2,
  filter_system_noise: true,
  filter_media_only: true,
  system_prompt: null,
  redaction: {
    redact_phones: true,
    redact_emails: true,
    redact_id_cards: true,
    redact_bank_cards: true,
    redact_wxids: true,
    redact_urls: false,
    anonymize_names: true,
    custom_keywords: [],
  },
};

function joinDirAndFilename(dir: string, fileName: string): string {
  const trimmed = dir.replace(/[\\/]+$/, "");
  const sep = trimmed.includes("\\") || /^[A-Za-z]:/.test(trimmed) ? "\\" : "/";
  return `${trimmed}${sep}${fileName}`;
}

function parseLocalDateStartUnix(dateStr: string): number | null {
  if (!dateStr) {
    return null;
  }
  const [y, m, d] = dateStr.split("-").map(Number);
  if (!y || !m || !d) {
    return null;
  }
  return Math.floor(new Date(y, m - 1, d, 0, 0, 0, 0).getTime() / 1000);
}

function parseLocalDateEndUnix(dateStr: string): number | null {
  if (!dateStr) {
    return null;
  }
  const [y, m, d] = dateStr.split("-").map(Number);
  if (!y || !m || !d) {
    return null;
  }
  return Math.floor(new Date(y, m - 1, d, 23, 59, 59, 999).getTime() / 1000);
}

function parseSinceTimestampInput(raw: string): {
  value: number | null;
  error: string | null;
} {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { value: null, error: null };
  }

  if (/^-?\d+$/.test(trimmed)) {
    const num = Number(trimmed);
    if (!Number.isSafeInteger(num) || num < 0) {
      return {
        value: null,
        error: "Unix 时间戳需为非负整数（秒级，例如 1764319600）。",
      };
    }
    return { value: num, error: null };
  }

  const dateOnlyMatch = /^(\d{4})-(\d{2})-(\d{2})$/.exec(trimmed);
  if (dateOnlyMatch) {
    const y = Number(dateOnlyMatch[1]);
    const m = Number(dateOnlyMatch[2]);
    const d = Number(dateOnlyMatch[3]);
    const localDate = new Date(y, m - 1, d, 0, 0, 0, 0);
    if (
      localDate.getFullYear() !== y ||
      localDate.getMonth() !== m - 1 ||
      localDate.getDate() !== d
    ) {
      return {
        value: null,
        error: "日期不存在，请检查年月日（例如 2026-11-28）。",
      };
    }
    return { value: Math.floor(localDate.getTime() / 1000), error: null };
  }

  const normalizedDateTime =
    trimmed.includes(" ") && !trimmed.includes("T")
      ? trimmed.replace(" ", "T")
      : trimmed;
  const parsedMs = Date.parse(normalizedDateTime);
  if (Number.isFinite(parsedMs) && parsedMs >= 0) {
    return { value: Math.floor(parsedMs / 1000), error: null };
  }

  return {
    value: null,
    error:
      "since 时间格式无效，请输入 Unix 秒级时间戳（如 1764319600）或日期时间（如 2026-11-28 00:00:00）。",
  };
}

function formatExportPhase(phase: string, format: ExportFormatTab): string {
  switch (phase.trim().toLowerCase()) {
    case "preparing":
    case "init":
    case "starting":
      return "正在校验目录与获取账号只读守卫";
    case "exporting_sessions":
      if (format === "contacts") {
        return "正在读取联系人表并写入 CSV/XLSX 名录";
      }
      if (isOfficeFormatTab(format)) {
        return `正在按会话生成 ${format.toUpperCase()} 文档与样式归档`;
      }
      return "正在按会话执行导出归档";
    case "exporting_messages":
    case "exporting":
    case "writing_chunks":
      if (format === "markdown") {
        return "正在生成 Markdown 会话归档与去重媒体资产";
      }
      if (format === "json") {
        return "正在执行增量游标过滤与写入 JSON 消息归档";
      }
      if (format === "ai_corpus") {
        return "正在执行对话切窗、连发合并与隐私脱敏导出";
      }
      if (format === "contacts") {
        return "正在导出离线联系人名录（CSV + XLSX）";
      }
      if (isOfficeFormatTab(format)) {
        return `正在逐会话导出 ${format.toUpperCase()} 消息归档`;
      }
      return "正在写入按月分片与去重媒体资产";
    case "writing_manifest":
    case "finalizing":
      if (format === "markdown") {
        return "正在生成 README.md 总览索引";
      }
      if (format === "json") {
        return "正在生成 manifest.json 与原子落盘游标文件";
      }
      if (format === "ai_corpus" || isOfficeFormatTab(format)) {
        return "正在生成总览索引并原子落盘";
      }
      return "正在生成 manifest.js 与离线浏览壳层";
    case "completed":
    case "done":
      if (format === "markdown") {
        return "Markdown 离线归档导出完成";
      }
      if (format === "json") {
        return "增量游标 JSON 导出完成";
      }
      if (format === "ai_corpus") {
        return "AI 语料脱敏导出完成";
      }
      if (format === "contacts") {
        return "联系人名录导出完成";
      }
      if (isOfficeFormatTab(format)) {
        return `${format.toUpperCase()} 离线归档导出完成`;
      }
      return "离线 HTML 归档导出完成";
    case "cancelled":
      return "导出任务已协作式中止";
    default:
      return phase || "正在执行离线导出";
  }
}

function formatElapsedMs(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) {
    return "—";
  }
  if (ms < 1000) {
    return `${Math.round(ms)} ms`;
  }
  return `${(ms / 1000).toFixed(2)} s`;
}

export function ExportWorkspace({
  activeAccountId,
  defaultTheme = "system",
  refreshNonce = 0,
  isActive = true,
  onBusyChange,
  onNavigateToWizard,
}: ExportWorkspaceProps) {
  const desktopHost = isDesktopHost();
  const accountsReqSeqRef = useRef(0);
  const sessionsReqSeqRef = useRef(0);
  const lastNonEmptyMediaRef = useRef<ExportMediaOptionsInput>({
    ...DEFAULT_MEDIA_OPTIONS,
  });

  const [formatTab, setFormatTab] = useState<ExportFormatTab>("html");

  const [accounts, setAccounts] = useState<ExportableAccountDto[]>([]);
  const [loadingAccounts, setLoadingAccounts] = useState(false);
  const [accountsError, setAccountsError] = useState<AppError | null>(null);
  const [selectedAccountIds, setSelectedAccountIds] = useState<string[]>([]);

  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionsError, setSessionsError] = useState<AppError | null>(null);
  const [selectedSessionIds, setSelectedSessionIds] = useState<string[]>([]);
  const [sessionFilter, setSessionFilter] = useState("");

  const [startDate, setStartDate] = useState("");
  const [endDate, setEndDate] = useState("");
  const startDateInputRef = useRef<DateInputHandle | null>(null);
  const endDateInputRef = useRef<DateInputHandle | null>(null);
  const [mediaOptions, setMediaOptions] = useState<ExportMediaOptionsInput>({
    ...DEFAULT_MEDIA_OPTIONS,
  });
  const [maxSingleFileMbInput, setMaxSingleFileMbInput] = useState("");
  const [maxTotalMediaMbInput, setMaxTotalMediaMbInput] = useState("");
  const [exportTheme, setExportTheme] = useState<ThemePreference>(defaultTheme);

  const [outputDir, setOutputDir] = useState<string>(() =>
    desktopHost ? "" : DEMO_DEFAULT_OUTPUT_DIRS.html,
  );
  const [defaultExportBaseDir, setDefaultExportBaseDir] = useState<string>("");
  const formatTabRef = useRef<ExportFormatTab>(formatTab);
  formatTabRef.current = formatTab;
  const [demoDirNotice, setDemoDirNotice] = useState<string | null>(null);

  // 增量游标 JSON 专属配置与本会话游标记忆
  const [cursorPath, setCursorPath] = useState("");
  const [cursorOutPath, setCursorOutPath] = useState("");
  const [sinceInput, setSinceInput] = useState("");
  const [demoCursorNotice, setDemoCursorNotice] = useState<string | null>(null);
  const [lastJsonCursorOutPath, setLastJsonCursorOutPath] = useState<
    string | null
  >(null);
  const [lastJsonNextSince, setLastJsonNextSince] = useState<number | null>(
    null,
  );

  const [isExporting, setIsExporting] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [exportProgress, setExportProgress] =
    useState<ExportProgressDto | null>(null);
  const [exportReport, setExportReport] = useState<ExportReportState | null>(
    null,
  );
  const [exportError, setExportError] = useState<AppError | null>(null);

  // AI 语料配置与实时脱敏预览状态
  const [aiOptions, setAiOptions] = useState<AiCorpusOptions>(
    DEFAULT_AI_CORPUS_OPTIONS,
  );
  const [aiCustomKeywordsText, setAiCustomKeywordsText] = useState("");
  const [aiPreview, setAiPreview] = useState<AiCorpusPreviewDto | null>(null);
  const [aiPreviewLoading, setAiPreviewLoading] = useState(false);
  const [aiPreviewError, setAiPreviewError] = useState<AppError | null>(null);

  useEffect(() => {
    setExportTheme(defaultTheme);
  }, [defaultTheme]);

  useEffect(() => {
    onBusyChange?.(isExporting);
  }, [isExporting, onBusyChange]);

  useEffect(() => {
    void isActive;
  }, [isActive]);

  useEffect(() => {
    if (!desktopHost) {
      return;
    }
    let cancelled = false;
    void getDefaultExportDir()
      .then((base) => {
        if (cancelled) {
          return;
        }
        const trimmedBase = base.trim();
        if (!trimmedBase) {
          return;
        }
        setDefaultExportBaseDir(trimmedBase);
        setOutputDir((prev) =>
          prev.trim() ? prev : joinDirAndFilename(trimmedBase, formatTabRef.current),
        );
      })
      .catch(() => {
        // 无法获取下载目录时保持空白由用户手动选择
      });
    return () => {
      cancelled = true;
    };
  }, [desktopHost]);

  const loadAccounts = useCallback(async () => {
    const seq = ++accountsReqSeqRef.current;
    setLoadingAccounts(true);
    setAccountsError(null);

    try {
      const list = await listExportableAccounts();
      if (seq !== accountsReqSeqRef.current) {
        return;
      }
      setAccounts(list);

      const readyIds = new Set(
        list.filter((item) => item.has_decrypted_db).map((item) => item.account_id),
      );
      setSelectedAccountIds((prev) => {
        const kept = prev.filter((id) => readyIds.has(id));
        if (kept.length > 0) {
          return kept;
        }
        if (activeAccountId && readyIds.has(activeAccountId)) {
          return [activeAccountId];
        }
        const activeInList = list.find(
          (item) => item.is_active && item.has_decrypted_db,
        );
        if (activeInList) {
          return [activeInList.account_id];
        }
        const firstReady = list.find((item) => item.has_decrypted_db);
        return firstReady ? [firstReady.account_id] : [];
      });
    } catch (err) {
      if (seq !== accountsReqSeqRef.current) {
        return;
      }
      setAccountsError(parseAppError(err));
    } finally {
      if (seq === accountsReqSeqRef.current) {
        setLoadingAccounts(false);
      }
    }
  }, [activeAccountId]);

  useEffect(() => {
    void loadAccounts();
  }, [loadAccounts, refreshNonce]);

  const decryptedAccounts = useMemo(
    () => accounts.filter((item) => item.has_decrypted_db),
    [accounts],
  );

  const validSelectedAccountIds = useMemo(() => {
    const readySet = new Set(decryptedAccounts.map((item) => item.account_id));
    return selectedAccountIds.filter((id) => readySet.has(id));
  }, [decryptedAccounts, selectedAccountIds]);

  const singleSelectedAccountId =
    validSelectedAccountIds.length === 1 ? validSelectedAccountIds[0] : null;

  useEffect(() => {
    const seq = ++sessionsReqSeqRef.current;
    setSessions([]);
    setSessionsError(null);
    setSelectedSessionIds([]);
    setSessionFilter("");

    if (!singleSelectedAccountId) {
      setLoadingSessions(false);
      return;
    }

    setLoadingSessions(true);
    void listExportAccountSessions(singleSelectedAccountId)
      .then((list) => {
        if (seq !== sessionsReqSeqRef.current) {
          return;
        }
        setSessions(list);
      })
      .catch((err: unknown) => {
        if (seq !== sessionsReqSeqRef.current) {
          return;
        }
        setSessionsError(parseAppError(err));
      })
      .finally(() => {
        if (seq === sessionsReqSeqRef.current) {
          setLoadingSessions(false);
        }
      });
  }, [singleSelectedAccountId]);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void onExportProgress((progress) => {
      if (!active) {
        return;
      }
      setExportProgress(progress);
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlisten = fn;
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const filteredSessions = useMemo(() => {
    const q = sessionFilter.trim().toLowerCase();
    if (!q) {
      return sessions;
    }
    return sessions.filter(
      (s) =>
        s.title.toLowerCase().includes(q) ||
        s.session_id.toLowerCase().includes(q),
    );
  }, [sessions, sessionFilter]);

  const dateRangeError = useMemo(() => {
    if (formatTab === "contacts") {
      return null;
    }
    const startUnix = parseLocalDateStartUnix(startDate);
    const endUnix = parseLocalDateEndUnix(endDate);
    if (startUnix !== null && endUnix !== null && startUnix > endUnix) {
      return "起始日期不能晚于结束日期。";
    }
    return null;
  }, [formatTab, startDate, endDate]);

  const outputDirError = useMemo(
    () => validateExportOutputDirInput(outputDir),
    [outputDir],
  );

  const cursorPathError = useMemo(
    () => validateExportCursorPathInput(cursorPath, "输入游标文件路径"),
    [cursorPath],
  );

  const cursorOutPathError = useMemo(
    () => validateExportCursorPathInput(cursorOutPath, "输出游标文件路径"),
    [cursorOutPath],
  );

  const sinceParseResult = useMemo(
    () => parseSinceTimestampInput(sinceInput),
    [sinceInput],
  );

  const singleFileBudget = useMemo(
    () => parseOptionalMibLimit(maxSingleFileMbInput, "单文件体积上限"),
    [maxSingleFileMbInput],
  );

  const totalMediaBudget = useMemo(
    () => parseOptionalMibLimit(maxTotalMediaMbInput, "总媒体体积预算"),
    [maxTotalMediaMbInput],
  );

  const usesRichMediaConfig =
    formatTab === "html" || formatTab === "markdown" || formatTab === "json";

  const isTextOnlyMode =
    !mediaOptions.include_images &&
    !mediaOptions.include_avatars &&
    !mediaOptions.include_emojis &&
    !mediaOptions.include_voices &&
    !mediaOptions.include_videos &&
    !mediaOptions.include_files;

  const hasMediaBudgetError =
    usesRichMediaConfig &&
    !isTextOnlyMode &&
    (Boolean(singleFileBudget.error) || Boolean(totalMediaBudget.error));

  const handleSelectTab = (nextTab: ExportFormatTab) => {
    if (isExporting || nextTab === formatTab) {
      return;
    }
    const prevTab = formatTab;
    setFormatTab(nextTab);
    setExportError(null);
    setDemoDirNotice(null);
    setDemoCursorNotice(null);
    const trimmedOut = outputDir.trim();
    if (!desktopHost) {
      const isDefaultDemoDir = Object.values(DEMO_DEFAULT_OUTPUT_DIRS).includes(
        trimmedOut,
      );
      if (!trimmedOut || isDefaultDemoDir) {
        setOutputDir(DEMO_DEFAULT_OUTPUT_DIRS[nextTab]);
      }
    } else if (defaultExportBaseDir) {
      const prevDefault = joinDirAndFilename(defaultExportBaseDir, prevTab);
      if (!trimmedOut || trimmedOut === prevDefault) {
        setOutputDir(joinDirAndFilename(defaultExportBaseDir, nextTab));
      }
    }
  };

  const handleToggleAccount = (accountId: string) => {
    setSelectedAccountIds((prev) =>
      prev.includes(accountId)
        ? prev.filter((id) => id !== accountId)
        : [...prev, accountId],
    );
  };

  const handleSelectAllDecryptedAccounts = () => {
    setSelectedAccountIds(decryptedAccounts.map((item) => item.account_id));
  };

  const handleSelectActiveOnly = () => {
    const preferred =
      (activeAccountId &&
      decryptedAccounts.some((a) => a.account_id === activeAccountId)
        ? activeAccountId
        : decryptedAccounts.find((a) => a.is_active)?.account_id) ?? null;
    if (preferred) {
      setSelectedAccountIds([preferred]);
    }
  };

  const handleClearAccounts = () => {
    setSelectedAccountIds([]);
  };

  const handleToggleSession = (sessionId: string) => {
    setSelectedSessionIds((prev) =>
      prev.includes(sessionId)
        ? prev.filter((id) => id !== sessionId)
        : [...prev, sessionId],
    );
  };

  const handleSelectVisibleSessions = () => {
    setSelectedSessionIds((prev) => {
      const merged = new Set(prev);
      for (const item of filteredSessions) {
        merged.add(item.session_id);
      }
      return Array.from(merged);
    });
  };

  const handleClearSessions = () => {
    setSelectedSessionIds([]);
  };

  const handleToggleTextOnlyMode = (enabled: boolean) => {
    if (enabled) {
      if (!isTextOnlyMode) {
        lastNonEmptyMediaRef.current = { ...mediaOptions };
      }
      setMediaOptions({ ...TEXT_ONLY_MEDIA_OPTIONS });
      return;
    }
    const previous = lastNonEmptyMediaRef.current;
    const hasAny =
      previous.include_images ||
      previous.include_avatars ||
      previous.include_emojis ||
      previous.include_voices ||
      previous.include_videos ||
      previous.include_files;
    setMediaOptions(
      hasAny ? { ...previous } : { ...DEFAULT_MEDIA_OPTIONS },
    );
  };

  const handleUpdateMediaOption = (
    key: ExportBooleanMediaKey,
    checked: boolean,
  ) => {
    setMediaOptions((prev) => {
      const next = { ...prev, [key]: checked };
      if (
        next.include_images ||
        next.include_avatars ||
        next.include_emojis ||
        next.include_voices ||
        next.include_videos ||
        next.include_files
      ) {
        lastNonEmptyMediaRef.current = { ...next };
      }
      return next;
    });
  };

  const handlePickOutputDir = async () => {
    setExportError(null);
    setDemoDirNotice(null);
    if (!desktopHost) {
      setOutputDir(DEMO_DEFAULT_OUTPUT_DIRS[formatTab]);
      setDemoDirNotice(
        "纯浏览器预览模式无法拉起系统文件夹对话框，已自动填入合成演示输出路径（可手动编辑测试路径校验）。",
      );
      return;
    }

    const dialogTitle =
      formatTab === "html"
        ? "选择离线 HTML 导出目标目录"
        : formatTab === "markdown"
          ? "选择 Markdown 归档导出目标目录"
          : formatTab === "json"
            ? "选择增量游标 JSON 导出目标目录"
            : formatTab === "ai_corpus"
              ? "选择 AI 语料导出目标目录"
              : `选择 ${formatTab.toUpperCase()} 离线导出目标目录`;

    try {
      const picked = await pickDirectory(
        dialogTitle,
        outputDir.trim() || null,
      );
      if (picked) {
        setOutputDir(picked);
      }
    } catch (err) {
      setExportError(parseAppError(err));
    }
  };

  const handlePickCursorFileFromDir = async (target: "input" | "output") => {
    setExportError(null);
    setDemoCursorNotice(null);
    if (!desktopHost) {
      const fallbackDir = outputDir.trim() || DEMO_DEFAULT_OUTPUT_DIRS.json;
      const filled =
        target === "input" && lastJsonCursorOutPath
          ? lastJsonCursorOutPath
          : joinDirAndFilename(fallbackDir, "cursor.json");
      if (target === "input") {
        setCursorPath(filled);
      } else {
        setCursorOutPath(filled);
      }
      setDemoCursorNotice(
        "纯浏览器预览模式已自动填充示例 cursor.json 路径（也可先完成一轮 JSON 导出后点击「沿用上次生成的游标文件」）。",
      );
      return;
    }

    const title =
      target === "input"
        ? "选择包含上次 cursor.json 的目录"
        : "选择新游标文件的保存目录";
    try {
      const picked = await pickDirectory(
        title,
        outputDir.trim() || null,
      );
      if (picked) {
        const joined = joinDirAndFilename(picked, "cursor.json");
        if (target === "input") {
          setCursorPath(joined);
        } else {
          setCursorOutPath(joined);
        }
      }
    } catch (err) {
      setExportError(parseAppError(err));
    }
  };

  const handleRunExport = async () => {
    const hasJsonValidationError =
      formatTab === "json" &&
      (Boolean(cursorPathError) ||
        Boolean(cursorOutPathError) ||
        Boolean(sinceParseResult.error));

    if (
      isExporting ||
      validSelectedAccountIds.length === 0 ||
      Boolean(dateRangeError) ||
      Boolean(outputDirError) ||
      hasMediaBudgetError ||
      hasJsonValidationError
    ) {
      return;
    }

    setIsExporting(true);
    setIsCancelling(false);
    setExportError(null);
    setExportReport(null);
    setExportProgress({
      phase: "preparing",
      account_id: validSelectedAccountIds[0] ?? "",
      session_title: null,
      processed_messages: 0,
      exported_chunks: 0,
      exported_assets: 0,
    });

    try {
      const startTimestamp = parseLocalDateStartUnix(startDate);
      const endTimestamp = parseLocalDateEndUnix(endDate);
      const sessionFilterPayload =
        singleSelectedAccountId && selectedSessionIds.length > 0
          ? selectedSessionIds
          : null;
      const effectiveMedia = usesRichMediaConfig
        ? mediaOptions
        : TEXT_ONLY_MEDIA_OPTIONS;
      const effectiveTextOnly = !usesRichMediaConfig || isTextOnlyMode;
      const mediaPayload: ExportMediaOptionsInput = {
        ...effectiveMedia,
        max_single_file_bytes: effectiveTextOnly ? null : singleFileBudget.bytes,
        max_total_media_bytes: effectiveTextOnly ? null : totalMediaBudget.bytes,
      };

      if (formatTab === "html") {
        const report = await runHtmlExport({
          account_ids: validSelectedAccountIds,
          session_ids: sessionFilterPayload,
          output_dir: outputDir.trim(),
          start_timestamp: startTimestamp,
          end_timestamp: endTimestamp,
          media: mediaPayload,
          theme_default: exportTheme,
        });
        setExportReport({ format: "html", report });
      } else if (formatTab === "markdown") {
        const report = await runMarkdownExport({
          account_ids: validSelectedAccountIds,
          session_ids: sessionFilterPayload,
          output_dir: outputDir.trim(),
          start_timestamp: startTimestamp,
          end_timestamp: endTimestamp,
          media: mediaPayload,
        });
        setExportReport({ format: "markdown", report });
      } else if (formatTab === "json") {
        const report = await runJsonExport({
          account_ids: validSelectedAccountIds,
          session_ids: sessionFilterPayload,
          output_dir: outputDir.trim(),
          start_timestamp: startTimestamp,
          end_timestamp: endTimestamp,
          media: mediaPayload,
          cursor_path: cursorPath.trim() ? cursorPath.trim() : null,
          cursor_out_path: cursorOutPath.trim() ? cursorOutPath.trim() : null,
          since_timestamp: sinceParseResult.value,
        });
        setExportReport({ format: "json", report });
        if (!report.cancelled) {
          setLastJsonCursorOutPath(report.cursor_out_path);
          setLastJsonNextSince(report.global_next_since);
        }
      } else if (formatTab === "ai_corpus") {
        const aiOptionsPayload: AiCorpusOptions = {
          ...aiOptions,
          redaction: {
            ...aiOptions.redaction,
            custom_keywords: parseCustomKeywords(aiCustomKeywordsText),
          },
        };
        const report = await runAiCorpusExport({
          account_ids: validSelectedAccountIds,
          session_ids: sessionFilterPayload,
          output_dir: outputDir.trim(),
          start_timestamp: startTimestamp,
          end_timestamp: endTimestamp,
          options: aiOptionsPayload,
        });
        setExportReport({ format: "ai_corpus", report });
      } else {
        const report = await runOfficeExport({
          format: formatTab,
          account_ids: validSelectedAccountIds,
          session_ids:
            formatTab === "contacts" ? null : sessionFilterPayload,
          output_dir: outputDir.trim(),
          start_timestamp: formatTab === "contacts" ? null : startTimestamp,
          end_timestamp: formatTab === "contacts" ? null : endTimestamp,
          media:
            formatTab === "contacts" ? TEXT_ONLY_MEDIA_OPTIONS : mediaPayload,
        });
        setExportReport({ format: formatTab, report });
      }
    } catch (err) {
      setExportError(parseAppError(err));
    } finally {
      setIsExporting(false);
      setIsCancelling(false);
    }
  };

  const handleCancelExport = async () => {
    if (!isExporting || isCancelling) {
      return;
    }
    setIsCancelling(true);
    try {
      await cancelExport();
    } catch (err) {
      setExportError(parseAppError(err));
      setIsCancelling(false);
    }
  };

  const hasJsonError =
    formatTab === "json" &&
    (Boolean(cursorPathError) ||
      Boolean(cursorOutPathError) ||
      Boolean(sinceParseResult.error));

  const canStartExport =
    !isExporting &&
    !loadingAccounts &&
    validSelectedAccountIds.length > 0 &&
    !dateRangeError &&
    !outputDirError &&
    !hasMediaBudgetError &&
    !hasJsonError;

  const handleRunAiPreview = async () => {
    if (
      aiPreviewLoading ||
      isExporting ||
      validSelectedAccountIds.length === 0 ||
      Boolean(dateRangeError)
    ) {
      return;
    }
    setAiPreviewLoading(true);
    setAiPreviewError(null);
    try {
      const startTimestamp = parseLocalDateStartUnix(startDate);
      const endTimestamp = parseLocalDateEndUnix(endDate);
      const sessionFilterPayload =
        singleSelectedAccountId && selectedSessionIds.length > 0
          ? selectedSessionIds
          : null;
      const aiOptionsPayload: AiCorpusOptions = {
        ...aiOptions,
        redaction: {
          ...aiOptions.redaction,
          custom_keywords: parseCustomKeywords(aiCustomKeywordsText),
        },
      };
      const result = await previewAiCorpus({
        account_ids: validSelectedAccountIds,
        session_ids: sessionFilterPayload,
        start_timestamp: startTimestamp,
        end_timestamp: endTimestamp,
        max_preview_windows: 5,
        options: aiOptionsPayload,
      });
      setAiPreview(result);
    } catch (err) {
      setAiPreviewError(parseAppError(err));
    } finally {
      setAiPreviewLoading(false);
    }
  };

  const progressChunkLabel =
    formatTab === "html"
      ? "已生成分片"
      : formatTab === "markdown"
        ? "已写入文档"
        : formatTab === "ai_corpus"
          ? "已写入窗口"
          : "已写入会话";

  const activeReport =
    exportReport && exportReport.format === formatTab ? exportReport : null;

  return (
    <div className="space-y-5">
      {/* 顶部格式切换 Tab 栏 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex items-center gap-2">
            <Archive className="h-4.5 w-4.5 text-primary" />
            <CardTitle>离线导出</CardTitle>
          </div>
        </CardHeader>
        <CardContent className="pt-0">
          <div
            role="tablist"
            aria-label="导出格式选择"
            className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4"
          >
            {FORMAT_TABS.map((tab) => {
              const Icon = tab.icon;
              const active = formatTab === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  disabled={isExporting}
                  onClick={() => handleSelectTab(tab.id)}
                  className={cn(
                    "flex cursor-pointer items-center justify-between rounded-lg border px-3 py-2.5 text-left text-xs transition-colors disabled:cursor-not-allowed disabled:opacity-60",
                    active
                      ? "border-primary bg-primary/8 font-medium text-foreground"
                      : "bg-background/60 text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                  )}
                >
                  <span className="flex items-center gap-2 truncate">
                    <Icon className="h-4 w-4 shrink-0" />
                    <span className="truncate">{tab.label}</span>
                  </span>
                  <Badge
                    variant={active ? "default" : "secondary"}
                    className="ml-2 shrink-0 px-1.5 py-0 text-[10px]"
                  >
                    {tab.badge}
                  </Badge>
                </button>
              );
            })}
          </div>
        </CardContent>
      </Card>

      {accountsError && (
        <div className="flex items-start justify-between gap-3 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
          <div className="flex items-start gap-2.5">
            <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="space-y-0.5">
              <div className="font-medium">
                [{accountsError.code}] {accountsError.message}
              </div>
              {accountsError.hint && (
                <div className="opacity-90">{accountsError.hint}</div>
              )}
            </div>
          </div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={loadingAccounts}
            onClick={() => void loadAccounts()}
          >
            重试
          </Button>
        </div>
      )}

      {/* 无可导出已解密账号时的引导空态 */}
      {!loadingAccounts && !accountsError && decryptedAccounts.length === 0 ? (
        <Card>
          <CardHeader>
            <div className="flex items-center gap-2.5">
              <KeyRound className="h-5 w-5 text-primary" />
              <CardTitle>暂无已完成解密的可导出账号</CardTitle>
            </div>
            <CardDescription>
              离线导出仅只读访问工作区{" "}
              <code className="font-mono">accounts/&lt;id&gt;/db/</code>{" "}
              中的已解密副本，请先在「引导与账号」绑定密钥并完成首次并行解密。
            </CardDescription>
          </CardHeader>
          <CardContent className="text-xs text-muted-foreground">
            {accounts.length > 0
              ? `当前共发现 ${accounts.length} 个账号，但均尚未完成首次解密初始化。`
              : "当前工作区尚未发现任何账号记录。"}
          </CardContent>
          <CardFooter className="justify-between border-t pt-4">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={loadingAccounts}
              onClick={() => void loadAccounts()}
            >
              <RefreshCw
                className={cn(
                  "h-3.5 w-3.5",
                  loadingAccounts && "animate-spin",
                )}
              />
              <span>重新检查</span>
            </Button>
            <Button type="button" size="sm" onClick={onNavigateToWizard}>
              <KeyRound className="h-3.5 w-3.5" />
              <span>前往引导与账号</span>
            </Button>
          </CardFooter>
        </Card>
      ) : (
        <div className="space-y-5">
          {/* 1. 账号范围与单账号会话选择 */}
          <Card>
            <CardHeader className="pb-3">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                <CardTitle>
                  1. 选择导出账号与会话范围
                </CardTitle>
                <div className="flex flex-wrap items-center gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={
                      isExporting ||
                      loadingAccounts ||
                      decryptedAccounts.length === 0
                    }
                    onClick={handleSelectAllDecryptedAccounts}
                  >
                    <CheckSquare className="h-3.5 w-3.5" />
                    <span>全选已解密 ({decryptedAccounts.length})</span>
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={
                      isExporting ||
                      loadingAccounts ||
                      decryptedAccounts.length === 0
                    }
                    onClick={handleSelectActiveOnly}
                  >
                    <span>仅选当前账号</span>
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={
                      isExporting || validSelectedAccountIds.length === 0
                    }
                    onClick={handleClearAccounts}
                  >
                    <span>清空</span>
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={isExporting || loadingAccounts}
                    onClick={() => void loadAccounts()}
                    title="刷新可导出账号列表"
                  >
                    <RefreshCw
                      className={cn(
                        "h-3.5 w-3.5",
                        loadingAccounts && "animate-spin",
                      )}
                    />
                  </Button>
                </div>
              </div>
            </CardHeader>

            <CardContent className="space-y-4">
              {loadingAccounts && accounts.length === 0 ? (
                <div className="flex items-center gap-2 py-4 text-xs text-muted-foreground">
                  <Loader2 className="h-4 w-4 animate-spin" />
                  <span>正在扫描工作区可导出账号...</span>
                </div>
              ) : (
                <div className="grid gap-2.5 sm:grid-cols-2">
                  {accounts.map((acc) => {
                    const checked = validSelectedAccountIds.includes(
                      acc.account_id,
                    );
                    const disabled = isExporting || !acc.has_decrypted_db;
                    return (
                      <label
                        key={acc.account_id}
                        className={cn(
                          "flex cursor-pointer items-start gap-3.5 rounded-xl border p-4 transition-colors",
                          checked
                            ? "border-primary bg-accent/40"
                            : "bg-background/60 hover:bg-accent/30",
                          disabled && "cursor-not-allowed opacity-60",
                        )}
                      >
                        <input
                          type="checkbox"
                          className="mt-0.5 h-4 w-4 rounded border-input accent-primary"
                          checked={checked}
                          disabled={disabled}
                          onChange={() => handleToggleAccount(acc.account_id)}
                        />
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="truncate text-xs font-medium text-foreground">
                              {acc.display_name}
                            </span>
                            {acc.is_active && (
                              <Badge
                                variant="default"
                                className="px-1.5 py-0 text-[10px]"
                              >
                                当前激活
                              </Badge>
                            )}
                            <Badge
                              variant={
                                acc.has_decrypted_db ? "success" : "secondary"
                              }
                              className="px-1.5 py-0 text-[10px]"
                            >
                              {acc.has_decrypted_db ? "已解密" : "未初始化"}
                            </Badge>
                            {acc.has_decrypted_db && (
                              <Badge
                                variant={
                                  acc.source_available ? "outline" : "warning"
                                }
                                className="px-1.5 py-0 text-[10px]"
                              >
                                {acc.source_available
                                  ? "源目录在线"
                                  : "离线仅副本"}
                              </Badge>
                            )}
                          </div>
                          <div className="truncate font-mono text-[11px] text-muted-foreground">
                            {acc.account_id}
                          </div>
                          <div className="text-[11px] text-muted-foreground">
                            {acc.has_decrypted_db
                              ? acc.last_synced_unix
                                ? `最近同步：${formatMessageTime(acc.last_synced_unix)}`
                                : "已完成首次解密"
                              : "请先前往「引导与账号」完成首次解密后才可导出"}
                          </div>
                        </div>
                      </label>
                    );
                  })}
                </div>
              )}

              {/* 单账号会话精细勾选区域 */}
              <Separator />

              {validSelectedAccountIds.length === 0 && (
                <div className="rounded-md border border-dashed bg-background/40 px-3.5 py-2.5 text-xs text-muted-foreground">
                  请至少勾选 1 个已完成解密的账号以继续配置导出。
                </div>
              )}

              {validSelectedAccountIds.length > 1 && (
                <div className="rounded-md border bg-background/50 px-3.5 py-2.5 text-xs text-muted-foreground">
                  当前已选中{" "}
                  <span className="font-medium text-foreground">
                    {validSelectedAccountIds.length}
                  </span>{" "}
                  个账号：多账号合并导出将导出各账号全部会话，且跨账号自动通过内容{" "}
                  <code className="font-mono">SHA-256</code>{" "}
                  去重共享头像、图片与表情资产。
                </div>
              )}

              {singleSelectedAccountId && formatTab !== "contacts" && (
                <div className="space-y-2.5 rounded-md border bg-background/40 p-3">
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <div className="flex items-center gap-2 text-xs font-medium">
                      <MessageSquare className="h-3.5 w-3.5 text-primary" />
                      <span>
                        单账号会话范围（
                        <code className="font-mono">
                          {singleSelectedAccountId}
                        </code>
                        ）
                      </span>
                      <Badge
                        variant={
                          selectedSessionIds.length > 0
                            ? "default"
                            : "secondary"
                        }
                        className="px-1.5 py-0 text-[10px]"
                      >
                        {selectedSessionIds.length > 0
                          ? `已限定 ${selectedSessionIds.length} / ${sessions.length} 个会话`
                          : `未勾选，默认全部 ${sessions.length} 个会话`}
                      </Badge>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-7 px-2 text-xs"
                        disabled={
                          isExporting ||
                          loadingSessions ||
                          filteredSessions.length === 0
                        }
                        onClick={handleSelectVisibleSessions}
                      >
                        全选当前筛选
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-7 px-2 text-xs"
                        disabled={
                          isExporting || selectedSessionIds.length === 0
                        }
                        onClick={handleClearSessions}
                      >
                        清空（导出全部）
                      </Button>
                    </div>
                  </div>

                  {sessionsError ? (
                    <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                      <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      <div>
                        [{sessionsError.code}] {sessionsError.message}
                        {sessionsError.hint ? ` — ${sessionsError.hint}` : ""}
                      </div>
                    </div>
                  ) : loadingSessions ? (
                    <div className="flex items-center gap-2 py-3 text-xs text-muted-foreground">
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      <span>正在只读加载该账号会话目录...</span>
                    </div>
                  ) : sessions.length === 0 ? (
                    <div className="py-2 text-xs text-muted-foreground">
                      该账号本地会话库暂无会话记录。
                    </div>
                  ) : (
                    <>
                      <div className="relative">
                        <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
                        <Input
                          aria-label="筛选导出会话"
                          className="h-8 pl-8 text-xs"
                          placeholder="按会话标题或 session_id 过滤..."
                          value={sessionFilter}
                          disabled={isExporting}
                          onChange={(e) => setSessionFilter(e.target.value)}
                        />
                      </div>

                      <div className="max-h-56 space-y-1 overflow-y-auto pr-1">
                        {filteredSessions.length === 0 ? (
                          <div className="py-3 text-center text-xs text-muted-foreground">
                            无匹配的会话记录
                          </div>
                        ) : (
                          filteredSessions.map((session) => {
                            const checked = selectedSessionIds.includes(
                              session.session_id,
                            );
                            const title = formatSessionDisplayTitle(session);
                            return (
                              <label
                                key={session.session_id}
                                className={cn(
                                  "flex cursor-pointer items-center justify-between gap-3 rounded border px-2.5 py-1.5 text-xs transition-colors",
                                  checked
                                    ? "border-primary/60 bg-accent/50"
                                    : "bg-background/70 hover:bg-accent/30",
                                  isExporting &&
                                    "cursor-not-allowed opacity-60",
                                )}
                              >
                                <span className="flex min-w-0 items-center gap-2">
                                  <input
                                    type="checkbox"
                                    className="h-3.5 w-3.5 shrink-0 rounded border-input accent-primary"
                                    checked={checked}
                                    disabled={isExporting}
                                    onChange={() =>
                                      handleToggleSession(session.session_id)
                                    }
                                  />
                                  <span className="truncate font-medium text-foreground">
                                    {title}
                                  </span>
                                  <Badge
                                    variant="outline"
                                    className="shrink-0 px-1 py-0 text-[10px]"
                                  >
                                    {session.is_group ? "群聊" : "私聊"}
                                  </Badge>
                                </span>
                                <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
                                  {formatSessionTime(session.last_timestamp)}
                                </span>
                              </label>
                            );
                          })
                        )}
                      </div>
                    </>
                  )}
                </div>
              )}
            </CardContent>
          </Card>

          {/* 2. 时间区间与媒体携带开关（联系人名录仅导出名录表） */}
          <Card>
            <CardHeader className="pb-4">
              <CardTitle>
                {formatTab === "contacts"
                  ? "2. 联系人名录导出说明"
                  : formatTab === "html"
                    ? "2. 时间范围、媒体与外观"
                    : formatTab === "ai_corpus"
                      ? "2. AI 语料时间范围筛选"
                      : "2. 时间范围与媒体选项"}
              </CardTitle>
            </CardHeader>

            <CardContent className="space-y-5">
              {formatTab === "contacts" ? (
                <div className="rounded-lg border bg-background/50 p-3.5 text-xs text-muted-foreground space-y-1.5">
                  <div className="font-medium text-foreground">
                    联系人名录同时产出 contacts.csv（UTF-8 BOM + 公式中和）与 contacts.xlsx（OOXML 工作簿）
                  </div>
                  <p>
                    自动读取所选账号的 <code className="font-mono">contact.db</code> 与会话活跃时间，包含备注、昵称、微信号、联系人类型、折叠群状态与头像关联标记，全程只读绝不外连。
                  </p>
                </div>
              ) : (
                <>
              {/* 时间区间 */}
              <div className="space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="flex items-center gap-2 text-sm font-medium">
                    <Calendar className="h-4 w-4 text-muted-foreground" />
                    <span>时间范围</span>
                  </span>
                  {(startDate || endDate) && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={isExporting}
                      onClick={() => {
                        setStartDate("");
                        setEndDate("");
                      }}
                    >
                      清空日期
                    </Button>
                  )}
                </div>
                <div className="grid gap-4 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <label
                      htmlFor="export-start-date"
                      className="block text-xs font-medium text-muted-foreground"
                    >
                      起始日期
                    </label>
                    <DateInput
                      ref={startDateInputRef}
                      id="export-start-date"
                      ariaLabel="起始日期"
                      value={startDate}
                      disabled={isExporting}
                      onChange={setStartDate}
                      onComplete={() => endDateInputRef.current?.focusYear()}
                    />
                  </div>
                  <div className="space-y-1.5">
                    <label
                      htmlFor="export-end-date"
                      className="block text-xs font-medium text-muted-foreground"
                    >
                      结束日期
                    </label>
                    <DateInput
                      ref={endDateInputRef}
                      id="export-end-date"
                      ariaLabel="结束日期"
                      value={endDate}
                      disabled={isExporting}
                      onChange={setEndDate}
                      onBackspaceFromStart={() =>
                        startDateInputRef.current?.focusDay()
                      }
                    />
                  </div>
                </div>
                {dateRangeError && (
                  <p className="text-xs text-destructive">{dateRangeError}</p>
                )}
              </div>

              {formatTab !== "ai_corpus" && (
                <>
              <Separator />

              {/* 一键纯文本轻量导出 + 4 项媒体开关 */}
              <div className="space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-background/60 px-4 py-3.5">
                  <div className="flex items-center gap-2.5 text-sm font-medium">
                    <span>纯文本轻量导出</span>
                    {isTextOnlyMode && (
                      <Badge
                        variant="secondary"
                        className="px-2 py-0 text-xs"
                      >
                        已启用
                      </Badge>
                    )}
                  </div>
                  <Switch
                    aria-label="纯文本轻量导出"
                    checked={isTextOnlyMode}
                    disabled={isExporting}
                    onCheckedChange={handleToggleTextOnlyMode}
                  />
                </div>

                <div className="grid gap-3.5 sm:grid-cols-2 lg:grid-cols-4">
                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <ImageIcon className="h-4 w-4 text-muted-foreground" />
                      <span>聊天图片</span>
                    </div>
                    <Switch
                      aria-label="包含聊天图片"
                      checked={mediaOptions.include_images}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_images", checked)
                      }
                    />
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <UserCircle2 className="h-4 w-4 text-muted-foreground" />
                      <span>联系人头像</span>
                    </div>
                    <Switch
                      aria-label="包含联系人头像"
                      checked={mediaOptions.include_avatars}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_avatars", checked)
                      }
                    />
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <Smile className="h-4 w-4 text-muted-foreground" />
                      <span>本地表情</span>
                    </div>
                    <Switch
                      aria-label="包含本地表情"
                      checked={mediaOptions.include_emojis}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_emojis", checked)
                      }
                    />
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <Volume2 className="h-4 w-4 text-muted-foreground" />
                      <span>语音 WAV</span>
                    </div>
                    <Switch
                      aria-label="包含语音 WAV"
                      checked={mediaOptions.include_voices}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_voices", checked)
                      }
                    />
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <Film className="h-4 w-4 text-muted-foreground" />
                      <span>原视频文件</span>
                    </div>
                    <Switch
                      aria-label="包含原视频文件"
                      checked={mediaOptions.include_videos}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_videos", checked)
                      }
                    />
                  </div>

                  <div className="flex items-center justify-between gap-3 rounded-xl border bg-background/50 px-4 py-3.5">
                    <div className="flex items-center gap-2 text-sm font-medium">
                      <FileText className="h-4 w-4 text-muted-foreground" />
                      <span>文件附件</span>
                    </div>
                    <Switch
                      aria-label="包含文件附件"
                      checked={mediaOptions.include_files}
                      disabled={isExporting}
                      onCheckedChange={(checked) =>
                        handleUpdateMediaOption("include_files", checked)
                      }
                    />
                  </div>
                </div>

                {!isTextOnlyMode && (
                  <div className="grid gap-4 rounded-xl border bg-background/40 p-4 sm:grid-cols-2">
                    <div className="space-y-1.5">
                      <label
                        htmlFor="export-max-single-file-mb"
                        className="block text-xs font-medium text-muted-foreground"
                      >
                        单文件体积上限 (MiB，留空不限)
                      </label>
                      <Input
                        id="export-max-single-file-mb"
                        type="number"
                        min="1"
                        step="1"
                        placeholder="例如 100"
                        value={maxSingleFileMbInput}
                        disabled={isExporting}
                        onChange={(e) => setMaxSingleFileMbInput(e.target.value)}
                        className={cn(
                          "font-mono text-sm",
                          singleFileBudget.error &&
                            "border-destructive focus-visible:ring-destructive",
                        )}
                      />
                      {singleFileBudget.error && (
                        <p className="text-xs text-destructive">
                          {singleFileBudget.error}
                        </p>
                      )}
                    </div>
                    <div className="space-y-1.5">
                      <label
                        htmlFor="export-max-total-media-mb"
                        className="block text-xs font-medium text-muted-foreground"
                      >
                        总媒体体积预算 (MiB，留空不限)
                      </label>
                      <Input
                        id="export-max-total-media-mb"
                        type="number"
                        min="1"
                        step="1"
                        placeholder="例如 2048"
                        value={maxTotalMediaMbInput}
                        disabled={isExporting}
                        onChange={(e) => setMaxTotalMediaMbInput(e.target.value)}
                        className={cn(
                          "font-mono text-sm",
                          totalMediaBudget.error &&
                            "border-destructive focus-visible:ring-destructive",
                        )}
                      />
                      {totalMediaBudget.error && (
                        <p className="text-xs text-destructive">
                          {totalMediaBudget.error}
                        </p>
                      )}
                    </div>
                  </div>
                )}
              </div>

              {/* 导出 HTML 默认主题（仅 HTML Tab 显示） */}
              {formatTab === "html" && (
                <>
                  <Separator />
                  {(() => {
                    const activeThemeIdx = Math.max(
                      0,
                      EXPORT_THEME_OPTIONS.findIndex(
                        (opt) => opt.value === exportTheme,
                      ),
                    );
                    return (
                      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                        <div className="text-sm font-medium">
                          导出 HTML 默认外观主题
                        </div>
                        <div
                          role="radiogroup"
                          aria-label="导出 HTML 默认外观主题"
                          className="relative inline-grid grid-cols-3 rounded-full border bg-muted/70 p-1"
                        >
                          <span
                            aria-hidden="true"
                            className="pointer-events-none absolute top-1 bottom-1 left-1 w-[calc((100%-0.5rem)/3)] rounded-full bg-card shadow-xs transition-transform duration-200 ease-out"
                            style={{
                              transform: `translateX(${activeThemeIdx * 100}%)`,
                            }}
                          />
                          {EXPORT_THEME_OPTIONS.map((option) => {
                            const Icon = option.icon;
                            const selected = exportTheme === option.value;
                            return (
                              <button
                                key={option.value}
                                type="button"
                                role="radio"
                                aria-checked={selected}
                                disabled={isExporting}
                                onClick={() => setExportTheme(option.value)}
                                className={cn(
                                  "relative z-10 inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-full px-3.5 py-1.5 text-sm transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                                  selected
                                    ? "font-medium text-foreground"
                                    : "text-muted-foreground hover:text-foreground",
                                )}
                              >
                                <Icon className="h-3.5 w-3.5 shrink-0" />
                                <span className="whitespace-nowrap">
                                  {option.label}
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}
                </>
              )}
                </>
              )}
                </>
              )}
            </CardContent>
          </Card>

          {/* AI 语料配置与实时脱敏预览卡片（仅 AI 语料 Tab 显示） */}
          {formatTab === "ai_corpus" && (
            <AiCorpusOptionsCard
              options={aiOptions}
              customKeywordsText={aiCustomKeywordsText}
              preview={aiPreview}
              previewLoading={aiPreviewLoading}
              previewError={aiPreviewError}
              canPreview={
                !loadingAccounts &&
                validSelectedAccountIds.length > 0 &&
                !dateRangeError
              }
              disabled={isExporting}
              onChangeOptions={setAiOptions}
              onChangeCustomKeywordsText={setAiCustomKeywordsText}
              onRunPreview={() => void handleRunAiPreview()}
            />
          )}

          {/* 增量游标配置卡片（仅 JSON Tab 显示） */}
          {formatTab === "json" && (
            <Card>
              <CardHeader className="pb-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <CardTitle className="flex items-center gap-2">
                    <History className="h-4 w-4 text-primary" />
                    <span>3. 增量游标配置</span>
                  </CardTitle>
                  {lastJsonCursorOutPath && (
                    <Badge variant="outline" className="font-mono text-xs">
                      已记录上轮游标
                    </Badge>
                  )}
                </div>
              </CardHeader>

              <CardContent className="space-y-5">
                {/* 上次导出的 cursor.json 路径 */}
                <div className="space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <label
                      htmlFor="export-json-cursor-path"
                      className="text-sm font-medium"
                    >
                      上次游标文件
                    </label>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {lastJsonCursorOutPath && (
                        <Button
                          type="button"
                          variant="secondary"
                          size="sm"
                          disabled={isExporting}
                          onClick={() => {
                            setDemoCursorNotice(null);
                            setCursorPath(lastJsonCursorOutPath);
                          }}
                        >
                          <History className="h-3.5 w-3.5" />
                          <span>沿用上次游标</span>
                        </Button>
                      )}
                      {cursorPath.trim() && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={isExporting}
                          onClick={() => {
                            setDemoCursorNotice(null);
                            setCursorPath("");
                          }}
                        >
                          清空
                        </Button>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-col gap-2 sm:flex-row">
                    <Input
                      id="export-json-cursor-path"
                      className={cn(
                        "font-mono text-sm",
                        cursorPathError &&
                          "border-destructive focus-visible:ring-destructive",
                      )}
                      placeholder="留空全量导出，或填入上次 cursor.json 路径"
                      value={cursorPath}
                      disabled={isExporting}
                      onChange={(e) => {
                        setDemoCursorNotice(null);
                        setCursorPath(e.target.value);
                      }}
                    />
                    <Button
                      type="button"
                      variant="outline"
                      className="shrink-0"
                      disabled={isExporting}
                      onClick={() => void handlePickCursorFileFromDir("input")}
                    >
                      <FolderOpen className="h-4 w-4" />
                      <span>从目录填充</span>
                    </Button>
                  </div>
                  {cursorPathError && (
                    <p className="text-xs text-destructive">{cursorPathError}</p>
                  )}
                </div>

                <Separator />

                {/* 游标输出路径 + since 时间戳 */}
                <div className="grid gap-4 sm:grid-cols-2">
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <label
                        htmlFor="export-json-cursor-out-path"
                        className="text-sm font-medium"
                      >
                        新游标输出路径
                      </label>
                      {cursorOutPath.trim() && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={isExporting}
                          onClick={() => setCursorOutPath("")}
                        >
                          清空
                        </Button>
                      )}
                    </div>
                    <div className="flex gap-2">
                      <Input
                        id="export-json-cursor-out-path"
                        className={cn(
                          "font-mono text-sm",
                          cursorOutPathError &&
                            "border-destructive focus-visible:ring-destructive",
                        )}
                        placeholder="留空默认 <output_dir>\cursor.json"
                        value={cursorOutPath}
                        disabled={isExporting}
                        onChange={(e) => {
                          setDemoCursorNotice(null);
                          setCursorOutPath(e.target.value);
                        }}
                      />
                      <Button
                        type="button"
                        variant="outline"
                        size="icon"
                        className="h-10 w-10 shrink-0"
                        disabled={isExporting}
                        onClick={() =>
                          void handlePickCursorFileFromDir("output")
                        }
                        title="选择目录并填充 cursor.json"
                        aria-label="选择目录并填充 cursor.json"
                      >
                        <FolderOpen className="h-4 w-4" />
                      </Button>
                    </div>
                    {cursorOutPathError && (
                      <p className="text-xs text-destructive">
                        {cursorOutPathError}
                      </p>
                    )}
                  </div>

                  <div className="space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <label
                        htmlFor="export-json-since"
                        className="flex items-center gap-1.5 text-sm font-medium"
                      >
                        <Clock className="h-4 w-4 text-muted-foreground" />
                        <span>起始时间戳 since</span>
                      </label>
                      <div className="flex items-center gap-1.5">
                        {lastJsonNextSince !== null && (
                          <Button
                            type="button"
                            variant="secondary"
                            size="sm"
                            disabled={isExporting}
                            onClick={() =>
                              setSinceInput(String(lastJsonNextSince))
                            }
                          >
                            填入上次 next_since ({lastJsonNextSince})
                          </Button>
                        )}
                        {sinceInput.trim() && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            disabled={isExporting}
                            onClick={() => setSinceInput("")}
                          >
                            清空
                          </Button>
                        )}
                      </div>
                    </div>
                    <Input
                      id="export-json-since"
                      className={cn(
                        "font-mono text-sm",
                        sinceParseResult.error &&
                          "border-destructive focus-visible:ring-destructive",
                      )}
                      placeholder="例如 1764319600 或 2026-11-28 00:00:00"
                      value={sinceInput}
                      disabled={isExporting}
                      onChange={(e) => setSinceInput(e.target.value)}
                    />
                    {sinceParseResult.error ? (
                      <p className="text-xs text-destructive">
                        {sinceParseResult.error}
                      </p>
                    ) : (
                      sinceParseResult.value !== null && (
                        <p className="text-xs text-emerald-700 dark:text-emerald-300">
                          将传入{" "}
                          <code className="font-mono">
                            since_timestamp = {sinceParseResult.value}
                          </code>{" "}
                          （{formatMessageTime(sinceParseResult.value)}）
                        </p>
                      )
                    )}
                  </div>
                </div>

                {demoCursorNotice && (
                  <p className="text-xs text-amber-700 dark:text-amber-300">
                    {demoCursorNotice}
                  </p>
                )}
              </CardContent>
            </Card>
          )}

          {/* 输出目录选择与执行控制 */}
          <Card>
            <CardHeader className="pb-4">
              <CardTitle>
                {formatTab === "json" || formatTab === "ai_corpus"
                  ? "4. 导出目录与执行"
                  : "3. 导出目录与执行"}
              </CardTitle>
            </CardHeader>

            <CardContent className="space-y-4">
              <div className="space-y-2">
                <label
                  htmlFor="export-output-dir"
                  className="text-sm font-medium"
                >
                  导出目录
                </label>
                <div className="flex flex-col gap-2 sm:flex-row">
                  <Input
                    id="export-output-dir"
                    className={cn(
                      "font-mono text-sm",
                      outputDirError &&
                        "border-destructive focus-visible:ring-destructive",
                    )}
                    placeholder={
                      formatTab === "html"
                        ? "例如 D:\\ChatFolioExports\\2026-html"
                        : formatTab === "markdown"
                          ? "例如 D:\\ChatFolioExports\\2026-markdown"
                          : formatTab === "ai_corpus"
                            ? "例如 D:\\ChatFolioExports\\2026-ai-corpus"
                            : formatTab === "contacts"
                              ? "例如 D:\\ChatFolioExports\\2026-contacts"
                              : isOfficeFormatTab(formatTab)
                                ? `例如 D:\\ChatFolioExports\\2026-${formatTab}`
                                : "例如 D:\\ChatFolioExports\\2026-json"
                    }
                    value={outputDir}
                    disabled={isExporting}
                    onChange={(e) => {
                      setDemoDirNotice(null);
                      setOutputDir(e.target.value);
                    }}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    className="shrink-0"
                    disabled={isExporting}
                    onClick={() => void handlePickOutputDir()}
                  >
                    <FolderOpen className="h-4 w-4" />
                    <span>选择目录</span>
                  </Button>
                </div>

                {outputDirError ? (
                  <p className="text-xs text-destructive">{outputDirError}</p>
                ) : (
                  demoDirNotice && (
                    <p className="text-xs text-amber-700 dark:text-amber-300">
                      {demoDirNotice}
                    </p>
                  )
                )}
              </div>

              {/* 实时进度面板 */}
              {isExporting && exportProgress && (
                <div className="space-y-2.5 rounded-md border border-primary/35 bg-primary/5 p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs font-medium">
                    <span className="inline-flex items-center gap-1.5 text-foreground">
                      <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
                      <span>
                        {formatExportPhase(exportProgress.phase, formatTab)}
                      </span>
                    </span>
                    <span className="font-mono text-[11px] text-muted-foreground">
                      {exportProgress.account_id}
                      {exportProgress.session_title
                        ? ` · ${exportProgress.session_title}`
                        : ""}
                    </span>
                  </div>

                  <div className="grid grid-cols-3 gap-2 text-xs">
                    <div className="rounded border bg-background/70 px-2.5 py-1.5">
                      <div className="text-[11px] text-muted-foreground">
                        已处理消息
                      </div>
                      <div className="font-mono font-semibold">
                        {exportProgress.processed_messages.toLocaleString()} 条
                      </div>
                    </div>
                    <div className="rounded border bg-background/70 px-2.5 py-1.5">
                      <div className="text-[11px] text-muted-foreground">
                        {progressChunkLabel}
                      </div>
                      <div className="font-mono font-semibold">
                        {exportProgress.exported_chunks.toLocaleString()} 个
                      </div>
                    </div>
                    <div className="rounded border bg-background/70 px-2.5 py-1.5">
                      <div className="text-[11px] text-muted-foreground">
                        已写入资产
                      </div>
                      <div className="font-mono font-semibold">
                        {exportProgress.exported_assets.toLocaleString()} 个
                      </div>
                    </div>
                  </div>
                </div>
              )}

              {/* 错误提示 */}
              {exportError && (
                <div className="flex items-start gap-2.5 rounded-md border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
                  <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                  <div className="flex-1 space-y-1">
                    <div className="font-medium">
                      [{exportError.code}] {exportError.message}
                    </div>
                    {exportError.hint && (
                      <div className="opacity-90">{exportError.hint}</div>
                    )}
                    {exportError.code === "EXPORT_BUSY" && (
                      <div>
                        <Button
                          type="button"
                          variant="destructive"
                          size="sm"
                          disabled={isCancelling}
                          onClick={() => void handleCancelExport()}
                        >
                          <Square className="h-3 w-3" />
                          <span>{isCancelling ? "正在中止..." : "中止当前后台导出"}</span>
                        </Button>
                      </div>
                    )}
                  </div>
                </div>
              )}
            </CardContent>

            <CardFooter className="flex-wrap justify-between gap-3 border-t pt-4">
              <div className="text-xs text-muted-foreground">
                已选{" "}
                <span className="font-medium text-foreground">
                  {validSelectedAccountIds.length}
                </span>{" "}
                个账号
                {formatTab === "contacts"
                  ? " · 联系人名录导出（CSV + XLSX）"
                  : singleSelectedAccountId && selectedSessionIds.length > 0
                    ? ` · 限定 ${selectedSessionIds.length} 个会话`
                    : " · 全量会话"}
                {formatTab === "contacts"
                  ? ""
                  : formatTab === "ai_corpus"
                    ? " · AI 语料切窗脱敏"
                    : isOfficeFormatTab(formatTab)
                      ? " · 结构化表格/文档"
                      : isTextOnlyMode
                        ? " · 纯文本模式"
                        : " · 含本地媒体资产"}
                {formatTab === "json" &&
                  (cursorPath.trim()
                    ? " · 游标续导"
                    : sinceParseResult.value !== null
                      ? ` · since=${sinceParseResult.value}`
                      : " · 首轮全量")}
              </div>

              <div className="flex items-center gap-2">
                {isExporting && (
                  <Button
                    type="button"
                    variant="destructive"
                    size="sm"
                    disabled={isCancelling}
                    onClick={() => void handleCancelExport()}
                  >
                    {isCancelling ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Square className="h-3.5 w-3.5" />
                    )}
                    <span>{isCancelling ? "正在中止..." : "中止导出"}</span>
                  </Button>
                )}

                <Button
                  type="button"
                  size="sm"
                  disabled={!canStartExport}
                  onClick={() => void handleRunExport()}
                >
                  {isExporting ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <HardDriveDownload className="h-3.5 w-3.5" />
                  )}
                  <span>
                    {isExporting
                      ? "正在导出..."
                      : formatTab === "html"
                        ? "开始离线 HTML 导出"
                        : formatTab === "markdown"
                          ? "开始 Markdown 归档导出"
                          : formatTab === "ai_corpus"
                            ? "开始离线 AI 语料导出"
                            : formatTab === "contacts"
                              ? "开始联系人名录导出"
                              : formatTab === "json"
                                ? "开始增量游标 JSON 导出"
                                : `开始 ${formatTab.toUpperCase()} 导出`}
                  </span>
                </Button>
              </div>
            </CardFooter>
          </Card>

          {/* 完成 / 取消报告 */}
          {activeReport && (
            <ExportReportCard
              reportState={activeReport}
              onReuseJsonCursor={(nextCursorPath) => {
                setDemoCursorNotice(null);
                setCursorPath(nextCursorPath);
              }}
            />
          )}
        </div>
      )}
    </div>
  );
}

interface ExportReportCardProps {
  reportState: ExportReportState;
  onReuseJsonCursor: (cursorOutPath: string) => void;
}

function ExportReportCard({
  reportState,
  onReuseJsonCursor,
}: ExportReportCardProps) {
  const { format, report } = reportState;

  const title = report.cancelled
    ? "离线导出已协作式中止"
    : format === "html"
      ? "离线分片 HTML 归档导出完成"
      : format === "markdown"
        ? "Markdown 离线归档导出完成"
        : format === "json"
          ? "增量游标 JSON 导出完成"
          : format === "ai_corpus"
            ? "离线 AI 语料脱敏导出完成"
            : format === "contacts"
              ? "联系人名录导出完成（CSV + XLSX）"
              : `${format.toUpperCase()} 离线归档导出完成`;

  const description = report.cancelled
    ? format === "json"
      ? "已立即停止导出，目标游标文件保持原样未被覆写；以下为中止前已统计信息。"
      : "已立即停止写入新文件；以下为中止前已落盘的统计信息。"
    : format === "json"
      ? "清单、脱敏会话 JSON、去重资产与增量游标文件已原子落盘。"
      : format === "ai_corpus"
        ? "已按切窗、连发合并与隐私脱敏规则原子落盘离线 AI 语料及清单文件。"
        : "所有归档文件与去重媒体资产已原子落盘。";

  return (
    <Card
      className={cn(
        report.cancelled ? "border-amber-500/40" : "border-emerald-500/40",
      )}
    >
      <CardHeader className="pb-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {report.cancelled ? (
              <XCircle className="h-5 w-5 text-amber-600 dark:text-amber-400" />
            ) : (
              <CheckCircle2 className="h-5 w-5 text-emerald-600 dark:text-emerald-400" />
            )}
            <CardTitle className="text-sm">{title}</CardTitle>
          </div>
          <Badge variant={report.cancelled ? "warning" : "success"}>
            耗时 {formatElapsedMs(report.elapsed_ms)}
          </Badge>
        </div>
        <CardDescription>{description}</CardDescription>
      </CardHeader>

      <CardContent className="space-y-4">
        {/* 完成提示横幅 */}
        {!report.cancelled && format === "html" && (
          <div className="flex items-start gap-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="space-y-1">
              <div className="font-medium">
                可直接双击生成的{" "}
                <code className="font-mono">index.html</code> 在{" "}
                <code className="font-mono">file://</code> 协议下离线浏览
              </div>
              <div className="opacity-90">
                支持 Chrome / Edge / Firefox
                直接打开，内置账号会话导航、本地搜索、合并转发展开、图片灯箱、语音播放与主题切换，无需启动任何本地服务。
              </div>
            </div>
          </div>
        )}

        {!report.cancelled && format === "markdown" && (
          <div className="flex items-start gap-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="space-y-1">
              <div className="font-medium">
                已生成总览索引 <code className="font-mono">README.md</code>{" "}
                与按日期分组会话归档
              </div>
              <div className="opacity-90">
                可直接导入 Obsidian、Typora 或 Git 仓库阅读与检索；所有敏感{" "}
                <code className="font-mono">aes_key</code> 与原始 XML
                节点均已剥离，媒体通过相对路径引用全局去重{" "}
                <code className="font-mono">assets/</code>。
              </div>
            </div>
          </div>
        )}

        {!report.cancelled && format === "json" && (
          <div className="flex flex-col gap-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 sm:flex-row sm:items-center sm:justify-between dark:text-emerald-200">
            <div className="flex items-start gap-2.5">
              <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-1">
                <div className="font-medium">
                  已原子落盘新游标文件，支持下一轮确定性增量续导
                </div>
                <div className="opacity-90">
                  游标按{" "}
                  <code className="font-mono">
                    (timestamp, local_id, shard)
                  </code>{" "}
                  记录各会话精确水位，同秒多条消息续导不重不漏。
                </div>
              </div>
            </div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="shrink-0 border-emerald-600/40 bg-background/80 text-foreground hover:bg-background"
              onClick={() => onReuseJsonCursor(report.cursor_out_path)}
            >
              <History className="h-3.5 w-3.5" />
              <span>用此游标继续下一轮</span>
            </Button>
          </div>
        )}

        {!report.cancelled && format === "ai_corpus" && (
          <div className="flex items-start gap-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="space-y-1">
              <div className="font-medium">
                已原子生成离线 AI 语料（格式：{report.format}），可用于本地微调或 Prompt 上下文注入
              </div>
              <div className="opacity-90">
                所有残余 XML 与 <code className="font-mono">aeskey</code> 均已剥离，仅包含经隐私脱敏后的纯文本轮次，全程零网络外连。
              </div>
            </div>
          </div>
        )}

        {/* 统计格 */}
        <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
          <div className="rounded-md border bg-background/60 px-3 py-2">
            <div className="text-[11px] text-muted-foreground">
              导出账号 / 会话
            </div>
            <div className="mt-0.5 font-mono text-sm font-semibold">
              {report.account_count} 账号 / {report.session_count} 会话
            </div>
          </div>

          {format === "html" && (
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                JSONP 分片 / 总消息数
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {report.chunk_count.toLocaleString()} 分片 /{" "}
                {report.total_messages.toLocaleString()} 条
              </div>
            </div>
          )}

          {(format === "csv" ||
            format === "xlsx" ||
            format === "docx" ||
            format === "txt" ||
            format === "contacts") && (
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                {format === "contacts"
                  ? "导出联系人总数 / 写入文件"
                  : "导出消息总数 / 写入文件"}
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {format === "contacts"
                  ? `${report.contact_count.toLocaleString()} 位联系人 / ${report.files_written} 个文件`
                  : `${report.total_messages.toLocaleString()} 条消息 / ${report.files_written} 个文件`}
              </div>
            </div>
          )}

          {(format === "markdown") && (
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                导出消息总数
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {report.total_messages.toLocaleString()} 条
              </div>
            </div>
          )}

          {format === "json" && (
            <>
              <div className="rounded-md border bg-background/60 px-3 py-2">
                <div className="text-[11px] text-muted-foreground">
                  本轮导出 / 游标跳过条数
                </div>
                <div className="mt-0.5 font-mono text-sm font-semibold">
                  {report.total_messages.toLocaleString()} 导出 /{" "}
                  {report.skipped_by_cursor.toLocaleString()} 跳过
                </div>
              </div>

              <div className="rounded-md border bg-background/60 px-3 py-2">
                <div className="text-[11px] text-muted-foreground">
                  全局推进水位（global_next_since）
                </div>
                <div className="mt-0.5 font-mono text-sm font-semibold">
                  {report.global_next_since !== null
                    ? `${report.global_next_since}`
                    : "null（尚无消息水位）"}
                </div>
                {report.global_next_since !== null && (
                  <div className="text-[11px] text-muted-foreground">
                    {formatMessageTime(report.global_next_since)}
                  </div>
                )}
              </div>
            </>
          )}

          {format === "ai_corpus" && (
            <>
              <div className="rounded-md border bg-background/60 px-3 py-2">
                <div className="text-[11px] text-muted-foreground">
                  对话窗口 / 轮次
                </div>
                <div className="mt-0.5 font-mono text-sm font-semibold">
                  {report.window_count.toLocaleString()} 窗口 /{" "}
                  {report.turn_count.toLocaleString()} 轮次
                </div>
              </div>
              <div className="rounded-md border bg-background/60 px-3 py-2">
                <div className="text-[11px] text-muted-foreground">
                  源消息 / 噪声过滤 / 连发合并
                </div>
                <div className="mt-0.5 font-mono text-xs font-semibold">
                  {report.source_message_count.toLocaleString()} 条 · 滤{" "}
                  {report.filtered_noise_count.toLocaleString()} · 合{" "}
                  {report.merged_burst_count.toLocaleString()}
                </div>
              </div>
              <div className="rounded-md border bg-background/60 px-3 py-2">
                <div className="text-[11px] text-muted-foreground">
                  估算 Token / 写入文件数
                </div>
                <div className="mt-0.5 font-mono text-sm font-semibold">
                  ~{report.estimated_tokens.toLocaleString()} /{" "}
                  {report.files_written.toLocaleString()} 个
                </div>
              </div>
              <div className="rounded-md border bg-background/60 px-3 py-2 sm:col-span-2 lg:col-span-3">
                <div className="text-[11px] text-muted-foreground">
                  隐私脱敏统计（总命中 {sumRedactionHits(report.redaction_stats)} 处）
                </div>
                <div className="mt-0.5 flex flex-wrap gap-2 font-mono text-xs">
                  <span>手机号 {report.redaction_stats.phones_redacted}</span>
                  <span>· 邮箱 {report.redaction_stats.emails_redacted}</span>
                  <span>· 身份证 {report.redaction_stats.id_cards_redacted}</span>
                  <span>· 银行卡 {report.redaction_stats.bank_cards_redacted}</span>
                  <span>· wxid {report.redaction_stats.wxids_redacted}</span>
                  <span>· URL {report.redaction_stats.urls_redacted}</span>
                  <span>· 昵称匿名 {report.redaction_stats.names_anonymized}</span>
                  <span>· 自定义词 {report.redaction_stats.custom_keywords_redacted}</span>
                </div>
              </div>
            </>
          )}

          {format !== "ai_corpus" && format !== "contacts" && (
            <>
          <div className="rounded-md border bg-background/60 px-3 py-2">
            <div className="text-[11px] text-muted-foreground">
              资产写入 / 去重节约
            </div>
            <div className="mt-0.5 font-mono text-sm font-semibold">
              {report.assets_written.toLocaleString()} 写入 /{" "}
              {report.assets_deduplicated.toLocaleString()} 去重节约
            </div>
          </div>

          <div className="rounded-md border bg-background/60 px-3 py-2">
            <div className="text-[11px] text-muted-foreground">
              写入资产总体积
            </div>
            <div className="mt-0.5 font-mono text-sm font-semibold">
              {formatByteSize(report.asset_bytes)}
            </div>
          </div>

          <div
            className={cn(
              "rounded-md border bg-background/60 px-3 py-2",
              format === "json" ? "sm:col-span-2 lg:col-span-3" : "sm:col-span-2",
            )}
          >
            <div className="text-[11px] text-muted-foreground">
              媒体解码与诚实降级明细
            </div>
            <div className="mt-0.5 flex flex-wrap items-center gap-2 font-mono text-xs font-medium">
              <span>成功解码 {report.decoded_media.toLocaleString()}</span>
              <span className="text-muted-foreground">·</span>
              <span
                className={cn(
                  report.fallback_media > 0 &&
                    "text-amber-700 dark:text-amber-300",
                )}
              >
                缩略图降级 {report.fallback_media.toLocaleString()}
              </span>
              <span className="text-muted-foreground">·</span>
              <span
                className={cn(
                  report.missing_media > 0 && "text-muted-foreground",
                )}
              >
                本地缺失 {report.missing_media.toLocaleString()}
              </span>
            </div>
          </div>
            </>
          )}
        </div>

        {/* 产物路径 */}
        <div className="space-y-1.5 rounded-md border bg-background/50 p-3 font-mono text-xs">
          <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
            <span className="shrink-0 text-muted-foreground">输出目录：</span>
            <span className="break-all text-foreground">
              {report.output_dir}
            </span>
          </div>

          {format === "html" && (
            <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
              <span className="shrink-0 text-muted-foreground">
                入口文件：
              </span>
              <span className="break-all text-foreground">
                {report.index_html_path}
              </span>
            </div>
          )}

          {(format === "csv" ||
            format === "xlsx" ||
            format === "docx" ||
            format === "txt" ||
            format === "contacts") && (
            <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
              <span className="shrink-0 text-muted-foreground">
                主索引文件（index_path）：
              </span>
              <span className="break-all text-foreground">
                {report.index_path}
              </span>
            </div>
          )}

          {format === "markdown" && (
            <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
              <span className="shrink-0 text-muted-foreground">
                总览索引（readme_path）：
              </span>
              <span className="break-all text-foreground">
                {report.readme_path}
              </span>
            </div>
          )}

          {format === "ai_corpus" && (
            <>
              <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
                <span className="shrink-0 text-muted-foreground">
                  主语料入口（primary_output_path）：
                </span>
                <span className="break-all text-foreground">
                  {report.primary_output_path}
                </span>
              </div>
              <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
                <span className="shrink-0 text-muted-foreground">
                  清单文件（manifest_path）：
                </span>
                <span className="break-all text-foreground">
                  {report.manifest_path}
                </span>
              </div>
            </>
          )}

          {format === "json" && (
            <>
              <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
                <span className="shrink-0 text-muted-foreground">
                  清单文件（manifest_path）：
                </span>
                <span className="break-all text-foreground">
                  {report.manifest_path}
                </span>
              </div>
              <div className="flex flex-col gap-0.5 sm:flex-row sm:items-center sm:gap-2">
                <span className="shrink-0 text-muted-foreground">
                  输出游标（cursor_out_path）：
                </span>
                <span className="break-all text-foreground">
                  {report.cursor_out_path}
                </span>
              </div>
            </>
          )}
        </div>

        {/* 注意事项 / 降级列表 */}
        {report.warnings.length > 0 && (
          <div className="space-y-1.5 rounded-md border border-amber-500/35 bg-amber-500/10 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
            <div className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              <span>注意事项与降级说明（{report.warnings.length}）</span>
            </div>
            <ul className="list-disc space-y-1 pl-5 opacity-95">
              {report.warnings.map((warning, idx) => (
                <li key={`${idx}-${warning}`}>{warning}</li>
              ))}
            </ul>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
