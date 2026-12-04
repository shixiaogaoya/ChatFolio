import {
  AlertCircle,
  BarChart3,
  CalendarDays,
  CalendarHeart,
  Flame,
  KeyRound,
  MessageSquare,
  RefreshCw,
  Smile,
  Sparkles,
  Users,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AnnualReportPanel } from "@/components/analytics/AnnualReportPanel";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { ChartTooltipOverlay, useChartTooltip } from "@/components/ui/chart-tooltip";
import { DateInput, type DateInputHandle } from "@/components/ui/date-input";
import { Select, type SelectOption } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import { SYNTHETIC_STATS_SESSIONS } from "@/lib/syntheticStatsDemo";
import {
  type ChatStatsReportDto,
  type ExportSessionItemDto,
  getChatStats,
  isDesktopHost,
  listExportAccountSessions,
  parseAppError,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface ChatStatsWorkspaceProps {
  activeAccountId: string | null;
  refreshNonce?: number;
  isActive?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onNavigateToWizard: () => void;
}

type DatePreset = "all" | "30d" | "90d" | "year" | "custom";

const WEEKDAY_LABELS = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

const MEDIA_COLORS: Record<string, string> = {
  text: "bg-primary",
  image: "bg-teal-600/80 dark:bg-teal-400/80",
  emoji: "bg-amber-500/85",
  voice: "bg-sky-500/80",
  video: "bg-indigo-500/80",
  file: "bg-slate-500/80",
  link: "bg-cyan-500/80",
  quote: "bg-lime-600/75 dark:bg-lime-400/75",
  merged_forward: "bg-orange-500/80",
  system: "bg-zinc-400/80",
};

const WORD_CLOUD_TONES = [
  "text-emerald-700 dark:text-emerald-300 bg-emerald-500/10 border-emerald-500/20",
  "text-sky-700 dark:text-sky-300 bg-sky-500/10 border-sky-500/20",
  "text-amber-700 dark:text-amber-300 bg-amber-500/10 border-amber-500/20",
  "text-violet-700 dark:text-violet-300 bg-violet-500/10 border-violet-500/20",
  "text-rose-700 dark:text-rose-300 bg-rose-500/10 border-rose-500/20",
];

function parseDateToUnixRange(
  startDate: string,
  endDate: string,
): { startTs: number | null; endTs: number | null } {
  const startTrim = startDate.trim();
  const endTrim = endDate.trim();
  let startTs: number | null = null;
  let endTs: number | null = null;
  if (startTrim) {
    const ms = Date.parse(`${startTrim}T00:00:00+08:00`);
    if (Number.isFinite(ms)) startTs = Math.floor(ms / 1000);
  }
  if (endTrim) {
    const ms = Date.parse(`${endTrim}T23:59:59+08:00`);
    if (Number.isFinite(ms)) endTs = Math.floor(ms / 1000);
  }
  return { startTs, endTs };
}

function heatCellClass(val: number, maxVal: number): string {
  if (val <= 0 || maxVal <= 0) return "bg-muted/55 border border-border/45";
  const ratio = val / maxVal;
  if (ratio >= 0.75) return "bg-primary";
  if (ratio >= 0.45) return "bg-primary/75";
  if (ratio >= 0.2) return "bg-primary/45";
  return "bg-primary/20";
}

function heatTierLabel(val: number, maxVal: number): string {
  if (val <= 0 || maxVal <= 0) return "暂无消息";
  const ratio = val / maxVal;
  if (ratio >= 0.75) return "峰值时段";
  if (ratio >= 0.45) return "高频活跃";
  if (ratio >= 0.2) return "常规活跃";
  return "零星互动";
}

function wordFontSizeClass(weight: number): string {
  if (weight >= 85) return "text-lg font-bold px-3 py-1";
  if (weight >= 65) return "text-base font-semibold px-2.5 py-1";
  if (weight >= 45) return "text-sm font-medium px-2.5 py-0.5";
  return "text-xs font-normal px-2 py-0.5";
}

export function ChatStatsWorkspace({
  activeAccountId,
  refreshNonce = 0,
  isActive = true,
  onBusyChange,
  onNavigateToWizard,
}: ChatStatsWorkspaceProps) {
  const desktopHost = isDesktopHost();
  const [subView, setSubView] = useState<"overview" | "annual">("overview");
  const [annualMounted, setAnnualMounted] = useState<boolean>(false);
  const [annualBusy, setAnnualBusy] = useState<boolean>(false);
  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [selectedSessionId, setSelectedSessionId] = useState<string>("all");
  const [datePreset, setDatePreset] = useState<DatePreset>("all");
  const [customStartDate, setCustomStartDate] = useState<string>("");
  const [customEndDate, setCustomEndDate] = useState<string>("");
  const customStartDateRef = useRef<DateInputHandle | null>(null);
  const customEndDateRef = useRef<DateInputHandle | null>(null);
  const [includeFolded, setIncludeFolded] = useState<boolean>(false);

  const [report, setReport] = useState<ChatStatsReportDto | null>(null);
  const [loading, setLoading] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [hoveredMediaKind, setHoveredMediaKind] = useState<string | null>(null);
  const { tooltip, showTooltip, hideTooltip } = useChartTooltip();
  const statsReqSeqRef = useRef(0);
  const hasLoadedOnceRef = useRef(false);
  const pendingReloadRef = useRef(false);
  const prevAccountIdRef = useRef<string | null>(activeAccountId);
  const prevRefreshNonceRef = useRef<number>(refreshNonce);
  const prevFilterKeyRef = useRef<string>("");

  useEffect(() => {
    if (!isActive || subView !== "overview") {
      hideTooltip();
    }
  }, [hideTooltip, isActive, subView]);

  useEffect(() => {
    if (subView === "annual") {
      setAnnualMounted(true);
    }
  }, [subView]);

  useEffect(() => {
    onBusyChange?.(loading || annualBusy);
  }, [annualBusy, loading, onBusyChange]);

  useEffect(() => {
    return () => {
      onBusyChange?.(false);
    };
  }, [onBusyChange]);

  useEffect(() => {
    if (prevAccountIdRef.current !== activeAccountId) {
      prevAccountIdRef.current = activeAccountId;
      statsReqSeqRef.current += 1;
      setSelectedSessionId("all");
      setReport(null);
      setErrorMsg(null);
      setLoading(false);
      hasLoadedOnceRef.current = false;
      pendingReloadRef.current = true;
    }
  }, [activeAccountId]);

  useEffect(() => {
    let cancelled = false;
    if (!desktopHost) {
      setSessions(
        SYNTHETIC_STATS_SESSIONS.map((s) => ({
          session_id: s.session_id,
          title: s.title,
          is_group: s.is_group,
          last_timestamp: 0,
        })),
      );
      return;
    }
    if (!activeAccountId) {
      setSessions([]);
      return;
    }
    void listExportAccountSessions(activeAccountId)
      .then((list) => {
        if (!cancelled) setSessions(list);
      })
      .catch(() => {
        if (!cancelled) setSessions([]);
      });
    return () => {
      cancelled = true;
    };
  }, [activeAccountId, desktopHost, refreshNonce]);

  const timeRange = useMemo(() => {
    const nowSec = Math.floor(Date.now() / 1000);
    if (datePreset === "30d") {
      return { startTs: nowSec - 30 * 86_400, endTs: null };
    }
    if (datePreset === "90d") {
      return { startTs: nowSec - 90 * 86_400, endTs: null };
    }
    if (datePreset === "year") {
      const y = new Date().getFullYear();
      const startMs = Date.parse(`${y}-01-01T00:00:00+08:00`);
      return { startTs: Math.floor(startMs / 1000), endTs: null };
    }
    if (datePreset === "custom") {
      return parseDateToUnixRange(customStartDate, customEndDate);
    }
    return { startTs: null, endTs: null };
  }, [customEndDate, customStartDate, datePreset]);

  const loadStats = useCallback(async () => {
    if (desktopHost && !activeAccountId) {
      statsReqSeqRef.current += 1;
      setReport(null);
      setLoading(false);
      return;
    }
    if (
      datePreset === "custom" &&
      customStartDate &&
      customEndDate &&
      customStartDate > customEndDate
    ) {
      statsReqSeqRef.current += 1;
      setLoading(false);
      setErrorMsg(`起始日期 (${customStartDate}) 不能晚于结束日期 (${customEndDate})。`);
      return;
    }
    const reqSeq = ++statsReqSeqRef.current;
    setLoading(true);
    setErrorMsg(null);
    try {
      const res = await getChatStats({
        account_id: activeAccountId,
        session_ids: selectedSessionId !== "all" ? [selectedSessionId] : null,
        start_timestamp: timeRange.startTs,
        end_timestamp: timeRange.endTs,
        include_folded_groups: includeFolded,
        top_contacts_limit: 12,
        top_words_limit: 50,
      });
      if (reqSeq !== statsReqSeqRef.current) {
        return;
      }
      hasLoadedOnceRef.current = true;
      setReport(res);
    } catch (err) {
      if (reqSeq !== statsReqSeqRef.current) {
        return;
      }
      const parsed = parseAppError(err);
      setErrorMsg(parsed.message);
    } finally {
      if (reqSeq === statsReqSeqRef.current) {
        setLoading(false);
      }
    }
  }, [
    activeAccountId,
    customEndDate,
    customStartDate,
    datePreset,
    desktopHost,
    includeFolded,
    selectedSessionId,
    timeRange.endTs,
    timeRange.startTs,
  ]);

  const filterKey = `${selectedSessionId}|${datePreset}|${customStartDate}|${customEndDate}|${includeFolded}`;

  useEffect(() => {
    const refreshChanged = prevRefreshNonceRef.current !== refreshNonce;
    prevRefreshNonceRef.current = refreshNonce;
    const filterChanged = prevFilterKeyRef.current !== filterKey;
    prevFilterKeyRef.current = filterKey;

    if (refreshChanged || filterChanged) {
      if (isActive) {
        pendingReloadRef.current = false;
        void loadStats();
        return;
      }
      pendingReloadRef.current = true;
      return;
    }

    if (isActive && (!hasLoadedOnceRef.current || pendingReloadRef.current)) {
      pendingReloadRef.current = false;
      void loadStats();
    }
  }, [filterKey, isActive, loadStats, refreshNonce]);

  if (desktopHost && !activeAccountId) {
    return (
      <Card>
        <CardContent className="flex flex-col items-center justify-center gap-3 py-14 text-center">
          <div className="flex h-11 w-11 items-center justify-center rounded-full bg-primary/10 text-primary">
            <BarChart3 className="h-5 w-5" />
          </div>
          <div className="space-y-1">
            <h2 className="text-base font-semibold">请先激活或导入账号</h2>
            <p className="text-xs text-muted-foreground">
              数据洞察完全在本地只读分析工作区已解密数据库，不会上传任何数据。
            </p>
          </div>
          <Button size="sm" onClick={onNavigateToWizard}>
            <KeyRound className="h-3.5 w-3.5" />
            <span>前往引导与账号</span>
          </Button>
        </CardContent>
      </Card>
    );
  }

  const ov = report?.overview;
  const maxHourTotal = Math.max(1, ...(report?.hourly_totals ?? [1]));
  const maxContactTotal = Math.max(
    1,
    ...(report?.top_contacts.map((c) => c.total_messages) ?? [1]),
  );
  const maxMemberTotal = Math.max(
    1,
    ...(report?.top_group_members.map((m) => m.message_count) ?? [1]),
  );
  const groupMemberFallbackTotal = (report?.top_group_members ?? []).reduce(
    (sum, m) => sum + m.message_count,
    0,
  );
  const maxMonthlyTotal = Math.max(
    1,
    ...(report?.monthly_trend.map((m) => m.total) ?? [1]),
  );

  return (
    <div className="space-y-5">
      {/* 顶部子视图切换（数据总览 / 年度报告） */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="inline-flex rounded-lg border bg-muted/40 p-1">
          <button
            type="button"
            onClick={() => setSubView("overview")}
            className={cn(
              "flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors",
              subView === "overview"
                ? "bg-background text-foreground shadow-xs"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <BarChart3 className="h-3.5 w-3.5" />
            <span>数据总览与洞察</span>
          </button>
          <button
            type="button"
            onClick={() => setSubView("annual")}
            className={cn(
              "flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors",
              subView === "annual"
                ? "bg-background text-foreground shadow-xs"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <CalendarHeart className="h-3.5 w-3.5" />
            <span>年度报告与分享</span>
          </button>
        </div>
        <span className="text-xs text-muted-foreground">
          全部计算均在本地只读库完成，零数据外传
        </span>
      </div>

      {(annualMounted || subView === "annual") && (
        <div className={cn(subView !== "annual" && "hidden")}>
          <AnnualReportPanel
            activeAccountId={activeAccountId}
            sessions={sessions}
            refreshNonce={refreshNonce}
            isActive={isActive && subView === "annual"}
            onBusyChange={setAnnualBusy}
          />
        </div>
      )}
      <div className={cn("space-y-5", subView !== "overview" && "hidden")}>
      {/* 顶部筛选控制条 */}
      <Card>
        <CardContent className="flex flex-wrap items-center justify-between gap-3 pt-4">
          <div className="flex flex-wrap items-center gap-2.5">
            <Select
              ariaLabel="选择统计会话"
              size="sm"
              className="w-56 max-w-64"
              value={selectedSessionId}
              options={[
                { value: "all", label: "全部会话（账号总览）" },
                ...sessions.map(
                  (s): SelectOption => ({
                    value: s.session_id,
                    label: s.is_group ? `[群聊] ${s.title}` : s.title,
                  }),
                ),
              ]}
              onChange={setSelectedSessionId}
            />

            <div className="flex flex-wrap items-center gap-1 rounded-md border bg-muted/40 p-0.5">
              {(
                [
                  ["all", "全部时间"],
                  ["30d", "近 30 天"],
                  ["90d", "近 90 天"],
                  ["year", "今年"],
                  ["custom", "自定义"],
                ] as const
              ).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  onClick={() => setDatePreset(key)}
                  className={cn(
                    "rounded px-2 py-1 text-xs transition-colors",
                    datePreset === key
                      ? "bg-background font-medium text-foreground shadow-xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {label}
                </button>
              ))}
            </div>

            {datePreset === "custom" && (
              <div className="flex items-center gap-1.5">
                <DateInput
                  ref={customStartDateRef}
                  ariaLabel="自定义开始日期"
                  size="sm"
                  className="w-40"
                  value={customStartDate}
                  onChange={setCustomStartDate}
                  onComplete={() => customEndDateRef.current?.focusYear()}
                />
                <span className="text-xs text-muted-foreground">至</span>
                <DateInput
                  ref={customEndDateRef}
                  ariaLabel="自定义结束日期"
                  size="sm"
                  className="w-40"
                  value={customEndDate}
                  onChange={setCustomEndDate}
                  onBackspaceFromStart={() =>
                    customStartDateRef.current?.focusDay()
                  }
                />
              </div>
            )}
          </div>

          <div className="flex items-center gap-3">
            {selectedSessionId === "all" && (
              <label className="flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground">
                <Switch
                  checked={includeFolded}
                  onCheckedChange={setIncludeFolded}
                />
                <span>纳入折叠群聊</span>
              </label>
            )}
            <Button
              variant="outline"
              size="sm"
              disabled={loading}
              onClick={() => void loadStats()}
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", loading && "animate-spin")}
              />
              <span>{loading ? "统计中..." : "重新统计"}</span>
            </Button>
          </div>
        </CardContent>
      </Card>

      {errorMsg && (
        <div className="flex items-center gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
          <AlertCircle className="h-4 w-4 shrink-0" />
          <span>{errorMsg}</span>
        </div>
      )}

      {loading && !report && (
        <Card>
          <CardContent className="flex items-center gap-3 py-10 text-xs text-muted-foreground">
            <RefreshCw className="h-4 w-4 shrink-0 animate-spin text-primary" />
            <span>
              正在本地只读统计聊天记录，切换其他页面时统计会在后台继续进行…
            </span>
          </CardContent>
        </Card>
      )}

      {report && ov && (
        <>
          {/* KPI 总览 4 卡 */}
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>消息总量与收发比</span>
                  <MessageSquare className="h-3.5 w-3.5" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-2">
                <div className="text-2xl font-bold tracking-tight tabular-nums">
                  {ov.total_messages.toLocaleString()}
                </div>
                {(() => {
                  const sentPct = Number((ov.sent_ratio_x10 / 10).toFixed(1));
                  const recvPct = (100 - sentPct).toFixed(1);
                  return (
                    <div
                      className="flex h-2.5 w-full cursor-pointer overflow-hidden rounded-full bg-muted/75"
                      onMouseLeave={hideTooltip}
                    >
                      {ov.sent_messages > 0 && (
                        <div
                          className="h-full min-w-[2px] bg-primary transition-all hover:brightness-110"
                          style={{ flexGrow: ov.sent_messages, flexBasis: 0 }}
                          onMouseEnter={(e) =>
                            showTooltip(
                              e.currentTarget,
                              <div className="space-y-1">
                                <div className="flex items-center gap-1.5 font-medium">
                                  <span className="h-2 w-2 rounded-full bg-primary" />
                                  <span>发出消息</span>
                                </div>
                                <div className="font-mono text-muted-foreground tabular-nums">
                                  {ov.sent_messages.toLocaleString()} 条 · {sentPct.toFixed(1)}%
                                </div>
                              </div>,
                            )
                          }
                        />
                      )}
                      {ov.received_messages > 0 && (
                        <div
                          className="h-full min-w-[2px] bg-teal-600/80 transition-all hover:brightness-110 dark:bg-teal-400/80"
                          style={{ flexGrow: ov.received_messages, flexBasis: 0 }}
                          onMouseEnter={(e) =>
                            showTooltip(
                              e.currentTarget,
                              <div className="space-y-1">
                                <div className="flex items-center gap-1.5 font-medium">
                                  <span className="h-2 w-2 rounded-full bg-teal-600 dark:bg-teal-400" />
                                  <span>收到消息</span>
                                </div>
                                <div className="font-mono text-muted-foreground tabular-nums">
                                  {ov.received_messages.toLocaleString()} 条 · {recvPct}%
                                </div>
                              </div>,
                            )
                          }
                        />
                      )}
                    </div>
                  );
                })()}
                <div className="flex justify-between text-[11px] text-muted-foreground tabular-nums">
                  <span>发出 {ov.sent_messages.toLocaleString()} ({(ov.sent_ratio_x10 / 10).toFixed(1)}%)</span>
                  <span>收到 {ov.received_messages.toLocaleString()}</span>
                </div>
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>活跃天数与跨度</span>
                  <CalendarDays className="h-3.5 w-3.5" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-1.5">
                <div className="text-2xl font-bold tracking-tight tabular-nums">
                  {ov.active_days.toLocaleString()}{" "}
                  <span className="text-sm font-normal text-muted-foreground">天</span>
                </div>
                <div className="text-xs text-muted-foreground tabular-nums">
                  {ov.first_date && ov.last_date
                    ? `${ov.first_date} 至 ${ov.last_date}`
                    : "暂无有效日期记录"}
                </div>
                {ov.peak_hour !== null && ov.peak_weekday !== null && (
                  <Badge variant="outline" className="text-[11px] tabular-nums">
                    高光时段：{WEEKDAY_LABELS[ov.peak_weekday] ?? ""} {String(ov.peak_hour).padStart(2, "0")}:00
                  </Badge>
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>连续聊天与峰值日</span>
                  <Flame className="h-3.5 w-3.5 text-primary" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-1.5">
                <div className="flex items-baseline gap-2 tabular-nums">
                  <span className="text-2xl font-bold tracking-tight">
                    {report.streaks.longest_streak_days} 天
                  </span>
                  <span className="text-xs text-muted-foreground">
                    最近连续 {report.streaks.current_streak_days} 天
                  </span>
                </div>
                <div className="text-[11px] text-muted-foreground tabular-nums">
                  {report.streaks.longest_streak_start
                    ? `最长区间：${report.streaks.longest_streak_start} ~ ${report.streaks.longest_streak_end}`
                    : "暂无连续记录"}
                </div>
                {report.streaks.busiest_day && (
                  <div className="text-[11px] font-medium text-primary tabular-nums">
                    单日峰值：{report.streaks.busiest_day.date}（{report.streaks.busiest_day.count.toLocaleString()} 条）
                  </div>
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>互动会话与文字规模</span>
                  <Users className="h-3.5 w-3.5" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-1.5">
                <div className="text-2xl font-bold tracking-tight tabular-nums">
                  {ov.active_sessions}{" "}
                  <span className="text-sm font-normal text-muted-foreground">个活跃会话</span>
                </div>
                <div className="text-xs text-muted-foreground tabular-nums">
                  私聊 {ov.direct_sessions} 个 · 群聊 {ov.group_sessions} 个
                </div>
                <div className="text-[11px] text-muted-foreground tabular-nums">
                  正文累计约 {ov.total_text_chars.toLocaleString()} 字符
                </div>
              </CardContent>
            </Card>
          </div>

          {/* 24x7 活跃热力图（1:1 正方格矩阵，宽屏不拉伸） */}
          <Card>
            <CardHeader className="pb-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <CardTitle className="text-sm">24 × 7 活跃时间热力图（UTC+8）</CardTitle>
                <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground tabular-nums">
                  <span>低</span>
                  <span className="h-3 w-3 rounded-[3px] border border-border/45 bg-muted/55" />
                  <span className="h-3 w-3 rounded-[3px] bg-primary/20" />
                  <span className="h-3 w-3 rounded-[3px] bg-primary/45" />
                  <span className="h-3 w-3 rounded-[3px] bg-primary/75" />
                  <span className="h-3 w-3 rounded-[3px] bg-primary" />
                  <span>高（峰值 {report.heatmap_max.toLocaleString()} 条/格）</span>
                </div>
              </div>
            </CardHeader>
            <CardContent className="overflow-x-auto pb-5">
              <div className="mx-auto w-full max-w-[664px] space-y-1.5 py-0.5">
                <div className="grid grid-cols-[36px_repeat(24,minmax(14px,22px))] gap-[3px] text-[10px] text-muted-foreground tabular-nums sm:grid-cols-[40px_repeat(24,minmax(16px,22px))] sm:gap-1">
                  <div />
                  {Array.from({ length: 24 }, (_, h) => (
                    <div key={h} className="text-center font-mono">
                      {h % 2 === 0 ? String(h).padStart(2, "0") : ""}
                    </div>
                  ))}
                </div>
                {WEEKDAY_LABELS.map((dayLabel, wdIdx) => (
                  <div
                    key={dayLabel}
                    className="grid grid-cols-[36px_repeat(24,minmax(14px,22px))] items-center gap-[3px] sm:grid-cols-[40px_repeat(24,minmax(16px,22px))] sm:gap-1"
                  >
                    <div className="text-xs font-medium text-muted-foreground">{dayLabel}</div>
                    {Array.from({ length: 24 }, (_, hourIdx) => {
                      const val = report.heatmap_24x7[wdIdx]?.[hourIdx] ?? 0;
                      const hourStr = String(hourIdx).padStart(2, "0");
                      const sharePct =
                        ov.total_messages > 0
                          ? ((val / ov.total_messages) * 100).toFixed(2)
                          : "0.00";
                      const tier = heatTierLabel(val, report.heatmap_max);
                      return (
                        <div
                          key={hourIdx}
                          role="gridcell"
                          aria-label={`${dayLabel} ${hourStr}:00 至 ${hourStr}:59，${val} 条消息`}
                          onMouseEnter={(e) =>
                            showTooltip(
                              e.currentTarget,
                              <div className="space-y-1 whitespace-nowrap">
                                <div className="flex items-center justify-between gap-3">
                                  <span className="font-medium text-foreground">
                                    {dayLabel} · {hourStr}:00–{hourStr}:59
                                  </span>
                                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                    {tier}
                                  </span>
                                </div>
                                <div className="flex items-center justify-between gap-3 font-mono tabular-nums">
                                  <span className="font-semibold text-foreground">
                                    {val.toLocaleString()} 条消息
                                  </span>
                                  <span className="text-muted-foreground">占总计 {sharePct}%</span>
                                </div>
                              </div>,
                            )
                          }
                          onMouseLeave={hideTooltip}
                          className={cn(
                            "aspect-square w-full cursor-pointer rounded-[4px] transition-all duration-100 hover:scale-110 hover:ring-2 hover:ring-foreground/35",
                            heatCellClass(val, report.heatmap_max),
                          )}
                        />
                      );
                    })}
                  </div>
                ))}
                {/* 24 小时柱状汇总 */}
                <div className="grid grid-cols-[36px_repeat(24,minmax(14px,22px))] items-end gap-[3px] border-t border-border/50 pt-3 sm:grid-cols-[40px_repeat(24,minmax(16px,22px))] sm:gap-1">
                  <div className="pb-0.5 text-[11px] font-medium text-muted-foreground">总分布</div>
                  {report.hourly_totals.map((cnt, idx) => {
                    const hourStr = String(idx).padStart(2, "0");
                    const pct = cnt > 0 ? Math.max(8, Math.round((cnt / maxHourTotal) * 100)) : 0;
                    const sharePct =
                      ov.total_messages > 0
                        ? ((cnt / ov.total_messages) * 100).toFixed(1)
                        : "0.0";
                    return (
                      <div
                        key={idx}
                        onMouseEnter={(e) =>
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1">
                              <div className="font-medium text-foreground">
                                {hourStr}:00–{hourStr}:59 时段汇总
                              </div>
                              <div className="flex items-center justify-between gap-3 font-mono tabular-nums">
                                <span className="font-semibold text-foreground">
                                  {cnt.toLocaleString()} 条
                                </span>
                                <span className="text-muted-foreground">占全天 {sharePct}%</span>
                              </div>
                            </div>,
                          )
                        }
                        onMouseLeave={hideTooltip}
                        className="group flex h-10 cursor-pointer items-end"
                      >
                        {cnt > 0 ? (
                          <div
                            className="w-full rounded-t-[3px] bg-primary/70 transition-colors group-hover:bg-primary"
                            style={{ height: `${pct}%` }}
                          />
                        ) : (
                          <div className="h-[2px] w-full rounded-full bg-border/60" />
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            </CardContent>
          </Card>

          {/* 月度趋势 + 媒体分布 */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <Card>
              <CardHeader className="pb-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <CardTitle className="text-sm">月度消息收发趋势</CardTitle>
                  <div className="flex items-center gap-3 text-[11px] text-muted-foreground">
                    <span className="inline-flex items-center gap-1.5">
                      <span className="h-2 w-2 rounded-full bg-primary" />
                      <span>发出</span>
                    </span>
                    <span className="inline-flex items-center gap-1.5">
                      <span className="h-2 w-2 rounded-full bg-teal-600 dark:bg-teal-400" />
                      <span>收到</span>
                    </span>
                  </div>
                </div>
              </CardHeader>
              <CardContent className="space-y-1.5">
                {report.monthly_trend.length === 0 ? (
                  <p className="text-xs text-muted-foreground">当前筛选范围内暂无月度记录。</p>
                ) : (
                  report.monthly_trend.slice(-12).map((m) => {
                    const totalDenom = Math.max(1, m.sent + m.received);
                    const sentShare = ((m.sent / totalDenom) * 100).toFixed(1);
                    const recvShare = ((m.received / totalDenom) * 100).toFixed(1);
                    const peakShare = ((m.total / maxMonthlyTotal) * 100).toFixed(0);
                    return (
                      <div
                        key={m.month}
                        onMouseEnter={(e) =>
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1.5">
                              <div className="flex items-center justify-between gap-3">
                                <span className="font-mono font-semibold text-foreground">
                                  {m.month}
                                </span>
                                <span className="text-[11px] text-muted-foreground tabular-nums">
                                  达峰值 {peakShare}%
                                </span>
                              </div>
                              <div className="font-mono font-medium text-foreground tabular-nums">
                                总计 {m.total.toLocaleString()} 条
                              </div>
                              <div className="space-y-0.5 border-t border-border/60 pt-1 text-[11px] tabular-nums">
                                <div className="flex items-center justify-between gap-3">
                                  <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                                    <span className="h-2 w-2 rounded-full bg-primary" />
                                    <span>发出</span>
                                  </span>
                                  <span className="font-mono text-foreground">
                                    {m.sent.toLocaleString()} ({sentShare}%)
                                  </span>
                                </div>
                                <div className="flex items-center justify-between gap-3">
                                  <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                                    <span className="h-2 w-2 rounded-full bg-teal-600 dark:bg-teal-400" />
                                    <span>收到</span>
                                  </span>
                                  <span className="font-mono text-foreground">
                                    {m.received.toLocaleString()} ({recvShare}%)
                                  </span>
                                </div>
                              </div>
                            </div>,
                          )
                        }
                        onMouseLeave={hideTooltip}
                        className="-mx-2 cursor-default space-y-1.5 rounded-lg px-2 py-1.5 transition-colors hover:bg-accent/45"
                      >
                        <div className="flex items-center justify-between text-xs tabular-nums">
                          <span className="font-mono font-medium">{m.month}</span>
                          <span className="text-muted-foreground">
                            共 {m.total.toLocaleString()}（发 {m.sent.toLocaleString()} / 收 {m.received.toLocaleString()}）
                          </span>
                        </div>
                        <div className="flex h-3 w-full overflow-hidden rounded-full bg-muted/75">
                          {m.total > 0 && (
                            <div
                              className="flex h-full overflow-hidden rounded-full transition-all"
                              style={{
                                width: `${Math.min(100, (m.total / maxMonthlyTotal) * 100).toFixed(2)}%`,
                              }}
                            >
                              {m.sent > 0 && (
                                <div
                                  className="h-full bg-primary transition-all"
                                  style={{ flexGrow: m.sent, flexBasis: 0 }}
                                />
                              )}
                              {m.received > 0 && (
                                <div
                                  className="h-full bg-teal-600/80 transition-all dark:bg-teal-400/80"
                                  style={{ flexGrow: m.received, flexBasis: 0 }}
                                />
                              )}
                            </div>
                          )}
                        </div>
                      </div>
                    );
                  })
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <CardTitle className="text-sm">消息与媒体类型分布</CardTitle>
                  <span className="text-[11px] text-muted-foreground">
                    悬停色块或图例可查看详情
                  </span>
                </div>
              </CardHeader>
              <CardContent className="space-y-3.5">
                <div
                  className="flex h-3.5 w-full overflow-hidden rounded-full bg-muted/75"
                  onMouseLeave={() => {
                    setHoveredMediaKind(null);
                    hideTooltip();
                  }}
                >
                  {report.media_distribution.map((item) => {
                    const pct = Number((item.percent_x10 / 10).toFixed(1));
                    if (pct <= 0 && item.count <= 0) {
                      return null;
                    }
                    const colorClass = MEDIA_COLORS[item.kind_key] ?? "bg-purple-500";
                    const isActiveKind = hoveredMediaKind === item.kind_key;
                    const isDimmed = hoveredMediaKind !== null && !isActiveKind;
                    return (
                      <div
                        key={item.kind_key}
                        onMouseEnter={(e) => {
                          setHoveredMediaKind(item.kind_key);
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1.5">
                              <div className="flex items-center gap-1.5 font-medium text-foreground">
                                <span className={cn("h-2.5 w-2.5 rounded-full", colorClass)} />
                                <span>{item.label}</span>
                              </div>
                              <div className="flex items-center justify-between gap-3 font-mono tabular-nums">
                                <span className="font-semibold text-foreground">
                                  {item.count.toLocaleString()} 条
                                </span>
                                <span className="text-muted-foreground">{pct.toFixed(1)}%</span>
                              </div>
                              <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                                <div
                                  className={cn("h-full rounded-full", colorClass)}
                                  style={{ width: `${Math.min(100, pct)}%` }}
                                />
                              </div>
                            </div>,
                          );
                        }}
                        className={cn(
                          "h-full min-w-[3px] cursor-pointer transition-all duration-150",
                          colorClass,
                          isDimmed && "opacity-35",
                          isActiveKind && "brightness-110",
                        )}
                        style={{ flexGrow: item.count, flexBasis: 0 }}
                      />
                    );
                  })}
                </div>
                <div
                  className="grid grid-cols-1 gap-2 sm:grid-cols-2"
                  onMouseLeave={() => {
                    setHoveredMediaKind(null);
                    hideTooltip();
                  }}
                >
                  {report.media_distribution.map((item) => {
                    const pct = Number((item.percent_x10 / 10).toFixed(1));
                    const colorClass = MEDIA_COLORS[item.kind_key] ?? "bg-purple-500";
                    const isHighlighted = hoveredMediaKind === item.kind_key;
                    return (
                      <div
                        key={item.kind_key}
                        onMouseEnter={(e) => {
                          setHoveredMediaKind(item.kind_key);
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1.5">
                              <div className="flex items-center gap-1.5 font-medium text-foreground">
                                <span className={cn("h-2.5 w-2.5 rounded-full", colorClass)} />
                                <span>{item.label}</span>
                              </div>
                              <div className="flex items-center justify-between gap-3 font-mono tabular-nums">
                                <span className="font-semibold text-foreground">
                                  {item.count.toLocaleString()} 条
                                </span>
                                <span className="text-muted-foreground">{pct.toFixed(1)}%</span>
                              </div>
                              <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                                <div
                                  className={cn("h-full rounded-full", colorClass)}
                                  style={{ width: `${Math.min(100, pct)}%` }}
                                />
                              </div>
                            </div>,
                          );
                        }}
                        className={cn(
                          "cursor-default space-y-1.5 rounded-lg border px-2.5 py-2 text-xs transition-colors",
                          isHighlighted
                            ? "border-primary/50 bg-primary/8"
                            : "bg-background/60 hover:bg-accent/45",
                        )}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2">
                            <span
                              className={cn("h-2.5 w-2.5 shrink-0 rounded-full", colorClass)}
                            />
                            <span className="truncate font-medium">{item.label}</span>
                          </div>
                          <span className="shrink-0 font-mono text-muted-foreground tabular-nums">
                            {item.count.toLocaleString()} ({pct.toFixed(1)}%)
                          </span>
                        </div>
                        <div className="h-1 w-full overflow-hidden rounded-full bg-muted/75">
                          {pct > 0 && (
                            <div
                              className={cn("h-full rounded-full", colorClass)}
                              style={{ width: `${pct.toFixed(1)}%` }}
                            />
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </CardContent>
            </Card>
          </div>

          {/* 联系人排行 + 群成员排行 */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center justify-between text-sm">
                  <span>联系人与会话互动排行</span>
                  <span className="text-[11px] font-normal text-muted-foreground">
                    点击行可下钻该会话
                  </span>
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-2">
                {report.top_contacts.length === 0 ? (
                  <p className="text-xs text-muted-foreground">暂无会话统计数据。</p>
                ) : (
                  report.top_contacts.map((item, idx) => {
                    const widthPct = Math.max(
                      4,
                      Math.round((item.total_messages / maxContactTotal) * 100),
                    );
                    const totalShare =
                      ov.total_messages > 0
                        ? ((item.total_messages / ov.total_messages) * 100).toFixed(1)
                        : "0.0";
                    return (
                      <button
                        key={item.session_id}
                        type="button"
                        onClick={() => setSelectedSessionId(item.session_id)}
                        onMouseEnter={(e) =>
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1">
                              <div className="truncate font-medium text-foreground">
                                #{idx + 1} {item.title}
                              </div>
                              <div className="font-mono text-foreground tabular-nums">
                                共 {item.total_messages.toLocaleString()} 条（占总计 {totalShare}%）
                              </div>
                              <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground tabular-nums">
                                <span>
                                  发 {item.sent_messages.toLocaleString()} / 收 {item.received_messages.toLocaleString()}
                                </span>
                                <span>活跃 {item.active_days} 天</span>
                              </div>
                            </div>,
                          )
                        }
                        onMouseLeave={hideTooltip}
                        className="w-full cursor-pointer rounded-lg border bg-background/60 p-2.5 text-left transition-colors hover:border-primary/45 hover:bg-accent/35"
                      >
                        <div className="flex items-center justify-between gap-2 text-xs">
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="w-5 font-mono text-muted-foreground tabular-nums">
                              #{idx + 1}
                            </span>
                            <span className="truncate font-medium">{item.title}</span>
                            {item.is_group && <Badge variant="outline">群聊</Badge>}
                          </div>
                          <span className="shrink-0 font-mono text-muted-foreground tabular-nums">
                            {item.total_messages.toLocaleString()} 条 · {totalShare}% · {item.active_days} 天
                          </span>
                        </div>
                        <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-muted/75">
                          <div
                            className="h-full rounded-full bg-primary/80 transition-all"
                            style={{ width: `${widthPct}%` }}
                          />
                        </div>
                      </button>
                    );
                  })
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-sm">群成员发言排行</CardTitle>
              </CardHeader>
              <CardContent className="space-y-2">
                {report.top_group_members.length === 0 ? (
                  <p className="text-xs text-muted-foreground">
                    当前范围无群聊发言记录（切换至全部会话或选择群聊可查看）。
                  </p>
                ) : (
                  report.top_group_members.map((member, idx) => {
                    const widthPct = Math.max(
                      4,
                      Math.round((member.message_count / maxMemberTotal) * 100),
                    );
                    const sharePct =
                      typeof member.group_share_x10 === "number"
                        ? (member.group_share_x10 / 10).toFixed(1)
                        : groupMemberFallbackTotal > 0
                          ? ((member.message_count / groupMemberFallbackTotal) * 100).toFixed(1)
                          : "0.0";
                    const totalSharePct =
                      ov.total_messages > 0
                        ? ((member.message_count / ov.total_messages) * 100).toFixed(1)
                        : "0.0";
                    const avgChars =
                      member.message_count > 0
                        ? Math.round(member.text_chars / member.message_count)
                        : 0;
                    return (
                      <div
                        key={`${member.session_id}-${member.sender_id}`}
                        onMouseEnter={(e) =>
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1">
                              <div className="truncate font-medium text-foreground">
                                #{idx + 1} {member.sender_name}
                              </div>
                              <div className="font-mono text-foreground tabular-nums">
                                {member.message_count.toLocaleString()} 条（占该群 {sharePct}%
                                {selectedSessionId === "all" && ov.total_messages > 0
                                  ? ` / 占总计 ${totalSharePct}%`
                                  : ""}
                                ）· {member.text_chars.toLocaleString()} 字
                              </div>
                              <div className="text-[11px] text-muted-foreground tabular-nums">
                                群：{member.session_title} · 均长 {avgChars} 字/条
                              </div>
                            </div>,
                          )
                        }
                        onMouseLeave={hideTooltip}
                        className="cursor-default rounded-lg border bg-background/60 p-2.5 transition-colors hover:bg-accent/35"
                      >
                        <div className="flex items-center justify-between gap-2 text-xs">
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="w-5 font-mono text-muted-foreground tabular-nums">
                              #{idx + 1}
                            </span>
                            <span className="truncate font-medium">
                              {member.sender_name}
                            </span>
                            {member.is_self && <Badge variant="success">我</Badge>}
                          </div>
                          <span className="flex shrink-0 items-center gap-1 font-mono text-muted-foreground tabular-nums">
                            <span>{member.message_count.toLocaleString()} 条</span>
                            <span>·</span>
                            <span className="font-semibold text-teal-700 dark:text-teal-300">
                              {sharePct}%
                            </span>
                            <span>·</span>
                            <span>{member.text_chars.toLocaleString()} 字</span>
                          </span>
                        </div>
                        <div className="mt-1 truncate text-[11px] text-muted-foreground">
                          来自：{member.session_title}
                        </div>
                        <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-muted/75">
                          <div
                            className="h-full rounded-full bg-teal-600/80 transition-all dark:bg-teal-400/80"
                            style={{ width: `${widthPct}%` }}
                          />
                        </div>
                      </div>
                    );
                  })
                )}
              </CardContent>
            </Card>
          </div>

          {/* 本地中文分词词云 + 高频微信表情 */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
            <Card className="lg:col-span-2">
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-sm">
                  <Sparkles className="h-4 w-4 text-primary" />
                  <span>本地中文分词词云（纯离线计算）</span>
                </CardTitle>
              </CardHeader>
              <CardContent>
                {report.word_cloud.length === 0 ? (
                  <p className="text-xs text-muted-foreground">
                    当前筛选范围内暂无足够有效文本词汇。
                  </p>
                ) : (
                  <div className="flex flex-wrap items-center gap-2">
                    {report.word_cloud.map((w, idx) => (
                      <span
                        key={w.word}
                        onMouseEnter={(e) =>
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1">
                              <div className="font-medium text-foreground">「{w.word}」</div>
                              <div className="font-mono text-muted-foreground tabular-nums">
                                出现 {w.count.toLocaleString()} 次 · 词频第 #{idx + 1}
                              </div>
                            </div>,
                          )
                        }
                        onMouseLeave={hideTooltip}
                        className={cn(
                          "inline-flex cursor-default items-center gap-1 rounded-full border transition-transform hover:scale-105",
                          wordFontSizeClass(w.weight),
                          WORD_CLOUD_TONES[idx % WORD_CLOUD_TONES.length],
                        )}
                      >
                        <span>{w.word}</span>
                        <span className="text-[10px] opacity-75 tabular-nums">{w.count}</span>
                      </span>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-sm">
                  <Smile className="h-4 w-4 text-amber-500" />
                  <span>高频微信内置表情</span>
                </CardTitle>
              </CardHeader>
              <CardContent>
                {report.top_emoticons.length === 0 ? (
                  <p className="text-xs text-muted-foreground">
                    暂无微信内置 `[表情]` 统计记录。
                  </p>
                ) : (
                  <div className="grid grid-cols-2 gap-2">
                    {report.top_emoticons.slice(0, 12).map((emo) => (
                      <div
                        key={emo.word}
                        className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-1.5 text-xs"
                      >
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span>{renderWechatTextWithEmoticons(emo.word)}</span>
                          <span className="truncate text-[11px] text-muted-foreground">
                            {emo.word}
                          </span>
                        </div>
                        <span className="font-mono font-medium">{emo.count}</span>
                      </div>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>
          </div>
        </>
      )}
      </div>
      <ChartTooltipOverlay tooltip={tooltip} />
    </div>
  );
}
