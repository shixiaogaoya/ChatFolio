import {
  AlertCircle,
  ArrowUpRight,
  Calendar,
  Database,
  FilterX,
  KeyRound,
  Loader2,
  MessageSquare,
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
    <div className="space-y-5">
      {/* 顶部 fts.db 索引状态卡片 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div className="space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <Database className="h-4 w-4 text-primary" />
                <CardTitle>独立全文索引库（fts.db）</CardTitle>
                {indexingActive ? (
                  <Badge variant="warning" className="gap-1">
                    <Loader2 className="h-3 w-3 animate-spin" />
                    <span>索引同步中</span>
                  </Badge>
                ) : status?.exists ? (
                  <Badge variant="success">索引已就绪</Badge>
                ) : (
                  <Badge variant="secondary">尚未建立索引</Badge>
                )}
                {status?.exists && status.needs_update && !indexingActive && (
                  <Badge variant="warning">检测到新消息 · 待增量更新</Badge>
                )}
              </div>
              <CardDescription>
                基于 CJK 单字与英数原词预分词构建，与{" "}
                <code className="font-mono text-xs">db/</code>{" "}
                明文库物理隔离，支持 1–2 字短词及多维过滤。
              </CardDescription>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                disabled={indexingActive || statusLoading}
                onClick={() => void handleSyncIndex(false)}
              >
                {indexingActive ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                <span>{status?.exists ? "增量更新索引" : "建立全文索引"}</span>
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={indexingActive || statusLoading}
                onClick={() => void handleSyncIndex(true)}
              >
                <RotateCw className="h-3.5 w-3.5" />
                <span>全量重建</span>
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
                  <span>{isCancelling ? "正在中止..." : "中止"}</span>
                </Button>
              )}
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={statusLoading}
                onClick={() => void loadStatusAndSessions()}
                title="刷新索引状态"
              >
                <RefreshCw
                  className={cn(
                    "h-3.5 w-3.5",
                    statusLoading && "animate-spin",
                  )}
                />
              </Button>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-3">
          <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                已索引消息（可检索）
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {(status?.indexed_messages ?? 0).toLocaleString()} 条
              </div>
            </div>
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                累计扫描消息（含纯媒体）
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {(status?.scanned_messages ?? 0).toLocaleString()} 条
              </div>
            </div>
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                fts.db 库大小 / 水位表
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {formatByteSize(status?.db_byte_len ?? 0)} ·{" "}
                {status?.table_watermark_count ?? 0} 表
              </div>
            </div>
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                最近同步时间
              </div>
              <div className="mt-0.5 truncate font-mono text-xs font-medium">
                {status?.last_indexed_unix
                  ? formatMessageTime(status.last_indexed_unix)
                  : "暂无同步记录"}
              </div>
            </div>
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
                  placeholder="输入关键词检索（支持 1–2 字中文短词如「图」「微信」、英文词或短语）"
                  value={queryInput}
                  onChange={(e) => setQueryInput(e.target.value)}
                />
              </div>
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

            <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-5">
              {/* 会话筛选 */}
              <div className="space-y-1">
                <label
                  htmlFor="fts-filter-session"
                  className="text-[11px] font-medium text-muted-foreground"
                >
                  会话范围
                </label>
                <select
                  id="fts-filter-session"
                  value={selectedSessionId}
                  onChange={(e) => {
                    const next = e.target.value;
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
                  className="flex h-9 w-full rounded-md border border-input bg-background px-2.5 text-xs shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                >
                  <option value="">全部会话 ({sessions.length})</option>
                  {sessions.map((s) => (
                    <option key={s.session_id} value={s.session_id}>
                      {formatSessionDisplayTitle(s)}
                    </option>
                  ))}
                </select>
              </div>

              {/* 消息类型筛选 */}
              <div className="space-y-1">
                <label
                  htmlFor="fts-filter-kind"
                  className="text-[11px] font-medium text-muted-foreground"
                >
                  消息类型
                </label>
                <select
                  id="fts-filter-kind"
                  value={selectedKind}
                  onChange={(e) => {
                    const next = e.target.value;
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
                  className="flex h-9 w-full rounded-md border border-input bg-background px-2.5 text-xs shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                >
                  {KIND_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>

              {/* 发送者筛选 */}
              <div className="space-y-1">
                <label
                  htmlFor="fts-filter-sender"
                  className="flex items-center gap-1 text-[11px] font-medium text-muted-foreground"
                >
                  <User className="h-3 w-3" />
                  <span>发送者</span>
                </label>
                <Input
                  id="fts-filter-sender"
                  className="h-9 text-xs"
                  placeholder="昵称或 wxid..."
                  value={senderQuery}
                  onChange={(e) => setSenderQuery(e.target.value)}
                />
              </div>

              {/* 起止日期 */}
              <div className="space-y-1">
                <label
                  htmlFor="fts-filter-start-date"
                  className="flex items-center gap-1 text-[11px] font-medium text-muted-foreground"
                >
                  <Calendar className="h-3 w-3" />
                  <span>起止日期</span>
                </label>
                <div className="flex items-center gap-1.5">
                  <Input
                    id="fts-filter-start-date"
                    aria-label="开始日期"
                    type="date"
                    className="h-9 px-2 text-xs"
                    value={startDate}
                    onChange={(e) => setStartDate(e.target.value)}
                  />
                  <span className="text-xs text-muted-foreground">-</span>
                  <Input
                    id="fts-filter-end-date"
                    aria-label="结束日期"
                    type="date"
                    className="h-9 px-2 text-xs"
                    value={endDate}
                    onChange={(e) => setEndDate(e.target.value)}
                  />
                </div>
              </div>

              {/* 排序切换 */}
              <div className="space-y-1">
                <label
                  htmlFor="fts-filter-sort"
                  className="text-[11px] font-medium text-muted-foreground"
                >
                  结果排序
                </label>
                <div className="flex items-center gap-1.5">
                  <select
                    id="fts-filter-sort"
                    value={sortBy}
                    onChange={(e) => {
                      const next = e.target.value as FtsSortBy;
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
                    className="flex h-9 w-full rounded-md border border-input bg-background px-2.5 text-xs shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  >
                    <option value="timestamp_desc">按时间倒序</option>
                    <option value="relevance">按相关度优先</option>
                  </select>
                  {hasActiveFilters && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-9 shrink-0 px-2"
                      onClick={handleResetFilters}
                      title="重置筛选条件"
                    >
                      <FilterX className="h-3.5 w-3.5" />
                    </Button>
                  )}
                </div>
              </div>
            </div>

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
            <Database className="h-8 w-8 text-muted-foreground/60" />
            <div className="space-y-1">
              <div className="text-sm font-medium">
                当前账号尚未生成全文检索索引库
              </div>
              <div className="max-w-md text-xs text-muted-foreground">
                点击顶部「建立全文索引」将从明文库按游标增量构建{" "}
                <code className="font-mono">fts.db</code>，构建过程中即可协作式中止与断点续建。
              </div>
            </div>
            <Button
              size="sm"
              disabled={indexingActive}
              onClick={() => void handleSyncIndex(false)}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>立即建立全文索引</span>
            </Button>
          </CardContent>
        </Card>
      ) : !hasSearched ? (
        <Card>
          <CardContent className="flex flex-col items-center justify-center gap-2 py-10 text-center text-muted-foreground">
            <MessageSquare className="h-8 w-8 opacity-45" />
            <div className="text-sm font-medium text-foreground">
              输入关键词开始离线全文检索
            </div>
            <div className="max-w-md text-xs">
              支持 1–2 字中文短词（例如「图」「只读」「归档」）、ASCII 前缀及会话/发送者/类型/日期组合过滤，点击结果可直接跳转至聊天上下文位置。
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
