import {
  AlertCircle,
  ArrowUpRight,
  Calendar,
  Check,
  ChevronDown,
  ChevronUp,
  Database,
  Filter,
  FilterX,
  KeyRound,
  Loader2,
  MessageSquare,
  MoreHorizontal,
  RefreshCw,
  RotateCw,
  Search,
  ShieldAlert,
  Square,
  User,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
import {
  formatByteSize,
  formatMessageTime,
  formatSessionDisplayTitle,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  cancelFtsIndex,
  type FtsIndexProgressDto,
  type FtsSearchHitDto,
  type FtsSortBy,
  type FtsStatusDto,
  type FtsSyncSummaryDto,
  getFtsStatus,
  listViewerSessions,
  onFtsIndexProgress,
  parseAppError,
  searchFtsMessages,
  syncFtsIndex,
  type ViewerSessionDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface FtsJumpTargetInput {
  sessionId: string;
  timestamp: number;
  localId: number;
  shard: string;
}

export interface FtsSearchWorkspaceProps {
  activeAccountId: string | null;
  onNavigateToWizard: () => void;
  onJumpToMessage: (target: FtsJumpTargetInput) => void;
}

const SEARCH_PAGE_SIZE = 30;

const KIND_OPTIONS: { value: string; label: string }[] = [
  { value: "", label: "全部消息类型" },
  { value: "text", label: "文本消息 (text)" },
  { value: "quote", label: "引用回复 (quote)" },
  { value: "link", label: "分享链接 (link)" },
  { value: "file", label: "文件附件 (file)" },
  { value: "merged_forward", label: "合并转发 (merged_forward)" },
  { value: "voice", label: "语音转文字 (voice)" },
  { value: "system", label: "系统消息 (system)" },
  { value: "red_packet", label: "微信红包 (red_packet)" },
  { value: "transfer", label: "转账记录 (transfer)" },
  { value: "call", label: "音视频通话 (call)" },
  { value: "location", label: "位置信息 (location)" },
  { value: "mini_program", label: "小程序 (mini_program)" },
  { value: "emoji", label: "表情元数据 (emoji)" },
  { value: "unknown", label: "未识别类型 (unknown)" },
];

const KIND_LABEL_MAP: Readonly<Record<string, string>> = {
  text: "文本",
  quote: "引用",
  link: "链接",
  file: "文件",
  merged_forward: "合并转发",
  system: "系统",
  red_packet: "红包",
  transfer: "转账",
  call: "通话",
  location: "位置",
  mini_program: "小程序",
  emoji: "表情",
  image: "图片",
  voice: "语音",
  video: "视频",
  unknown: "未知类型",
};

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

function formatProgressPhase(phase: string): string {
  switch (phase.trim().toLowerCase()) {
    case "rebuilding":
      return "正在全量重建索引";
    case "incremental":
      return "正在增量追加索引";
    case "committing":
      return "正在提交索引事务";
    case "finalizing":
      return "正在校验并切换索引库";
    default:
      return phase || "正在构建索引";
  }
}

interface FilterSelectOption {
  value: string;
  label: string;
}

function FilterSelect({
  id,
  value,
  options,
  onChange,
}: {
  id: string;
  value: string;
  options: FilterSelectOption[];
  onChange: (value: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const currentLabel =
    options.find((opt) => opt.value === value)?.label ?? options[0]?.label ?? "";

  useEffect(() => {
    if (!open) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(event.target as Node)
      ) {
        setOpen(false);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  return (
    <div ref={containerRef} className="relative">
      <button
        id={id}
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
        className="flex h-10 w-full cursor-pointer items-center justify-between gap-2 rounded-lg border border-input bg-card px-3.5 text-left text-sm text-foreground shadow-xs transition-colors hover:bg-accent/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className="truncate">{currentLabel}</span>
        <ChevronDown
          className={cn(
            "h-4 w-4 shrink-0 text-muted-foreground transition-transform duration-150",
            open && "rotate-180",
          )}
        />
      </button>

      {open && (
        <div
          role="listbox"
          className="absolute left-0 z-30 mt-1.5 max-h-64 w-full min-w-[10rem] overflow-y-auto rounded-lg border bg-popover p-1 text-popover-foreground shadow-lg"
        >
          {options.map((opt) => {
            const selected = opt.value === value;
            return (
              <button
                key={opt.value || "__all__"}
                type="button"
                role="option"
                aria-selected={selected}
                onClick={() => {
                  setOpen(false);
                  onChange(opt.value);
                }}
                className={cn(
                  "flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent",
                  selected && "bg-accent/60 font-medium",
                )}
              >
                <span className="truncate">{opt.label}</span>
                {selected && <Check className="h-3.5 w-3.5 shrink-0 text-primary" />}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

export function FtsSearchWorkspace({
  activeAccountId,
  onNavigateToWizard,
  onJumpToMessage,
}: FtsSearchWorkspaceProps) {
  const accountSeqRef = useRef(0);
  const searchReqSeqRef = useRef(0);

  const [status, setStatus] = useState<FtsStatusDto | null>(null);
  const [statusLoading, setStatusLoading] = useState(false);
  const [statusError, setStatusError] = useState<AppError | null>(null);

  const [isSyncing, setIsSyncing] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [syncProgress, setSyncProgress] = useState<FtsIndexProgressDto | null>(
    null,
  );
  const [syncSummary, setSyncSummary] = useState<FtsSyncSummaryDto | null>(null);
  const [syncError, setSyncError] = useState<AppError | null>(null);

  const [sessions, setSessions] = useState<ViewerSessionDto[]>([]);

  const [queryInput, setQueryInput] = useState("");
  const [submittedQuery, setSubmittedQuery] = useState("");
  const [selectedSessionId, setSelectedSessionId] = useState("");
  const [senderQuery, setSenderQuery] = useState("");
  const [selectedKind, setSelectedKind] = useState("");
  const [startDate, setStartDate] = useState("");
  const [endDate, setEndDate] = useState("");
  const [sortBy, setSortBy] = useState<FtsSortBy>("timestamp_desc");
  const [showFilters, setShowFilters] = useState(false);
  const [showIndexMenu, setShowIndexMenu] = useState(false);
  const indexMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!showIndexMenu) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        indexMenuRef.current &&
        !indexMenuRef.current.contains(event.target as Node)
      ) {
        setShowIndexMenu(false);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setShowIndexMenu(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [showIndexMenu]);

  const [hits, setHits] = useState<FtsSearchHitDto[]>([]);
  const [totalHits, setTotalHits] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [hasSearched, setHasSearched] = useState(false);
  const [isSearching, setIsSearching] = useState(false);
  const [isLoadingMore, setIsLoadingMore] = useState(false);
  const [searchError, setSearchError] = useState<AppError | null>(null);

  const loadStatusAndSessions = useCallback(async () => {
    const seq = accountSeqRef.current;
    setStatusLoading(true);
    setStatusError(null);

    if (!activeAccountId) {
      setStatus(null);
      setSessions([]);
      setStatusLoading(false);
      return;
    }

    try {
      const ftsStatus = await getFtsStatus(activeAccountId);
      if (seq !== accountSeqRef.current) {
        return;
      }
      setStatus(ftsStatus);

      if (ftsStatus.has_decrypted_db) {
        try {
          const sessionList = await listViewerSessions(null);
          if (seq === accountSeqRef.current) {
            setSessions(sessionList);
          }
        } catch {
          // 会话列表加载失败不阻塞搜索主工作区
        }
      } else {
        setSessions([]);
      }
    } catch (err) {
      if (seq !== accountSeqRef.current) {
        return;
      }
      setStatusError(parseAppError(err));
    } finally {
      if (seq === accountSeqRef.current) {
        setStatusLoading(false);
      }
    }
  }, [activeAccountId]);

  // 账号变化时重置状态、结果与请求序号
  useEffect(() => {
    accountSeqRef.current += 1;
    searchReqSeqRef.current += 1;
    setStatus(null);
    setStatusError(null);
    setSyncProgress(null);
    setSyncSummary(null);
    setSyncError(null);
    setIsSyncing(false);
    setIsCancelling(false);
    setHits([]);
    setTotalHits(0);
    setHasMore(false);
    setHasSearched(false);
    setSubmittedQuery("");
    setSearchError(null);
    setSelectedSessionId("");

    void loadStatusAndSessions();
  }, [activeAccountId, loadStatusAndSessions]);

  // 订阅索引构建进度事件
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void onFtsIndexProgress((progress) => {
      if (!active) {
        return;
      }
      const targetAccount = status?.account_id ?? activeAccountId;
      if (targetAccount && progress.account_id !== targetAccount) {
        return;
      }
      setSyncProgress(progress);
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
  }, [activeAccountId, status?.account_id]);

  const dateRangeError = useMemo(() => {
    const startTs = parseLocalDateStartUnix(startDate);
    const endTs = parseLocalDateEndUnix(endDate);
    if (startTs !== null && endTs !== null && startTs > endTs) {
      return "开始日期不能晚于结束日期。";
    }
    return null;
  }, [startDate, endDate]);

  const executeSearch = useCallback(
    async (opts: {
      query: string;
      offset: number;
      append: boolean;
      sessionId: string;
      sender: string;
      kind: string;
      fromDate: string;
      toDate: string;
      sort: FtsSortBy;
    }) => {
      if (!activeAccountId) {
        return;
      }
      const trimmedQuery = opts.query.trim();
      if (!trimmedQuery) {
        setHits([]);
        setTotalHits(0);
        setHasMore(false);
        setHasSearched(false);
        setSearchError(null);
        return;
      }

      const startTs = parseLocalDateStartUnix(opts.fromDate);
      const endTs = parseLocalDateEndUnix(opts.toDate);
      if (startTs !== null && endTs !== null && startTs > endTs) {
        setSearchError({
          code: "INVALID_ARGUMENT",
          message: "时间筛选范围无效：开始日期晚于结束日期。",
          hint: "请调整起止日期后重试。",
        });
        return;
      }

      const accSeq = accountSeqRef.current;
      const reqSeq = ++searchReqSeqRef.current;

      if (opts.append) {
        setIsLoadingMore(true);
      } else {
        setIsSearching(true);
        setSearchError(null);
      }

      try {
        const res = await searchFtsMessages({
          account_id: activeAccountId,
          query: trimmedQuery,
          session_id: opts.sessionId || null,
          sender_query: opts.sender.trim() ? opts.sender.trim() : null,
          kind: opts.kind || null,
          start_timestamp: startTs,
          end_timestamp: endTs,
          sort_by: opts.sort,
          limit: SEARCH_PAGE_SIZE,
          offset: opts.offset,
        });

        if (
          accSeq !== accountSeqRef.current ||
          reqSeq !== searchReqSeqRef.current
        ) {
          return;
        }

        setSubmittedQuery(trimmedQuery);
        setHasSearched(true);
        setTotalHits(res.total_hits);
        setHasMore(res.has_more);
        setHits((prev) => (opts.append ? [...prev, ...res.hits] : res.hits));
      } catch (err) {
        if (
          accSeq !== accountSeqRef.current ||
          reqSeq !== searchReqSeqRef.current
        ) {
          return;
        }
        setSearchError(parseAppError(err));
      } finally {
        if (
          accSeq === accountSeqRef.current &&
          reqSeq === searchReqSeqRef.current
        ) {
          setIsSearching(false);
          setIsLoadingMore(false);
        }
      }
    },
    [activeAccountId],
  );

  const handleSubmitSearch = (event: React.FormEvent) => {
    event.preventDefault();
    void executeSearch({
      query: queryInput,
      offset: 0,
      append: false,
      sessionId: selectedSessionId,
      sender: senderQuery,
      kind: selectedKind,
      fromDate: startDate,
      toDate: endDate,
      sort: sortBy,
    });
  };

  const handleSyncIndex = async (rebuild: boolean) => {
    if (!activeAccountId) {
      return;
    }
    const accSeq = accountSeqRef.current;
    setIsSyncing(true);
    setIsCancelling(false);
    setSyncError(null);
    setSyncSummary(null);
    setSyncProgress(null);

    try {
      const summary = await syncFtsIndex({
        account_id: activeAccountId,
        rebuild,
      });
      if (accSeq !== accountSeqRef.current) {
        return;
      }
      setSyncSummary(summary);
      await loadStatusAndSessions();

      if (submittedQuery.trim()) {
        void executeSearch({
          query: submittedQuery,
          offset: 0,
          append: false,
          sessionId: selectedSessionId,
          sender: senderQuery,
          kind: selectedKind,
          fromDate: startDate,
          toDate: endDate,
          sort: sortBy,
        });
      }
    } catch (err) {
      if (accSeq !== accountSeqRef.current) {
        return;
      }
      setSyncError(parseAppError(err));
    } finally {
      if (accSeq === accountSeqRef.current) {
        setIsSyncing(false);
        setIsCancelling(false);
      }
    }
  };

  const handleCancelSync = async () => {
    if (!activeAccountId) {
      return;
    }
    setIsCancelling(true);
    try {
      await cancelFtsIndex(activeAccountId);
    } catch (err) {
      setSyncError(parseAppError(err));
      setIsCancelling(false);
    }
  };

  const handleResetFilters = () => {
    setSelectedSessionId("");
    setSenderQuery("");
    setSelectedKind("");
    setStartDate("");
    setEndDate("");
    setSortBy("timestamp_desc");
    if (queryInput.trim()) {
      void executeSearch({
        query: queryInput,
        offset: 0,
        append: false,
        sessionId: "",
        sender: "",
        kind: "",
        fromDate: "",
        toDate: "",
        sort: "timestamp_desc",
      });
    }
  };

  const hasActiveFilters = Boolean(
    selectedSessionId ||
      senderQuery.trim() ||
      selectedKind ||
      startDate ||
      endDate ||
      sortBy !== "timestamp_desc",
  );

  // 无激活账号或明文数据库缺失：只读引导跳转 wizard
  if (
    !activeAccountId ||
    statusError?.code === "ACCOUNT_NOT_ACTIVE" ||
    statusError?.code === "DECRYPTED_DB_MISSING" ||
    (status !== null && !status.has_decrypted_db)
  ) {
    const isMissingDb =
      statusError?.code === "DECRYPTED_DB_MISSING" ||
      (status !== null && !status.has_decrypted_db);
    return (
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2.5">
            <KeyRound className="h-5 w-5 text-primary" />
            <CardTitle>
              {isMissingDb
                ? "当前账号尚未生成明文数据库"
                : "尚未激活可检索账号"}
            </CardTitle>
          </div>
          <CardDescription>
            {statusError?.message ||
              "全文检索需要基于工作目录中已解密的只读明文数据库构建独立 fts.db 索引。请先前往「引导与账号」导入密钥并执行并行解密。"}
          </CardDescription>
        </CardHeader>
        <CardContent className="text-xs text-muted-foreground">
          {statusError?.hint ||
            "独立检索库 fts.db 将创建于工作目录 accounts/<account_id>/fts.db，微信源目录 xwechat_files 与解密明文库 db/ 均保持只读。"}
        </CardContent>
        <CardFooter className="justify-between border-t pt-4">
          <Button
            variant="outline"
            size="sm"
            disabled={statusLoading}
            onClick={() => void loadStatusAndSessions()}
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", statusLoading && "animate-spin")}
            />
            <span>重新检查</span>
          </Button>
          <Button size="sm" onClick={onNavigateToWizard}>
            <KeyRound className="h-3.5 w-3.5" />
            <span>前往引导与账号</span>
          </Button>
        </CardFooter>
      </Card>
    );
  }

  // 账号忙碌拦截
  if (statusError?.code === "ACCOUNT_BUSY") {
    return (
      <Card className="border-amber-500/40">
        <CardHeader>
          <div className="flex items-center gap-2.5 text-amber-700 dark:text-amber-300">
            <ShieldAlert className="h-5 w-5" />
            <CardTitle>当前账号正在解密或切换中</CardTitle>
          </div>
          <CardDescription>{statusError.message}</CardDescription>
        </CardHeader>
        <CardContent className="text-xs text-muted-foreground">
          {statusError.hint ||
            "为防止 Windows SQLite 文件句柄冲突，请等待后台解密或账号切换完成后点击重试。"}
        </CardContent>
        <CardFooter className="justify-end border-t pt-4">
          <Button
            size="sm"
            disabled={statusLoading}
            onClick={() => void loadStatusAndSessions()}
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", statusLoading && "animate-spin")}
            />
            <span>重试加载</span>
          </Button>
        </CardFooter>
      </Card>
    );
  }

  const indexingActive = isSyncing || Boolean(status?.is_indexing);

  return (
    <div className="space-y-6">
      {/* 顶部 fts.db 索引状态卡片 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex flex-wrap items-center gap-2.5">
              <Database className="h-4.5 w-4.5 text-primary" />
              <CardTitle>全文检索</CardTitle>
              {indexingActive ? (
                <Badge variant="warning" className="gap-1">
                  <Loader2 className="h-3 w-3 animate-spin" />
                  <span>索引中</span>
                </Badge>
              ) : status?.exists ? (
                <Badge variant="success">已就绪</Badge>
              ) : (
                <Badge variant="secondary">未建立</Badge>
              )}
              {status?.exists && status.needs_update && !indexingActive && (
                <Badge variant="warning">待更新</Badge>
              )}
            </div>

            <div className="flex items-center gap-2">
              <Button
                type="button"
                size="sm"
                disabled={indexingActive || statusLoading}
                onClick={() => void handleSyncIndex(false)}
              >
                {indexingActive ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Database className="h-3.5 w-3.5" />
                )}
                <span>{status?.exists ? "更新索引" : "建立索引"}</span>
              </Button>
              {indexingActive && (
                <Button
                  type="button"
                  variant="destructive"
                  size="sm"
                  disabled={isCancelling}
                  onClick={() => void handleCancelSync()}
                >
                  <Square className="h-3.5 w-3.5" />
                  <span>{isCancelling ? "中止中..." : "中止"}</span>
                </Button>
              )}
              <div ref={indexMenuRef} className="relative">
                <Button
                  type="button"
                  variant="outline"
                  size="icon"
                  className="h-8 w-8"
                  aria-label="更多索引操作"
                  title="更多索引操作"
                  onClick={() => setShowIndexMenu((prev) => !prev)}
                >
                  <MoreHorizontal className="h-4 w-4" />
                </Button>
                {showIndexMenu && (
                  <div
                    role="menu"
                    className="absolute right-0 z-30 mt-1.5 w-40 rounded-lg border bg-popover p-1 text-popover-foreground shadow-lg"
                  >
                    <button
                      type="button"
                      role="menuitem"
                      disabled={indexingActive || statusLoading}
                      onClick={() => {
                        setShowIndexMenu(false);
                        void handleSyncIndex(true);
                      }}
                      className="flex w-full cursor-pointer items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent disabled:opacity-50"
                    >
                      <RotateCw className="h-3.5 w-3.5" />
                      <span>全量重建索引</span>
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      disabled={statusLoading}
                      onClick={() => {
                        setShowIndexMenu(false);
                        void loadStatusAndSessions();
                      }}
                      className="flex w-full cursor-pointer items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent disabled:opacity-50"
                    >
                      <RefreshCw
                        className={cn(
                          "h-3.5 w-3.5",
                          statusLoading && "animate-spin",
                        )}
                      />
                      <span>刷新状态</span>
                    </button>
                  </div>
                )}
              </div>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-3">
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 rounded-lg border bg-background/60 px-3.5 py-2 text-xs text-muted-foreground">
            <span>
              已索引{" "}
              <strong className="font-mono text-foreground">
                {(status?.indexed_messages ?? 0).toLocaleString()}
              </strong>{" "}
              条
            </span>
            <span>·</span>
            <span>
              累计扫描{" "}
              <strong className="font-mono text-foreground">
                {(status?.scanned_messages ?? 0).toLocaleString()}
              </strong>{" "}
              条
            </span>
            <span>·</span>
            <span className="font-mono">
              fts.db {formatByteSize(status?.db_byte_len ?? 0)} ({status?.table_watermark_count ?? 0} 表)
            </span>
            <span>·</span>
            <span className="font-mono">
              {status?.last_indexed_unix
                ? `更新于 ${formatMessageTime(status.last_indexed_unix)}`
                : "尚未同步"}
            </span>
          </div>

          {indexingActive && (
            <div className="rounded-md border border-primary/30 bg-primary/5 px-3.5 py-2.5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-2 font-medium text-foreground">
                <span className="inline-flex items-center gap-1.5">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
                  <span>
                    {syncProgress
                      ? formatProgressPhase(syncProgress.phase)
                      : "正在准备游标扫描..."}
                  </span>
                </span>
                {syncProgress && (
                  <span className="font-mono text-[11px] text-muted-foreground">
                    批次 #{syncProgress.batch_count} · 已扫描{" "}
                    {syncProgress.scanned_messages.toLocaleString()} 条 ·
                    已写入 {syncProgress.indexed_messages.toLocaleString()} 条
                  </span>
                )}
              </div>
            </div>
          )}

          {syncSummary && !indexingActive && (
            <div
              className={cn(
                "rounded-md border px-3.5 py-2 text-xs",
                syncSummary.cancelled
                  ? "border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200"
                  : "border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200",
              )}
            >
              {syncSummary.cancelled
                ? `已协作式中止索引同步（已保留断点游标）：本轮处理 ${syncSummary.batches_processed} 批，扫描 ${syncSummary.scanned_messages} 条，新增 ${syncSummary.newly_indexed_messages} 条，当前总计 ${syncSummary.total_indexed_messages} 条。`
                : `${syncSummary.rebuilt ? "全量原子重建完成" : "增量更新完成"}：处理 ${syncSummary.batches_processed} 批，扫描 ${syncSummary.scanned_messages} 条，新增 ${syncSummary.newly_indexed_messages} 条，当前可检索总数 ${syncSummary.total_indexed_messages} 条。`}
            </div>
          )}

          {(syncError || statusError) && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-medium">
                  [{(syncError ?? statusError)?.code}]{" "}
                  {(syncError ?? statusError)?.message}
                </div>
                {(syncError ?? statusError)?.hint && (
                  <div className="opacity-90">
                    {(syncError ?? statusError)?.hint}
                  </div>
                )}
              </div>
            </div>
          )}
        </CardContent>
      </Card>

      {/* 搜索输入与多维筛选栏 */}
      <Card>
        <CardContent className="pt-5">
          <form onSubmit={handleSubmitSearch} className="space-y-3.5">
            <div className="flex flex-col gap-2 sm:flex-row">
              <div className="relative flex-1">
                <Search className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  aria-label="全文检索关键词"
                  className="pl-9"
                  placeholder="搜索聊天记录..."
                  value={queryInput}
                  onChange={(e) => setQueryInput(e.target.value)}
                />
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <Button
                  type="button"
                  variant={showFilters || hasActiveFilters ? "secondary" : "outline"}
                  onClick={() => setShowFilters((prev) => !prev)}
                  className="shrink-0"
                >
                  <Filter className="h-3.5 w-3.5" />
                  <span>筛选</span>
                  {hasActiveFilters && (
                    <Badge variant="default" className="ml-0.5 px-1.5 py-0 text-[10px]">
                      {
                        [
                          selectedSessionId,
                          senderQuery.trim(),
                          selectedKind,
                          startDate,
                          endDate,
                        ].filter(Boolean).length
                      }
                    </Badge>
                  )}
                  {showFilters ? (
                    <ChevronUp className="h-3.5 w-3.5" />
                  ) : (
                    <ChevronDown className="h-3.5 w-3.5" />
                  )}
                </Button>
                <Button
                  type="submit"
                  disabled={isSearching || !queryInput.trim() || Boolean(dateRangeError)}
                  className="shrink-0"
                >
                  {isSearching ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    <Search className="h-4 w-4" />
                  )}
                  <span>搜索</span>
                </Button>
              </div>
            </div>

            {showFilters && (
              <div className="space-y-3 rounded-lg border bg-background/50 p-3.5">
                <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
                  {/* 会话筛选 */}
                  <div className="min-w-0 space-y-1.5">
                    <label
                      htmlFor="fts-filter-session"
                      className="flex h-4 items-center text-xs font-medium text-muted-foreground"
                    >
                      会话范围
                    </label>
                    <FilterSelect
                      id="fts-filter-session"
                      value={selectedSessionId}
                      options={[
                        { value: "", label: `全部会话 (${sessions.length})` },
                        ...sessions.map((s) => ({
                          value: s.session_id,
                          label: formatSessionDisplayTitle(s),
                        })),
                      ]}
                      onChange={(next) => {
                        setSelectedSessionId(next);
                        if (queryInput.trim()) {
                          void executeSearch({
                            query: queryInput,
                            offset: 0,
                            append: false,
                            sessionId: next,
                            sender: senderQuery,
                            kind: selectedKind,
                            fromDate: startDate,
                            toDate: endDate,
                            sort: sortBy,
                          });
                        }
                      }}
                    />
                  </div>

                  {/* 消息类型筛选 */}
                  <div className="min-w-0 space-y-1.5">
                    <label
                      htmlFor="fts-filter-kind"
                      className="flex h-4 items-center text-xs font-medium text-muted-foreground"
                    >
                      消息类型
                    </label>
                    <FilterSelect
                      id="fts-filter-kind"
                      value={selectedKind}
                      options={KIND_OPTIONS}
                      onChange={(next) => {
                        setSelectedKind(next);
                        if (queryInput.trim()) {
                          void executeSearch({
                            query: queryInput,
                            offset: 0,
                            append: false,
                            sessionId: selectedSessionId,
                            sender: senderQuery,
                            kind: next,
                            fromDate: startDate,
                            toDate: endDate,
                            sort: sortBy,
                          });
                        }
                      }}
                    />
                  </div>

                  {/* 发送者筛选 */}
                  <div className="min-w-0 space-y-1.5">
                    <label
                      htmlFor="fts-filter-sender"
                      className="flex h-4 items-center gap-1 text-xs font-medium text-muted-foreground"
                    >
                      <User className="h-3.5 w-3.5" />
                      <span>发送者</span>
                    </label>
                    <Input
                      id="fts-filter-sender"
                      className="h-10 text-sm"
                      placeholder="昵称或 wxid"
                      value={senderQuery}
                      onChange={(e) => setSenderQuery(e.target.value)}
                    />
                  </div>

                  {/* 排序切换 */}
                  <div className="min-w-0 space-y-1.5">
                    <label
                      htmlFor="fts-filter-sort"
                      className="flex h-4 items-center text-xs font-medium text-muted-foreground"
                    >
                      结果排序
                    </label>
                    <FilterSelect
                      id="fts-filter-sort"
                      value={sortBy}
                      options={[
                        { value: "timestamp_desc", label: "按时间倒序" },
                        { value: "relevance", label: "按相关度优先" },
                      ]}
                      onChange={(nextValue) => {
                        const next = nextValue as FtsSortBy;
                        setSortBy(next);
                        if (queryInput.trim()) {
                          void executeSearch({
                            query: queryInput,
                            offset: 0,
                            append: false,
                            sessionId: selectedSessionId,
                            sender: senderQuery,
                            kind: selectedKind,
                            fromDate: startDate,
                            toDate: endDate,
                            sort: next,
                          });
                        }
                      }}
                    />
                  </div>
                </div>

                {/* 第二行：起止日期 + 重置 */}
                <div className="flex flex-wrap items-end justify-between gap-3 border-t border-border/50 pt-3">
                  <div className="space-y-1.5">
                    <label
                      htmlFor="fts-filter-start-date"
                      className="flex items-center gap-1 text-xs font-medium text-muted-foreground"
                    >
                      <Calendar className="h-3.5 w-3.5" />
                      <span>起止日期</span>
                    </label>
                    <div className="flex flex-wrap items-center gap-2">
                      <Input
                        id="fts-filter-start-date"
                        aria-label="开始日期"
                        type="date"
                        className="h-10 w-40 px-2.5 text-sm"
                        value={startDate}
                        onChange={(e) => setStartDate(e.target.value)}
                      />
                      <span className="text-xs text-muted-foreground">—</span>
                      <Input
                        id="fts-filter-end-date"
                        aria-label="结束日期"
                        type="date"
                        className="h-10 w-40 px-2.5 text-sm"
                        value={endDate}
                        onChange={(e) => setEndDate(e.target.value)}
                      />
                    </div>
                  </div>

                  {hasActiveFilters && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={handleResetFilters}
                    >
                      <FilterX className="h-3.5 w-3.5" />
                      <span>重置筛选</span>
                    </Button>
                  )}
                </div>
              </div>
            )}

            {dateRangeError && (
              <div className="text-xs text-destructive">{dateRangeError}</div>
            )}
          </form>
        </CardContent>
      </Card>

      {/* 检索结果区域 */}
      {searchError && (
        <div className="flex items-start gap-2.5 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
          <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="space-y-0.5">
            <div className="font-medium">
              [{searchError.code}] {searchError.message}
            </div>
            {searchError.hint && (
              <div className="opacity-90">{searchError.hint}</div>
            )}
          </div>
        </div>
      )}

      {!status?.exists && !indexingActive ? (
        <Card>
          <CardContent className="flex flex-col items-center justify-center gap-3 py-10 text-center">
            <Database className="h-8 w-8 text-muted-foreground/50" />
            <div className="text-sm font-medium">尚未生成全文索引</div>
            <Button
              size="sm"
              disabled={indexingActive}
              onClick={() => void handleSyncIndex(false)}
            >
              <Database className="h-3.5 w-3.5" />
              <span>立即建立索引</span>
            </Button>
          </CardContent>
        </Card>
      ) : !hasSearched ? (
        <Card>
          <CardContent className="flex flex-col items-center justify-center gap-2 py-10 text-center text-muted-foreground">
            <MessageSquare className="h-8 w-8 opacity-40" />
            <div className="text-sm font-medium text-foreground">
              输入关键词开始检索
            </div>
          </CardContent>
        </Card>
      ) : (
        <div className="space-y-3">
          <div className="flex items-center justify-between px-1 text-xs text-muted-foreground">
            <div>
              关键词{" "}
              <span className="font-mono font-medium text-foreground">
                「{submittedQuery}」
              </span>{" "}
              共命中{" "}
              <span className="font-mono font-semibold text-foreground">
                {totalHits.toLocaleString()}
              </span>{" "}
              条结果
            </div>
            <div>
              {sortBy === "relevance" ? "按相关度排序" : "按时间倒序排列"}
            </div>
          </div>

          {hits.length === 0 ? (
            <Card>
              <CardContent className="py-10 text-center text-xs text-muted-foreground">
                未找到匹配的聊天记录，请尝试更换关键词、放宽时间范围或清除部分筛选条件。
              </CardContent>
            </Card>
          ) : (
            <div className="space-y-2.5">
              {hits.map((hit) => {
                const hitKey = `${hit.shard}:${hit.local_id}:${hit.server_id}`;
                const kindLabel = KIND_LABEL_MAP[hit.kind] ?? hit.kind;
                return (
                  <Card
                    key={hitKey}
                    className="transition-colors hover:border-primary/40"
                  >
                    <CardContent className="space-y-2 pt-4 pb-3.5">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex min-w-0 flex-wrap items-center gap-2">
                          <span className="truncate text-sm font-semibold text-foreground">
                            {hit.session_title || hit.session_id}
                          </span>
                          <Badge variant="outline" className="text-[10px]">
                            {kindLabel}
                          </Badge>
                          <span className="text-xs text-muted-foreground">
                            发送者：
                            <span className="font-medium text-foreground/85">
                              {hit.sender_name || hit.sender_id}
                            </span>
                          </span>
                        </div>

                        <div className="flex shrink-0 items-center gap-2">
                          <span className="font-mono text-[11px] text-muted-foreground">
                            {formatMessageTime(hit.timestamp)}
                          </span>
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            className="h-7 gap-1 px-2.5 text-xs"
                            onClick={() =>
                              onJumpToMessage({
                                sessionId: hit.session_id,
                                timestamp: hit.timestamp,
                                localId: hit.local_id,
                                shard: hit.shard,
                              })
                            }
                          >
                            <span>定位到上下文</span>
                            <ArrowUpRight className="h-3.5 w-3.5" />
                          </Button>
                        </div>
                      </div>

                      {/* 纯 JSX 遍历 snippet_segments 渲染文本节点与 <mark> 高亮 */}
                      <div className="rounded-md bg-muted/45 px-3 py-2 text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground/90">
                        {hit.snippet_segments.length > 0 ? (
                          hit.snippet_segments.map((segment, index) =>
                            segment.highlighted ? (
                              <mark
                                key={index}
                                className="rounded bg-amber-300/70 px-0.5 font-semibold text-foreground dark:bg-amber-500/45"
                              >
                                {segment.text}
                              </mark>
                            ) : (
                              <span key={index}>{segment.text}</span>
                            ),
                          )
                        ) : (
                          <span className="text-muted-foreground">
                            （无文本摘要）
                          </span>
                        )}
                      </div>

                      <div className="flex items-center justify-between text-[11px] text-muted-foreground font-mono">
                        <span className="truncate">{hit.session_id}</span>
                        <span>
                          {hit.shard} · local_id={hit.local_id}
                        </span>
                      </div>
                    </CardContent>
                  </Card>
                );
              })}

              {hasMore && (
                <div className="flex justify-center pt-2">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={isLoadingMore}
                    onClick={() =>
                      void executeSearch({
                        query: submittedQuery,
                        offset: hits.length,
                        append: true,
                        sessionId: selectedSessionId,
                        sender: senderQuery,
                        kind: selectedKind,
                        fromDate: startDate,
                        toDate: endDate,
                        sort: sortBy,
                      })
                    }
                  >
                    {isLoadingMore && (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    )}
                    <span>
                      加载更多结果（已显示 {hits.length} / {totalHits}）
                    </span>
                  </Button>
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
