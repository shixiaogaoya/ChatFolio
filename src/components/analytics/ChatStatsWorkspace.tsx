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
import { Input } from "@/components/ui/input";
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
  onNavigateToWizard: () => void;
}

type DatePreset = "all" | "30d" | "90d" | "year" | "custom";

const WEEKDAY_LABELS = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

const MEDIA_COLORS: Record<string, string> = {
  text: "bg-emerald-500",
  image: "bg-sky-500",
  emoji: "bg-amber-500",
  voice: "bg-teal-500",
  video: "bg-indigo-500",
  file: "bg-slate-500",
  link: "bg-cyan-500",
  quote: "bg-lime-500",
  merged_forward: "bg-orange-500",
  system: "bg-zinc-400",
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
  if (val <= 0 || maxVal <= 0) return "bg-muted/40";
  const ratio = val / maxVal;
  if (ratio >= 0.75) return "bg-emerald-600 dark:bg-emerald-400";
  if (ratio >= 0.45) return "bg-emerald-500/80 dark:bg-emerald-500/80";
  if (ratio >= 0.2) return "bg-emerald-500/45 dark:bg-emerald-500/50";
  return "bg-emerald-500/20 dark:bg-emerald-500/25";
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
  onNavigateToWizard,
}: ChatStatsWorkspaceProps) {
  const desktopHost = isDesktopHost();
  const [subView, setSubView] = useState<"overview" | "annual">("overview");
  const [sessions, setSessions] = useState<ExportSessionItemDto[]>([]);
  const [selectedSessionId, setSelectedSessionId] = useState<string>("all");
  const [datePreset, setDatePreset] = useState<DatePreset>("all");
  const [customStartDate, setCustomStartDate] = useState<string>("");
  const [customEndDate, setCustomEndDate] = useState<string>("");
  const [includeFolded, setIncludeFolded] = useState<boolean>(false);

  const [report, setReport] = useState<ChatStatsReportDto | null>(null);
  const [loading, setLoading] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const statsReqSeqRef = useRef(0);

  useEffect(() => {
    setSelectedSessionId("all");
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

  useEffect(() => {
    void loadStats();
  }, [loadStats, refreshNonce]);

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

      {subView === "annual" ? (
        <AnnualReportPanel
          activeAccountId={activeAccountId}
          sessions={sessions}
          refreshNonce={refreshNonce}
        />
      ) : (
        <>
      {/* 顶部筛选控制条 */}
      <Card>
        <CardContent className="flex flex-wrap items-center justify-between gap-3 pt-4">
          <div className="flex flex-wrap items-center gap-2.5">
            <select
              aria-label="选择统计会话"
              className="h-8 rounded-md border border-input bg-background px-2.5 text-xs focus:outline-none focus:ring-1 focus:ring-ring"
              value={selectedSessionId}
              onChange={(e) => setSelectedSessionId(e.target.value)}
            >
              <option value="all">全部会话（账号总览）</option>
              {sessions.map((s) => (
                <option key={s.session_id} value={s.session_id}>
                  {s.is_group ? `[群聊] ${s.title}` : s.title}
                </option>
              ))}
            </select>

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
                <Input
                  type="date"
                  className="h-8 w-36 text-xs"
                  value={customStartDate}
                  onChange={(e) => setCustomStartDate(e.target.value)}
                />
                <span className="text-xs text-muted-foreground">至</span>
                <Input
                  type="date"
                  className="h-8 w-36 text-xs"
                  value={customEndDate}
                  onChange={(e) => setCustomEndDate(e.target.value)}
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
                <div className="text-2xl font-bold tracking-tight">
                  {ov.total_messages.toLocaleString()}
                </div>
                <div className="h-2 w-full overflow-hidden rounded-full bg-muted">
                  <div
                    className="h-full bg-emerald-500 transition-all"
                    style={{ width: `${(ov.sent_ratio_x10 / 10).toFixed(1)}%` }}
                  />
                </div>
                <div className="flex justify-between text-[11px] text-muted-foreground">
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
                <div className="text-2xl font-bold tracking-tight">
                  {ov.active_days.toLocaleString()}{" "}
                  <span className="text-sm font-normal text-muted-foreground">天</span>
                </div>
                <div className="text-xs text-muted-foreground">
                  {ov.first_date && ov.last_date
                    ? `${ov.first_date} 至 ${ov.last_date}`
                    : "暂无有效日期记录"}
                </div>
                {ov.peak_hour !== null && ov.peak_weekday !== null && (
                  <Badge variant="outline" className="text-[11px]">
                    高光时段：{WEEKDAY_LABELS[ov.peak_weekday] ?? ""} {String(ov.peak_hour).padStart(2, "0")}:00
                  </Badge>
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>连续聊天与峰值日</span>
                  <Flame className="h-3.5 w-3.5 text-amber-500" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-1.5">
                <div className="flex items-baseline gap-2">
                  <span className="text-2xl font-bold tracking-tight">
                    {report.streaks.longest_streak_days} 天
                  </span>
                  <span className="text-xs text-muted-foreground">
                    最近连续 {report.streaks.current_streak_days} 天
                  </span>
                </div>
                <div className="text-[11px] text-muted-foreground">
                  {report.streaks.longest_streak_start
                    ? `最长区间：${report.streaks.longest_streak_start} ~ ${report.streaks.longest_streak_end}`
                    : "暂无连续记录"}
                </div>
                {report.streaks.busiest_day && (
                  <div className="text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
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
                <div className="text-2xl font-bold tracking-tight">
                  {ov.active_sessions}{" "}
                  <span className="text-sm font-normal text-muted-foreground">个活跃会话</span>
                </div>
                <div className="text-xs text-muted-foreground">
                  私聊 {ov.direct_sessions} 个 · 群聊 {ov.group_sessions} 个
                </div>
                <div className="text-[11px] text-muted-foreground">
                  正文累计约 {ov.total_text_chars.toLocaleString()} 字符
                </div>
              </CardContent>
            </Card>
          </div>

          {/* 24x7 活跃热力图 */}
          <Card>
            <CardHeader className="pb-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <CardTitle className="text-sm">24 × 7 活跃时间热力图（UTC+8）</CardTitle>
                <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                  <span>低</span>
                  <span className="h-2.5 w-2.5 rounded-xs bg-muted/40" />
                  <span className="h-2.5 w-2.5 rounded-xs bg-emerald-500/20" />
                  <span className="h-2.5 w-2.5 rounded-xs bg-emerald-500/45" />
                  <span className="h-2.5 w-2.5 rounded-xs bg-emerald-500/80" />
                  <span className="h-2.5 w-2.5 rounded-xs bg-emerald-600" />
                  <span>高（峰值 {report.heatmap_max} 条/格）</span>
                </div>
              </div>
            </CardHeader>
            <CardContent className="space-y-3 overflow-x-auto">
              <div className="min-w-[620px] space-y-1.5">
                <div className="grid grid-cols-[46px_repeat(24,minmax(0,1fr))] gap-1 text-[10px] text-muted-foreground">
                  <div />
                  {Array.from({ length: 24 }, (_, h) => (
                    <div key={h} className="text-center">
                      {h % 2 === 0 ? String(h).padStart(2, "0") : ""}
                    </div>
                  ))}
                </div>
                {WEEKDAY_LABELS.map((dayLabel, wdIdx) => (
                  <div
                    key={dayLabel}
                    className="grid grid-cols-[46px_repeat(24,minmax(0,1fr))] items-center gap-1"
                  >
                    <div className="text-xs text-muted-foreground">{dayLabel}</div>
                    {Array.from({ length: 24 }, (_, hourIdx) => {
                      const val = report.heatmap_24x7[wdIdx]?.[hourIdx] ?? 0;
                      return (
                        <div
                          key={hourIdx}
                          title={`${dayLabel} ${String(hourIdx).padStart(2, "0")}:00 - ${String(hourIdx).padStart(2, "0")}:59：${val} 条`}
                          className={cn(
                            "h-4 rounded-[3px] transition-colors",
                            heatCellClass(val, report.heatmap_max),
                          )}
                        />
                      );
                    })}
                  </div>
                ))}
                {/* 24 小时柱状汇总 */}
                <div className="grid grid-cols-[46px_repeat(24,minmax(0,1fr))] items-end gap-1 pt-2">
                  <div className="text-[10px] text-muted-foreground">总分布</div>
                  {report.hourly_totals.map((cnt, idx) => {
                    const pct = Math.max(4, Math.round((cnt / maxHourTotal) * 100));
                    return (
                      <div
                        key={idx}
                        title={`${String(idx).padStart(2, "0")} 时共 ${cnt} 条`}
                        className="flex h-8 items-end"
                      >
                        <div
                          className="w-full rounded-t-xs bg-primary/60"
                          style={{ height: `${pct}%` }}
                        />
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
                <CardTitle className="text-sm">月度消息收发趋势</CardTitle>
              </CardHeader>
              <CardContent className="space-y-2.5">
                {report.monthly_trend.length === 0 ? (
                  <p className="text-xs text-muted-foreground">当前筛选范围内暂无月度记录。</p>
                ) : (
                  report.monthly_trend.slice(-12).map((m) => {
                    const sentPct = Math.round((m.sent / maxMonthlyTotal) * 100);
                    const recvPct = Math.round((m.received / maxMonthlyTotal) * 100);
                    return (
                      <div key={m.month} className="space-y-1">
                        <div className="flex items-center justify-between text-xs">
                          <span className="font-mono font-medium">{m.month}</span>
                          <span className="text-muted-foreground">
                            共 {m.total.toLocaleString()}（发 {m.sent} / 收 {m.received}）
                          </span>
                        </div>
                        <div className="flex h-2.5 w-full overflow-hidden rounded-full bg-muted">
                          <div
                            className="bg-emerald-500"
                            style={{ width: `${sentPct}%` }}
                            title={`发出 ${m.sent}`}
                          />
                          <div
                            className="bg-sky-500/80"
                            style={{ width: `${recvPct}%` }}
                            title={`收到 ${m.received}`}
                          />
                        </div>
                      </div>
                    );
                  })
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-sm">消息与媒体类型分布</CardTitle>
              </CardHeader>
              <CardContent className="space-y-3">
                <div className="flex h-3 w-full overflow-hidden rounded-full bg-muted">
                  {report.media_distribution.map((item) => (
                    <div
                      key={item.kind_key}
                      className={cn(MEDIA_COLORS[item.kind_key] ?? "bg-purple-500")}
                      style={{ width: `${(item.percent_x10 / 10).toFixed(1)}%` }}
                      title={`${item.label}：${item.count} 条 (${(item.percent_x10 / 10).toFixed(1)}%)`}
                    />
                  ))}
                </div>
                <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                  {report.media_distribution.map((item) => (
                    <div
                      key={item.kind_key}
                      className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-1.5 text-xs"
                    >
                      <div className="flex items-center gap-2">
                        <span
                          className={cn(
                            "h-2.5 w-2.5 rounded-full",
                            MEDIA_COLORS[item.kind_key] ?? "bg-purple-500",
                          )}
                        />
                        <span>{item.label}</span>
                      </div>
                      <span className="font-mono text-muted-foreground">
                        {item.count.toLocaleString()} ({(item.percent_x10 / 10).toFixed(1)}%)
                      </span>
                    </div>
                  ))}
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
                    return (
                      <button
                        key={item.session_id}
                        type="button"
                        onClick={() => setSelectedSessionId(item.session_id)}
                        className="w-full rounded-md border bg-background/60 p-2 text-left transition-colors hover:border-primary/40"
                      >
                        <div className="flex items-center justify-between gap-2 text-xs">
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="w-5 font-mono text-muted-foreground">
                              #{idx + 1}
                            </span>
                            <span className="truncate font-medium">{item.title}</span>
                            {item.is_group && <Badge variant="outline">群聊</Badge>}
                          </div>
                          <span className="shrink-0 font-mono text-muted-foreground">
                            {item.total_messages.toLocaleString()} 条 · {item.active_days} 天
                          </span>
                        </div>
                        <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-muted">
                          <div
                            className="h-full bg-primary/70"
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
                    return (
                      <div
                        key={`${member.session_id}-${member.sender_id}`}
                        className="rounded-md border bg-background/60 p-2"
                      >
                        <div className="flex items-center justify-between gap-2 text-xs">
                          <div className="flex min-w-0 items-center gap-2">
                            <span className="w-5 font-mono text-muted-foreground">
                              #{idx + 1}
                            </span>
                            <span className="truncate font-medium">
                              {member.sender_name}
                            </span>
                            {member.is_self && <Badge variant="success">我</Badge>}
                          </div>
                          <span className="shrink-0 font-mono text-muted-foreground">
                            {member.message_count.toLocaleString()} 条 · {member.text_chars.toLocaleString()} 字
                          </span>
                        </div>
                        <div className="mt-1 truncate text-[11px] text-muted-foreground">
                          来自：{member.session_title}
                        </div>
                        <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-muted">
                          <div
                            className="h-full bg-emerald-500/75"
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
                        title={`${w.word}：出现 ${w.count} 次`}
                        className={cn(
                          "inline-flex items-center gap-1 rounded-full border transition-transform hover:scale-105",
                          wordFontSizeClass(w.weight),
                          WORD_CLOUD_TONES[idx % WORD_CLOUD_TONES.length],
                        )}
                      >
                        <span>{w.word}</span>
                        <span className="text-[10px] opacity-75">{w.count}</span>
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
        </>
      )}
    </div>
  );
}
