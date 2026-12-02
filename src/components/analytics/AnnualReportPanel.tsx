import {
  AlertCircle,
  CalendarHeart,
  Clock,
  Download,
  Flame,
  FolderOpen,
  HeartHandshake,
  Moon,
  RefreshCw,
  Smile,
  Sparkles,
  Sun,
  UserRound,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { ChartTooltipOverlay, useChartTooltip } from "@/components/ui/chart-tooltip";
import { Input } from "@/components/ui/input";
import { Select, type SelectOption } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import {
  type AnnualHighlightMessageDto,
  type AnnualReportDataDto,
  type AnnualReportExportReportDto,
  type ExportSessionItemDto,
  exportAnnualReportHtml,
  getAnnualReport,
  getDefaultExportDir,
  isDesktopHost,
  parseAppError,
  pickDirectory,
  validateExportOutputDirInput,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface AnnualReportPanelProps {
  activeAccountId: string | null;
  sessions: ExportSessionItemDto[];
  refreshNonce?: number;
  isActive?: boolean;
  onBusyChange?: (busy: boolean) => void;
}

function HighlightCard({
  label,
  item,
}: {
  label: string;
  item: AnnualHighlightMessageDto | null;
}) {
  if (!item) {
    return (
      <div className="rounded-lg border bg-background/60 p-3 text-xs text-muted-foreground">
        <div className="font-medium text-foreground">{label}</div>
        <div className="mt-1">当年暂无匹配时段记录。</div>
      </div>
    );
  }
  return (
    <div className="rounded-lg border bg-background/60 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <span className="font-medium text-foreground">{label}</span>
        <span>
          {item.date} {item.time_hms}
        </span>
      </div>
      <div className="mt-1 text-xs text-muted-foreground">
        {item.sender_name || (item.is_self ? "我" : "对方")} · {item.session_title}
      </div>
      <div className="mt-1.5 text-sm leading-relaxed">
        {renderWechatTextWithEmoticons(item.snippet)}
      </div>
    </div>
  );
}

export function AnnualReportPanel({
  activeAccountId,
  sessions,
  refreshNonce = 0,
  isActive = true,
  onBusyChange,
}: AnnualReportPanelProps) {
  const desktopHost = isDesktopHost();
  const currentYear = new Date().getFullYear();
  const [peerSessionId, setPeerSessionId] = useState<string>("");
  const [selectedYear, setSelectedYear] = useState<number | null>(null);
  const [includeFolded, setIncludeFolded] = useState<boolean>(false);

  const [report, setReport] = useState<AnnualReportDataDto | null>(null);
  const [loading, setLoading] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const [exportDir, setExportDir] = useState<string>(
    desktopHost ? "" : "C:\\ChatFolioExports\\annual-report",
  );
  const [isExporting, setIsExporting] = useState<boolean>(false);
  const [exportResult, setExportResult] =
    useState<AnnualReportExportReportDto | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const { tooltip, showTooltip, hideTooltip } = useChartTooltip();
  const annualReqSeqRef = useRef(0);
  const hasLoadedOnceRef = useRef(false);
  const pendingReloadRef = useRef(false);
  const prevAccountIdRef = useRef<string | null>(activeAccountId);
  const prevRefreshNonceRef = useRef<number>(refreshNonce);
  const prevQueryKeyRef = useRef<string>("");

  useEffect(() => {
    if (!isActive) {
      hideTooltip();
    }
  }, [hideTooltip, isActive]);

  useEffect(() => {
    onBusyChange?.(loading);
    return () => {
      onBusyChange?.(false);
    };
  }, [loading, onBusyChange]);

  useEffect(() => {
    if (prevAccountIdRef.current !== activeAccountId) {
      prevAccountIdRef.current = activeAccountId;
      annualReqSeqRef.current += 1;
      setPeerSessionId("");
      setSelectedYear(null);
      setReport(null);
      setErrorMsg(null);
      setLoading(false);
      setExportResult(null);
      setExportError(null);
      hasLoadedOnceRef.current = false;
      pendingReloadRef.current = true;
    }
  }, [activeAccountId]);

  useEffect(() => {
    let cancelled = false;
    void getDefaultExportDir()
      .then((dir) => {
        if (!cancelled && dir) setExportDir(dir);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const loadAnnual = useCallback(async () => {
    if (desktopHost && !activeAccountId) {
      annualReqSeqRef.current += 1;
      setReport(null);
      setLoading(false);
      return;
    }
    const reqSeq = ++annualReqSeqRef.current;
    setLoading(true);
    setErrorMsg(null);
    setExportResult(null);
    try {
      const res = await getAnnualReport({
        account_id: activeAccountId,
        year: selectedYear,
        peer_session_id: peerSessionId || null,
        include_folded_groups: includeFolded,
      });
      if (reqSeq !== annualReqSeqRef.current) {
        return;
      }
      hasLoadedOnceRef.current = true;
      setReport(res);
    } catch (err) {
      if (reqSeq !== annualReqSeqRef.current) {
        return;
      }
      setErrorMsg(parseAppError(err).message);
    } finally {
      if (reqSeq === annualReqSeqRef.current) {
        setLoading(false);
      }
    }
  }, [
    activeAccountId,
    desktopHost,
    includeFolded,
    peerSessionId,
    selectedYear,
  ]);

  const queryKey = `${peerSessionId}|${selectedYear ?? "auto"}|${includeFolded}`;

  useEffect(() => {
    const refreshChanged = prevRefreshNonceRef.current !== refreshNonce;
    prevRefreshNonceRef.current = refreshNonce;
    const queryChanged = prevQueryKeyRef.current !== queryKey;
    prevQueryKeyRef.current = queryKey;

    if (refreshChanged || queryChanged) {
      if (isActive) {
        pendingReloadRef.current = false;
        void loadAnnual();
        return;
      }
      pendingReloadRef.current = true;
      return;
    }

    if (isActive && (!hasLoadedOnceRef.current || pendingReloadRef.current)) {
      pendingReloadRef.current = false;
      void loadAnnual();
    }
  }, [isActive, loadAnnual, queryKey, refreshNonce]);

  const dirValidationError = validateExportOutputDirInput(exportDir);

  const handlePickExportDir = async () => {
    try {
      const picked = await pickDirectory();
      if (picked) {
        setExportDir(picked);
        setExportError(null);
      }
    } catch (err) {
      setExportError(parseAppError(err).message);
    }
  };

  const handleExportHtml = async () => {
    if (!report || loading || isExporting) return;
    if (dirValidationError) {
      setExportError(dirValidationError);
      return;
    }
    setIsExporting(true);
    setExportError(null);
    try {
      const res = await exportAnnualReportHtml({
        account_id: activeAccountId,
        year: selectedYear ?? report.year,
        peer_session_id: peerSessionId || null,
        include_folded_groups: includeFolded,
        output_dir: exportDir,
        theme_default: "light",
      });
      setExportResult(res);
    } catch (err) {
      setExportError(parseAppError(err).message);
    } finally {
      setIsExporting(false);
    }
  };

  const maxMonthlyTotal = Math.max(
    1,
    ...(report?.monthly_trend.map((m) => m.total) ?? [1]),
  );
  const maxHourTotal = Math.max(
    1,
    ...(report?.schedule.hourly_totals ?? [1]),
  );

  const sessionOptions = useMemo<SelectOption[]>(
    () => [
      { value: "", label: "全账号（个人年度总览）" },
      ...sessions.map((s) => ({
        value: s.session_id,
        label: s.is_group ? `[群聊] ${s.title}` : s.title,
      })),
    ],
    [sessions],
  );

  const yearOptions = useMemo<SelectOption[]>(() => {
    if (loading && !report) {
      return [{ value: "", label: "扫描年份中..." }];
    }
    const years = report?.available_years.length
      ? report.available_years
      : [report?.year ?? currentYear];
    return years.map((yr) => ({
      value: String(yr),
      label: `${yr} 年`,
    }));
  }, [currentYear, loading, report]);

  return (
    <div className="space-y-5">
      {/* 年度与模式控制栏 */}
      <Card>
        <CardContent className="space-y-3 pt-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-2">
              <div className="flex items-center rounded-md border bg-muted/40 p-0.5">
                <button
                  type="button"
                  onClick={() => {
                    setPeerSessionId("");
                    setSelectedYear(null);
                  }}
                  className={cn(
                    "flex items-center gap-1.5 rounded px-2.5 py-1 text-xs transition-colors",
                    !peerSessionId
                      ? "bg-background font-medium text-foreground shadow-xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <UserRound className="h-3.5 w-3.5" />
                  <span>个人年度报告</span>
                </button>
                <button
                  type="button"
                  disabled={sessions.length === 0}
                  onClick={() => {
                    if (!peerSessionId && sessions.length > 0) {
                      setPeerSessionId(sessions[0].session_id);
                      setSelectedYear(null);
                    }
                  }}
                  className={cn(
                    "flex items-center gap-1.5 rounded px-2.5 py-1 text-xs transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                    peerSessionId
                      ? "bg-background font-medium text-foreground shadow-xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <HeartHandshake className="h-3.5 w-3.5" />
                  <span>双人互动年报</span>
                </button>
              </div>

              <Select
                ariaLabel="选择年度报告对象"
                size="sm"
                className="w-56 max-w-64"
                value={peerSessionId}
                options={sessionOptions}
                onChange={(val) => {
                  setPeerSessionId(val);
                  setSelectedYear(null);
                }}
              />

              <Select
                ariaLabel="选择年份"
                size="sm"
                className="w-28"
                searchable={false}
                disabled={loading && !report}
                value={String(selectedYear ?? report?.year ?? "")}
                options={yearOptions}
                onChange={(val) => {
                  const num = Number(val);
                  setSelectedYear(Number.isFinite(num) && num > 0 ? num : null);
                }}
              />
            </div>

            <div className="flex items-center gap-3">
              {!peerSessionId && (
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
                onClick={() => void loadAnnual()}
              >
                <RefreshCw
                  className={cn("h-3.5 w-3.5", loading && "animate-spin")}
                />
                <span>{loading ? "生成中..." : "刷新年报"}</span>
              </Button>
            </div>
          </div>

          {/* 离线 HTML 导出条 */}
          <div className="flex flex-wrap items-center gap-2 rounded-lg border bg-background/60 p-2.5">
            <span className="text-xs font-medium text-muted-foreground">
              分享导出目录：
            </span>
            <Input
              className="h-8 min-w-52 flex-1 font-mono text-xs"
              value={exportDir}
              placeholder="选择非受保护的本地导出目录..."
              onChange={(e) => {
                setExportDir(e.target.value);
                setExportError(null);
              }}
            />
            {desktopHost && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void handlePickExportDir()}
              >
                <FolderOpen className="h-3.5 w-3.5" />
                <span>选择目录</span>
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              disabled={!report || loading || isExporting || Boolean(dirValidationError)}
              onClick={() => void handleExportHtml()}
            >
              <Download className="h-3.5 w-3.5" />
              <span>{isExporting ? "导出中..." : "导出离线 HTML 分享页"}</span>
            </Button>
          </div>
          {dirValidationError && (
            <p className="text-xs text-destructive">{dirValidationError}</p>
          )}
          {exportError && (
            <p className="text-xs text-destructive">{exportError}</p>
          )}
          {exportResult && (
            <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
              已生成纯离线单文件分享页（可直接双击在浏览器打开）：
              <span className="ml-1 font-mono break-all">
                {exportResult.html_path}
              </span>
              <span className="ml-2 text-muted-foreground">
                ({(exportResult.byte_len / 1024).toFixed(1)} KB)
              </span>
            </div>
          )}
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
              正在生成年度报告并探测可用年份，切换其他页面时统计会在后台继续进行…
            </span>
          </CardContent>
        </Card>
      )}

      {report && (
        <>
          {/* 年度封面与画像卡片 */}
          <Card className="border-primary/25 bg-gradient-to-br from-card to-primary/5">
            <CardContent className="space-y-4 pt-6">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <Badge variant="default">
                  {report.mode === "duo" ? "双人互动年报" : "个人年度报告"} ·{" "}
                  {report.year}
                </Badge>
                <span className="font-mono text-xs text-muted-foreground">
                  {report.account_id}
                </span>
              </div>
              <div>
                <h2 className="text-2xl font-bold tracking-tight">
                  {report.mode === "duo"
                    ? `我与「${report.peer_title ?? report.peer_session_id}」的 ${report.year} 年`
                    : `${report.self_display_name || report.account_id} 的 ${report.year} 年度聊天记忆`}
                </h2>
                <p className="mt-1 text-sm text-muted-foreground">
                  共留下 {report.total_messages.toLocaleString()} 条消息 · 陪伴{" "}
                  {report.active_days} 个日夜 · 累计{" "}
                  {report.total_text_chars.toLocaleString()} 字
                </p>
              </div>
              <div className="rounded-lg border-l-4 border-primary bg-background/70 px-4 py-3">
                <div className="flex items-center gap-2 text-sm font-semibold text-primary">
                  <CalendarHeart className="h-4 w-4" />
                  <span>年度互动画像：{report.persona.title}</span>
                </div>
                <p className="mt-1 text-xs text-muted-foreground">
                  {report.persona.summary}
                </p>
              </div>
            </CardContent>
          </Card>

          {/* 双人互动专项指标 */}
          {report.mode === "duo" && report.duo_metrics && (
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
              <Card>
                <CardHeader className="pb-1">
                  <CardTitle className="text-xs text-muted-foreground">
                    共同活跃天数
                  </CardTitle>
                </CardHeader>
                <CardContent>
                  <div className="text-2xl font-bold">
                    {report.duo_metrics.mutual_active_days} 天
                  </div>
                  <div className="text-xs text-muted-foreground">
                    双方均有发言的日期
                  </div>
                </CardContent>
              </Card>
              <Card>
                <CardHeader className="pb-1">
                  <CardTitle className="text-xs text-muted-foreground">
                    主动发起对比
                  </CardTitle>
                </CardHeader>
                <CardContent>
                  <div className="text-2xl font-bold">
                    {report.duo_metrics.self_initiated_days} vs{" "}
                    {report.duo_metrics.peer_initiated_days}
                  </div>
                  <div className="text-xs text-muted-foreground">
                    我先开口 / 对方先开口天数
                  </div>
                </CardContent>
              </Card>
              <Card>
                <CardHeader className="pb-1">
                  <CardTitle className="text-xs text-muted-foreground">
                    单条平均字数
                  </CardTitle>
                </CardHeader>
                <CardContent>
                  <div className="text-2xl font-bold">
                    {report.duo_metrics.self_avg_chars} vs{" "}
                    {report.duo_metrics.peer_avg_chars}
                  </div>
                  <div className="text-xs text-muted-foreground">
                    我方平均 / 对方平均字符数
                  </div>
                </CardContent>
              </Card>
              <Card>
                <CardHeader className="pb-1">
                  <CardTitle className="text-xs text-muted-foreground">
                    热聊最高单日
                  </CardTitle>
                </CardHeader>
                <CardContent>
                  <div className="text-2xl font-bold">
                    {report.duo_metrics.longest_single_day_count} 条
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {report.duo_metrics.longest_single_day_date ?? "暂无"}
                  </div>
                </CardContent>
              </Card>
            </div>
          )}

          {/* 12 个月年度柱状趋势 */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center justify-between text-sm">
                <span>{report.year} 年 12 个月活跃节拍</span>
                {report.busiest_month && (
                  <Badge variant="outline" className="tabular-nums">
                    年度最高月：{report.busiest_month.month}（
                    {report.busiest_month.total.toLocaleString()} 条）
                  </Badge>
                )}
              </CardTitle>
            </CardHeader>
            <CardContent>
              <div className="grid h-40 grid-cols-12 items-end gap-2 pt-4">
                {report.monthly_trend.map((m) => {
                  const pct =
                    m.total > 0
                      ? Math.max(6, Math.round((m.total / maxMonthlyTotal) * 100))
                      : 0;
                  const totalDenom = Math.max(1, m.sent + m.received);
                  const sentShare = ((m.sent / totalDenom) * 100).toFixed(1);
                  const recvShare = ((m.received / totalDenom) * 100).toFixed(1);
                  return (
                    <div
                      key={m.month}
                      onMouseEnter={(e) =>
                        showTooltip(
                          e.currentTarget,
                          <div className="space-y-1">
                            <div className="font-mono font-semibold text-foreground">
                              {m.month}
                            </div>
                            <div className="font-mono text-foreground tabular-nums">
                              共 {m.total.toLocaleString()} 条消息
                            </div>
                            <div className="flex items-center justify-between gap-3 text-[11px] text-muted-foreground tabular-nums">
                              <span>
                                发 {m.sent.toLocaleString()} ({sentShare}%)
                              </span>
                              <span>
                                收 {m.received.toLocaleString()} ({recvShare}%)
                              </span>
                            </div>
                          </div>,
                        )
                      }
                      onMouseLeave={hideTooltip}
                      className="group flex h-full cursor-pointer flex-col items-center justify-end gap-1.5 rounded-md px-0.5 py-0.5 transition-colors hover:bg-accent/45"
                    >
                      <span className="font-mono text-[10px] text-muted-foreground tabular-nums">
                        {m.total > 0 ? m.total.toLocaleString() : ""}
                      </span>
                      <div className="flex w-full flex-1 items-end">
                        {m.total > 0 ? (
                          <div
                            className="w-full rounded-t-[4px] bg-primary/75 transition-colors group-hover:bg-primary"
                            style={{ height: `${pct}%` }}
                          />
                        ) : (
                          <div className="h-[2px] w-full rounded-full bg-border/60" />
                        )}
                      </div>
                      <span className="text-[11px] text-muted-foreground tabular-nums">
                        {m.month.slice(5)}月
                      </span>
                    </div>
                  );
                })}
              </div>
            </CardContent>
          </Card>

          {/* 早晚作息画像 + 年度首末纪念 */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center justify-between text-sm">
                  <span className="flex items-center gap-2">
                    <Clock className="h-4 w-4 text-primary" />
                    <span>早晚聊天作息 · {report.schedule.chronotype_label}</span>
                  </span>
                  <Flame className="h-4 w-4 text-primary" />
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-3">
                <p className="text-xs text-muted-foreground">
                  {report.schedule.chronotype_desc}
                </p>
                <div className="grid grid-cols-2 gap-2 text-xs">
                  <div className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-2">
                    <span className="flex items-center gap-1.5">
                      <Sun className="h-3.5 w-3.5 text-amber-500" />
                      <span>清晨 (06-11)</span>
                    </span>
                    <span className="font-mono font-semibold tabular-nums">
                      {report.schedule.morning_count.toLocaleString()}
                    </span>
                  </div>
                  <div className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-2">
                    <span>午后 (12-17)</span>
                    <span className="font-mono font-semibold tabular-nums">
                      {report.schedule.afternoon_count.toLocaleString()}
                    </span>
                  </div>
                  <div className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-2">
                    <span>晚间 (18-22)</span>
                    <span className="font-mono font-semibold tabular-nums">
                      {report.schedule.evening_count.toLocaleString()}
                    </span>
                  </div>
                  <div className="flex items-center justify-between rounded-md border bg-background/60 px-2.5 py-2">
                    <span className="flex items-center gap-1.5">
                      <Moon className="h-3.5 w-3.5 text-indigo-400" />
                      <span>深夜 (23-05)</span>
                    </span>
                    <span className="font-mono font-semibold tabular-nums">
                      {report.schedule.late_night_count.toLocaleString()}
                    </span>
                  </div>
                </div>
                <div className="space-y-1 pt-1">
                  <div className="flex h-12 items-end gap-1">
                    {report.schedule.hourly_totals.map((cnt, hr) => {
                      const hourStr = String(hr).padStart(2, "0");
                      const sharePct =
                        report.total_messages > 0
                          ? ((cnt / report.total_messages) * 100).toFixed(1)
                          : "0.0";
                      return (
                        <div
                          key={hr}
                          onMouseEnter={(e) =>
                            showTooltip(
                              e.currentTarget,
                              <div className="space-y-1">
                                <div className="font-medium text-foreground">
                                  {hourStr}:00–{hourStr}:59 作息分布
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
                          className="group flex h-full flex-1 cursor-pointer items-end"
                        >
                          {cnt > 0 ? (
                            <div
                              className="w-full rounded-t-[2px] bg-primary/70 transition-colors group-hover:bg-primary"
                              style={{
                                height: `${Math.max(8, Math.round((cnt / maxHourTotal) * 100))}%`,
                              }}
                            />
                          ) : (
                            <div className="h-[2px] w-full rounded-full bg-border/60" />
                          )}
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex justify-between font-mono text-[10px] text-muted-foreground tabular-nums">
                    <span>00时</span>
                    <span>06时</span>
                    <span>12时</span>
                    <span>18时</span>
                    <span>23时</span>
                  </div>
                </div>
                <div className="space-y-2">
                  <HighlightCard
                    label="年度清晨最早发言"
                    item={report.schedule.earliest_message}
                  />
                  <HighlightCard
                    label="年度深夜最晚发言"
                    item={report.schedule.latest_night_message}
                  />
                </div>
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-sm">年度纪念瞬间与好友排行</CardTitle>
              </CardHeader>
              <CardContent className="space-y-3">
                <HighlightCard
                  label="这一年的第一条对话"
                  item={report.first_message_of_year}
                />
                <HighlightCard
                  label="这一年的最后一条对话"
                  item={report.last_message_of_year}
                />
                {report.mode === "personal" && report.top_contacts.length > 0 && (
                  <div className="space-y-1.5 pt-1">
                    <div className="flex items-center justify-between text-xs text-muted-foreground">
                      <span>年度联系最紧密好友</span>
                      <span>点击切为双人年报</span>
                    </div>
                    {report.top_contacts.slice(0, 5).map((ct, idx) => (
                      <button
                        key={ct.session_id}
                        type="button"
                        onClick={() => setPeerSessionId(ct.session_id)}
                        className="flex w-full items-center justify-between rounded-md border bg-background/60 px-2.5 py-1.5 text-xs transition-colors hover:border-primary/40"
                      >
                        <span className="truncate font-medium">
                          #{idx + 1} {ct.title}
                        </span>
                        <span className="shrink-0 font-mono text-muted-foreground">
                          {ct.total_messages.toLocaleString()} 条 · {ct.active_days} 天
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>
          </div>

          {/* 年度关键词 + 高频表情 */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
            <Card className="lg:col-span-2">
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-sm">
                  <Sparkles className="h-4 w-4 text-primary" />
                  <span>{report.year} 年度关键词</span>
                </CardTitle>
              </CardHeader>
              <CardContent>
                {report.annual_keywords.length === 0 ? (
                  <p className="text-xs text-muted-foreground">
                    当年暂无足够文本提取关键词。
                  </p>
                ) : (
                  <div className="flex flex-wrap items-center gap-2">
                    {report.annual_keywords.map((kw) => (
                      <Badge
                        key={kw.word}
                        variant="outline"
                        className="gap-1.5 px-3 py-1"
                        style={{
                          fontSize: `${Math.max(12, Math.min(18, 11 + Math.round(kw.weight / 14)))}px`,
                        }}
                      >
                        <span>{kw.word}</span>
                        <span className="text-[10px] text-muted-foreground">
                          {kw.count}
                        </span>
                      </Badge>
                    ))}
                  </div>
                )}
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-sm">
                  <Smile className="h-4 w-4 text-amber-500" />
                  <span>年度高频表情</span>
                </CardTitle>
              </CardHeader>
              <CardContent>
                {report.top_emoticons.length === 0 ? (
                  <p className="text-xs text-muted-foreground">
                    当年暂无微信 `[表情]` 统计记录。
                  </p>
                ) : (
                  <div className="grid grid-cols-2 gap-2">
                    {report.top_emoticons.slice(0, 10).map((emo) => (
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
      <ChartTooltipOverlay tooltip={tooltip} />
    </div>
  );
}
