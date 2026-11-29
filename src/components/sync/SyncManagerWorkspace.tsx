import {
  AlertCircle,
  AlertTriangle,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Database,
  FileAudio,
  FileImage,
  FileWarning,
  HardDrive,
  KeyRound,
  Loader2,
  MessageSquare,
  RefreshCw,
  RotateCw,
  Search,
  ShieldAlert,
  ShieldCheck,
  Trash2,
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
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  formatByteSize,
  formatMessageTime,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  type CleanMediaCacheInput,
  cleanMediaCache,
  type FtsSyncSummaryDto,
  getMediaCacheStats,
  getSyncOverview,
  type IncrementalSyncReportDto,
  type MediaCacheCleanReportDto,
  type MediaCacheCleanScope,
  type MediaCacheStatsDto,
  onSyncProgress,
  parseAppError,
  runIncrementalSync,
  type SyncDiffReason,
  type SyncOverviewDto,
  type SyncProgressDto,
  type SyncProgressStage,
  syncFtsIndex,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface SyncManagerWorkspaceProps {
  activeAccountId: string | null;
  onNavigateToWizard: () => void;
  onNavigateToSearch: () => void;
  onNavigateToChat: () => void;
  onSyncCompleted: () => void;
}

const SYNC_STAGES: { stage: SyncProgressStage; label: string }[] = [
  { stage: "verifying_vault", label: "校验保险库" },
  { stage: "decrypting_dbs", label: "解密与合并 WAL" },
  { stage: "updating_fts", label: "联动全文索引" },
  { stage: "completed", label: "同步完成" },
];

const DIFF_REASON_META: Record<
  SyncDiffReason,
  { label: string; variant: "default" | "secondary" | "warning" | "destructive" }
> = {
  new_db: { label: "新增库", variant: "default" },
  target_missing: { label: "本地副本缺失", variant: "destructive" },
  db_modified: { label: "主库已变更", variant: "warning" },
  wal_modified: { label: "仅 WAL 变更", variant: "warning" },
  db_and_wal_modified: { label: "主库与 WAL 变更", variant: "warning" },
};

const SOURCE_KIND_LABELS: Readonly<Record<string, string>> = {
  auto_default: "默认目录",
  auto_registry: "注册表探测",
  auto_config: "配置探测",
  manual_offline: "离线目录",
  vault_only: "仅保险库",
};

const CLEAN_SCOPE_OPTIONS: {
  scope: MediaCacheCleanScope;
  label: string;
  description: string;
}[] = [
  {
    scope: "all",
    label: "清理全部缓存",
    description:
      "清理当前账号 media-cache/ 顶层全部已解码图片、语音与临时文件，后续浏览时按需重新解码。",
  },
  {
    scope: "images_only",
    label: "仅清理图片",
    description:
      "仅清理已解码图片缓存（jpg/png/gif/webp/bmp），保留语音 WAV 与其他文件。",
  },
  {
    scope: "audio_only",
    label: "仅清理语音",
    description:
      "仅清理已解码 WAV 语音缓存，保留图片与其他文件，再次播放时可按需重解。",
  },
  {
    scope: "temp_files_only",
    label: "仅清理临时文件",
    description:
      "仅清理 .tmp 等临时残余文件，完整保留已解码的图片与语音缓存。",
  },
];

const OLDER_THAN_OPTIONS: { value: number | null; label: string }[] = [
  { value: null, label: "全部时间" },
  { value: 7, label: "仅 7 天前" },
  { value: 30, label: "仅 30 天前" },
  { value: 90, label: "仅 90 天前" },
];

function formatSourceKind(sourceKind: string): string {
  return SOURCE_KIND_LABELS[sourceKind] ?? sourceKind;
}

function getStageOrder(stage: SyncProgressStage): number {
  return SYNC_STAGES.findIndex((item) => item.stage === stage);
}

export function SyncManagerWorkspace({
  activeAccountId,
  onNavigateToWizard,
  onNavigateToSearch,
  onNavigateToChat,
  onSyncCompleted,
}: SyncManagerWorkspaceProps) {
  const accountSeqRef = useRef(0);

  const [overview, setOverview] = useState<SyncOverviewDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [overviewError, setOverviewError] = useState<AppError | null>(null);

  const [updateFts, setUpdateFts] = useState(true);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [forceFullDecrypt, setForceFullDecrypt] = useState(false);
  const [rebuildFts, setRebuildFts] = useState(false);

  const [isSyncing, setIsSyncing] = useState(false);
  const [syncProgress, setSyncProgress] = useState<SyncProgressDto | null>(null);
  const [lastSyncReport, setLastSyncReport] =
    useState<IncrementalSyncReportDto | null>(null);
  const [syncError, setSyncError] = useState<AppError | null>(null);

  const [isFtsSyncing, setIsFtsSyncing] = useState(false);
  const [standaloneFtsReport, setStandaloneFtsReport] =
    useState<FtsSyncSummaryDto | null>(null);

  const [olderThanDays, setOlderThanDays] = useState<number | null>(null);
  const [pendingCleanScope, setPendingCleanScope] =
    useState<MediaCacheCleanScope | null>(null);
  const [dryRunReport, setDryRunReport] =
    useState<MediaCacheCleanReportDto | null>(null);
  const [isDryRunning, setIsDryRunning] = useState(false);
  const [isCleaning, setIsCleaning] = useState(false);
  const [cleanReport, setCleanReport] =
    useState<MediaCacheCleanReportDto | null>(null);
  const [cleanError, setCleanError] = useState<AppError | null>(null);

  const loadOverview = useCallback(async () => {
    const capturedSeq = accountSeqRef.current;
    setLoading(true);
    setOverviewError(null);

    if (!activeAccountId) {
      setOverview(null);
      setLoading(false);
      return;
    }

    try {
      const next = await getSyncOverview(activeAccountId);
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setOverview(next);
    } catch (err) {
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setOverviewError(parseAppError(err));
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setLoading(false);
      }
    }
  }, [activeAccountId]);

  useEffect(() => {
    accountSeqRef.current += 1;
    setOverview(null);
    setOverviewError(null);
    setSyncProgress(null);
    setLastSyncReport(null);
    setSyncError(null);
    setStandaloneFtsReport(null);
    setPendingCleanScope(null);
    setDryRunReport(null);
    setCleanReport(null);
    setCleanError(null);
    setIsSyncing(false);
    setIsFtsSyncing(false);
    setIsDryRunning(false);
    setIsCleaning(false);

    void loadOverview();
  }, [activeAccountId, loadOverview]);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void onSyncProgress((progress) => {
      if (!active) {
        return;
      }
      const targetAccount = overview?.account_id ?? activeAccountId;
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
  }, [activeAccountId, overview?.account_id]);

  const handleRunIncrementalSync = async () => {
    if (!activeAccountId || !overview?.source_available) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsSyncing(true);
    setSyncError(null);
    setStandaloneFtsReport(null);
    setSyncProgress({
      account_id: overview.account_id,
      stage: "verifying_vault",
      message: "正在准备执行增量同步...",
    });

    try {
      const report = await runIncrementalSync({
        account_id: activeAccountId,
        force_full_decrypt: forceFullDecrypt,
        update_fts: updateFts || rebuildFts,
        rebuild_fts: rebuildFts,
      });
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setLastSyncReport(report);
      onSyncCompleted();
      await loadOverview();
    } catch (err) {
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setSyncError(parseAppError(err));
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsSyncing(false);
      }
    }
  };

  const handleStandaloneFtsSync = async (rebuild: boolean) => {
    if (!activeAccountId) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsFtsSyncing(true);
    setSyncError(null);
    setStandaloneFtsReport(null);

    try {
      const summary = await syncFtsIndex({
        account_id: activeAccountId,
        rebuild,
      });
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setStandaloneFtsReport(summary);
      onSyncCompleted();
      await loadOverview();
    } catch (err) {
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setSyncError(parseAppError(err));
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsFtsSyncing(false);
      }
    }
  };

  const refreshMediaStatsOnly = async () => {
    if (!activeAccountId) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    try {
      const stats: MediaCacheStatsDto = await getMediaCacheStats(activeAccountId);
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setOverview((prev) => (prev ? { ...prev, media_cache: stats } : prev));
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setCleanError(parseAppError(err));
      }
    }
  };

  const handleRequestCleanScope = (scope: MediaCacheCleanScope) => {
    setCleanError(null);
    setDryRunReport(null);
    setPendingCleanScope(scope);
  };

  const handleRunCleanDryRun = async () => {
    if (!activeAccountId || !pendingCleanScope) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsDryRunning(true);
    setCleanError(null);

    try {
      const input: CleanMediaCacheInput = {
        account_id: activeAccountId,
        scope: pendingCleanScope,
        older_than_days: olderThanDays,
        dry_run: true,
      };
      const report = await cleanMediaCache(input);
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setDryRunReport(report);
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setCleanError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsDryRunning(false);
      }
    }
  };

  const handleConfirmClean = async () => {
    if (!activeAccountId || !pendingCleanScope) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsCleaning(true);
    setCleanError(null);

    try {
      const input: CleanMediaCacheInput = {
        account_id: activeAccountId,
        scope: pendingCleanScope,
        older_than_days: olderThanDays,
        dry_run: false,
      };
      const report = await cleanMediaCache(input);
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setCleanReport(report);
      setPendingCleanScope(null);
      setDryRunReport(null);
      onSyncCompleted();
      await refreshMediaStatsOnly();
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setCleanError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsCleaning(false);
      }
    }
  };

  const pendingScopeMeta = useMemo(
    () =>
      CLEAN_SCOPE_OPTIONS.find((item) => item.scope === pendingCleanScope) ??
      null,
    [pendingCleanScope],
  );

  // 无激活账号或未完成首次解密初始化：展示只读引导空态
  if (
    !activeAccountId ||
    overviewError?.code === "ACCOUNT_NOT_ACTIVE" ||
    overviewError?.code === "DECRYPTED_DB_MISSING" ||
    (overview !== null && !overview.has_decrypted_db)
  ) {
    const isUninitializedAccount =
      Boolean(activeAccountId) &&
      (overviewError?.code === "DECRYPTED_DB_MISSING" ||
        (overview !== null && !overview.has_decrypted_db));

    return (
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2.5">
            <KeyRound className="h-5 w-5 text-primary" />
            <CardTitle>
              {isUninitializedAccount
                ? "当前账号尚未完成首次解密初始化"
                : "尚未激活可同步账号"}
            </CardTitle>
          </div>
          <CardDescription>
            {overviewError?.message ||
              "日常增量同步与媒体缓存治理需要在「引导与账号」中先绑定密钥保险库（vault.dpapi）并完成首次并行解密。"}
          </CardDescription>
        </CardHeader>
        <CardContent className="text-xs text-muted-foreground">
          {overviewError?.hint ||
            "完成首次解密后，此处可只读预览源 db_storage 变更与待合并 -wal 帧，一键增量更新本地副本与全文索引，并按分类安全清理 media-cache/。"}
        </CardContent>
        <CardFooter className="justify-between border-t pt-4">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={loading}
            onClick={() => void loadOverview()}
          >
            <RefreshCw className={cn("h-3.5 w-3.5", loading && "animate-spin")} />
            <span>重新检查</span>
          </Button>
          <Button type="button" size="sm" onClick={onNavigateToWizard}>
            <KeyRound className="h-3.5 w-3.5" />
            <span>前往引导与账号</span>
          </Button>
        </CardFooter>
      </Card>
    );
  }

  // 账号忙碌态
  if (overviewError?.code === "ACCOUNT_BUSY") {
    return (
      <Card className="border-amber-500/40">
        <CardHeader>
          <div className="flex items-center gap-2.5 text-amber-700 dark:text-amber-300">
            <ShieldAlert className="h-5 w-5" />
            <CardTitle>当前账号正在执行读写或切换任务</CardTitle>
          </div>
          <CardDescription>{overviewError.message}</CardDescription>
        </CardHeader>
        <CardContent className="text-xs text-muted-foreground">
          {overviewError.hint ||
            "为确保 SQLite 句柄安全排空与锁序一致，请等待当前任务结束后点击重试。"}
        </CardContent>
        <CardFooter className="justify-end border-t pt-4">
          <Button
            type="button"
            size="sm"
            disabled={loading}
            onClick={() => void loadOverview()}
          >
            <RefreshCw className={cn("h-3.5 w-3.5", loading && "animate-spin")} />
            <span>重试加载</span>
          </Button>
        </CardFooter>
      </Card>
    );
  }

  const diffPreview = overview?.diff_preview ?? null;
  const changedDbs = diffPreview?.changed_dbs ?? [];
  const pendingWalDbs = diffPreview?.pending_wal_dbs ?? 0;
  const ftsStatus = overview?.fts_status ?? null;
  const mediaCache = overview?.media_cache ?? null;
  const sourceAvailable = overview?.source_available ?? false;
  const activeStageOrder = syncProgress
    ? getStageOrder(syncProgress.stage)
    : -1;

  return (
    <div className="space-y-5">
      {/* 源目录不可用离线提示 */}
      {overview && !overview.source_available && (
        <div className="flex items-start gap-3 rounded-lg border border-amber-500/35 bg-amber-500/10 px-4 py-3 text-xs text-amber-800 dark:text-amber-200">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="space-y-1">
            <div className="font-medium">
              源 <code className="font-mono">db_storage</code>{" "}
              目录当前不可用（如离线盘未接入或目录已移动）
            </div>
            <div className="opacity-90">
              已禁用依赖源目录的「一键增量刷新」与全量重解；您仍可只读刷新概览、单独触发本地{" "}
              <code className="font-mono">fts.db</code>{" "}
              增量更新或安全清理媒体缓存。
            </div>
          </div>
        </div>
      )}

      {overviewError && (
        <div className="flex items-start gap-2.5 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
          <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="space-y-0.5">
            <div className="font-medium">
              [{overviewError.code}] {overviewError.message}
            </div>
            {overviewError.hint && (
              <div className="opacity-90">{overviewError.hint}</div>
            )}
          </div>
        </div>
      )}

      {/* 顶部账号概览与一键增量刷新区 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
            <div className="space-y-1.5">
              <div className="flex flex-wrap items-center gap-2">
                <Database className="h-4 w-4 text-primary" />
                <CardTitle>日常增量同步与索引联动</CardTitle>
                {overview && (
                  <Badge variant="outline" className="font-mono text-[11px]">
                    {overview.account_id}
                  </Badge>
                )}
                {overview && (
                  <Badge variant="secondary">
                    {formatSourceKind(overview.source_kind)}
                  </Badge>
                )}
                {overview && (
                  <Badge variant={sourceAvailable ? "success" : "warning"}>
                    {sourceAvailable ? "源目录在线" : "源目录不可用"}
                  </Badge>
                )}
              </div>
              <CardDescription className="truncate font-mono text-xs">
                源库路径：{overview?.db_storage_dir || "加载中..."}
              </CardDescription>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                disabled={
                  loading ||
                  isSyncing ||
                  isFtsSyncing ||
                  isCleaning ||
                  !sourceAvailable
                }
                onClick={() => void handleRunIncrementalSync()}
              >
                {isSyncing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                <span>{isSyncing ? "同步执行中..." : "一键增量刷新"}</span>
              </Button>

              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={
                  loading || isSyncing || isFtsSyncing || !overview?.has_decrypted_db
                }
                onClick={() => void handleStandaloneFtsSync(false)}
                title="仅基于本地已有明文库增量更新 fts.db"
              >
                {isFtsSyncing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Search className="h-3.5 w-3.5" />
                )}
                <span>仅更新全文索引</span>
              </Button>

              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={loading || isSyncing}
                onClick={() => void loadOverview()}
                title="只读刷新变更预览与状态"
              >
                <RefreshCw
                  className={cn("h-3.5 w-3.5", loading && "animate-spin")}
                />
              </Button>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {/* 4 格状态摘要 */}
          <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">最近同步时间</div>
              <div className="mt-0.5 truncate font-mono text-xs font-medium">
                {overview?.last_synced_unix
                  ? formatMessageTime(overview.last_synced_unix)
                  : "暂无同步记录"}
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">待变更数据库</div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {diffPreview
                  ? `${changedDbs.length} / ${diffPreview.total_source_dbs} 库`
                  : "源目录不可用"}
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                待合并 -wal 日志
              </div>
              <div className="mt-0.5 font-mono text-sm font-semibold">
                {diffPreview ? `${pendingWalDbs} 个库` : "—"}
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2">
              <div className="text-[11px] text-muted-foreground">
                全文检索库（fts.db）
              </div>
              <div className="mt-0.5 flex items-center gap-1.5 text-xs font-medium">
                <span className="font-mono font-semibold">
                  {(ftsStatus?.indexed_messages ?? 0).toLocaleString()} 条
                </span>
                {ftsStatus?.exists ? (
                  <Badge
                    variant={ftsStatus.needs_update ? "warning" : "success"}
                    className="px-1.5 py-0 text-[10px]"
                  >
                    {ftsStatus.needs_update ? "待更新" : "已就绪"}
                  </Badge>
                ) : (
                  <Badge
                    variant="secondary"
                    className="px-1.5 py-0 text-[10px]"
                  >
                    未建立
                  </Badge>
                )}
              </div>
            </div>
          </div>

          {/* 联动选项与可折叠高级选项 */}
          <div className="rounded-md border bg-background/40 p-3 space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3">
                <Switch
                  aria-label="刷新后联动更新全文检索"
                  checked={updateFts || rebuildFts}
                  disabled={isSyncing || rebuildFts}
                  onCheckedChange={(checked) => setUpdateFts(checked)}
                />
                <div className="space-y-0.5">
                  <div className="text-xs font-medium">
                    刷新后联动更新全文检索
                  </div>
                  <div className="text-[11px] text-muted-foreground">
                    解密并合并 -wal 帧后自动按游标增量追加至独立{" "}
                    <code className="font-mono">fts.db</code>。
                  </div>
                </div>
              </div>

              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 px-2 text-xs text-muted-foreground"
                onClick={() => setShowAdvanced((prev) => !prev)}
              >
                <span>高级选项</span>
                {showAdvanced ? (
                  <ChevronUp className="h-3.5 w-3.5" />
                ) : (
                  <ChevronDown className="h-3.5 w-3.5" />
                )}
              </Button>
            </div>

            {showAdvanced && (
              <>
                <Separator />
                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="flex items-start justify-between gap-3 rounded-md border bg-background/70 p-2.5">
                    <div className="space-y-0.5">
                      <div className="text-xs font-medium">强制全量重解</div>
                      <div className="text-[11px] text-muted-foreground">
                        忽略变更清单对比，重新解密全部源数据库并覆盖本地副本。
                      </div>
                    </div>
                    <Switch
                      aria-label="强制全量重解"
                      checked={forceFullDecrypt}
                      disabled={isSyncing || !sourceAvailable}
                      onCheckedChange={(checked) => setForceFullDecrypt(checked)}
                    />
                  </div>

                  <div className="flex items-start justify-between gap-3 rounded-md border bg-background/70 p-2.5">
                    <div className="space-y-0.5">
                      <div className="text-xs font-medium">全量重建 FTS</div>
                      <div className="text-[11px] text-muted-foreground">
                        同步后原子重建整库索引（耗时较久，用于修复旧版索引）。
                      </div>
                    </div>
                    <Switch
                      aria-label="全量重建 FTS"
                      checked={rebuildFts}
                      disabled={isSyncing}
                      onCheckedChange={(checked) => {
                        setRebuildFts(checked);
                        if (checked) {
                          setUpdateFts(true);
                        }
                      }}
                    />
                  </div>
                </div>
              </>
            )}
          </div>

          {/* 实时阶段进度 */}
          {isSyncing && syncProgress && (
            <div className="rounded-md border border-primary/30 bg-primary/5 p-3.5 space-y-2.5">
              <div className="flex items-center justify-between gap-2 text-xs font-medium">
                <span className="inline-flex items-center gap-1.5 text-foreground">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
                  <span>{syncProgress.message}</span>
                </span>
                <span className="font-mono text-[11px] text-muted-foreground">
                  {syncProgress.stage}
                </span>
              </div>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {SYNC_STAGES.map((step, idx) => {
                  const isDone = activeStageOrder > idx;
                  const isCurrent = activeStageOrder === idx;
                  return (
                    <div
                      key={step.stage}
                      className={cn(
                        "flex items-center gap-1.5 rounded border px-2 py-1 text-[11px]",
                        isDone &&
                          "border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300",
                        isCurrent &&
                          "border-primary/45 bg-primary/10 font-medium text-primary",
                        !isDone &&
                          !isCurrent &&
                          "border-border bg-background/60 text-muted-foreground",
                      )}
                    >
                      {isDone ? (
                        <CheckCircle2 className="h-3 w-3 shrink-0" />
                      ) : isCurrent ? (
                        <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                      ) : (
                        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/40" />
                      )}
                      <span className="truncate">{step.label}</span>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* 同步错误提示 */}
          {syncError && (
            <div className="flex items-start gap-2.5 rounded-md border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-medium">
                  [{syncError.code}] {syncError.message}
                </div>
                {syncError.hint && (
                  <div className="opacity-90">{syncError.hint}</div>
                )}
              </div>
            </div>
          )}

          {/* 单独更新 FTS 结果 */}
          {standaloneFtsReport && (
            <div className="rounded-md border border-emerald-500/35 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
              {standaloneFtsReport.rebuilt
                ? "FTS 索引全量重建完成"
                : "FTS 索引增量更新完成"}
              ：共扫描 {standaloneFtsReport.scanned_messages.toLocaleString()}{" "}
              条消息，新增{" "}
              {standaloneFtsReport.newly_indexed_messages.toLocaleString()}{" "}
              条，当前可检索总数{" "}
              {standaloneFtsReport.total_indexed_messages.toLocaleString()} 条。
            </div>
          )}

          {/* 最近一次同步报告汇总 + 逐库明细 */}
          {lastSyncReport && (
            <div className="space-y-3 rounded-md border border-emerald-500/30 bg-emerald-500/5 p-3.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs font-medium text-emerald-800 dark:text-emerald-200">
                  <CheckCircle2 className="h-4 w-4 shrink-0" />
                  <span>
                    同步完成：共检测 {lastSyncReport.total_found} 个库，解密{" "}
                    {lastSyncReport.decrypted} 个，未变更跳过{" "}
                    {lastSyncReport.skipped} 个，合并{" "}
                    {lastSyncReport.wal_dbs_merged} 个 -wal（应用{" "}
                    {lastSyncReport.wal_frames_applied} 帧）
                  </span>
                </div>
                {lastSyncReport.last_synced_unix && (
                  <span className="font-mono text-[11px] text-muted-foreground">
                    {formatMessageTime(lastSyncReport.last_synced_unix)}
                  </span>
                )}
              </div>

              {lastSyncReport.fts_report && (
                <div className="rounded border bg-background/70 px-3 py-2 text-xs text-foreground/90">
                  <span className="font-medium">FTS 联动结果：</span>
                  {lastSyncReport.fts_report.rebuilt
                    ? "全量重建"
                    : "增量追加"}
                  ，扫描{" "}
                  {lastSyncReport.fts_report.scanned_messages.toLocaleString()}{" "}
                  条，新增{" "}
                  {lastSyncReport.fts_report.newly_indexed_messages.toLocaleString()}{" "}
                  条，总索引{" "}
                  {lastSyncReport.fts_report.total_indexed_messages.toLocaleString()}{" "}
                  条。
                </div>
              )}

              {lastSyncReport.entries.length > 0 && (
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium text-muted-foreground">
                    逐库处理明细
                  </div>
                  <div className="max-h-48 space-y-1 overflow-y-auto pr-1">
                    {lastSyncReport.entries.map((entry) => (
                      <div
                        key={entry.relative_path}
                        className="flex flex-wrap items-center justify-between gap-2 rounded border bg-background/80 px-2.5 py-1.5 text-xs"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <span className="truncate font-mono">
                            {entry.relative_path}
                          </span>
                          <Badge
                            variant={entry.skipped ? "secondary" : "success"}
                            className="px-1.5 py-0 text-[10px]"
                          >
                            {entry.skipped ? "跳过" : "已解密"}
                          </Badge>
                        </div>
                        <div className="font-mono text-[11px] text-muted-foreground">
                          {entry.page_count} 页 · WAL {entry.wal_frames_applied}{" "}
                          帧
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* 快捷跳转区 */}
          <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3">
            <span className="text-xs text-muted-foreground">
              同步或清理完成后，聊天浏览与全文检索视图将自动感知最新数据。
            </span>
            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={onNavigateToSearch}
              >
                <Search className="h-3.5 w-3.5" />
                <span>前往全文检索</span>
                <ArrowUpRight className="h-3.5 w-3.5" />
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={onNavigateToChat}
              >
                <MessageSquare className="h-3.5 w-3.5" />
                <span>前往聊天浏览</span>
                <ArrowUpRight className="h-3.5 w-3.5" />
              </Button>
            </div>
          </div>
        </CardContent>
      </Card>

      {/* 待同步变更数据库预览列表 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex items-center justify-between gap-2">
            <div>
              <CardTitle className="text-base">
                源数据库变更预览（只读预检）
              </CardTitle>
              <CardDescription>
                仅比对源 <code className="font-mono text-xs">.db</code> /{" "}
                <code className="font-mono text-xs">-wal</code> 元数据与{" "}
                <code className="font-mono text-xs">manifest.json</code>
                ，不解封密钥也不锁源目录。
              </CardDescription>
            </div>
            {diffPreview && (
              <Badge variant={changedDbs.length > 0 ? "warning" : "success"}>
                {changedDbs.length > 0
                  ? `${changedDbs.length} 个待更新`
                  : "已全部同步"}
              </Badge>
            )}
          </div>
        </CardHeader>
        <CardContent>
          {!diffPreview ? (
            <div className="rounded-md border border-dashed bg-background/50 px-4 py-6 text-center text-xs text-muted-foreground">
              源 <code className="font-mono">db_storage</code>{" "}
              目录不可用，当前无法读取源数据库变更列表。
            </div>
          ) : changedDbs.length === 0 ? (
            <div className="rounded-md border border-dashed bg-background/50 px-4 py-6 text-center text-xs text-muted-foreground">
              当前所有 {diffPreview.total_source_dbs}{" "}
              个源数据库与本地明文副本一致，暂无待更新或待合并 WAL 的变更。
            </div>
          ) : (
            <div className="space-y-2">
              {changedDbs.map((item) => {
                const reasonMeta = DIFF_REASON_META[item.reason] ?? {
                  label: item.reason,
                  variant: "secondary" as const,
                };
                return (
                  <div
                    key={item.relative_path}
                    className="flex flex-col justify-between gap-2 rounded-md border bg-background/60 px-3.5 py-2.5 sm:flex-row sm:items-center"
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-2">
                      <span className="truncate font-mono text-xs font-medium">
                        {item.relative_path}
                      </span>
                      <Badge variant={reasonMeta.variant} className="text-[10px]">
                        {reasonMeta.label}
                      </Badge>
                      {item.source_wal_bytes > 0 && (
                        <Badge variant="outline" className="text-[10px]">
                          含 -wal 帧
                        </Badge>
                      )}
                    </div>
                    <div className="shrink-0 font-mono text-[11px] text-muted-foreground">
                      主库 {formatByteSize(item.source_db_bytes)}
                      {item.source_wal_bytes > 0
                        ? ` · -wal ${formatByteSize(item.source_wal_bytes)}`
                        : ""}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </CardContent>
      </Card>

      {/* 媒体缓存分类统计与安全清理区 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
            <div className="space-y-1">
              <div className="flex items-center gap-2">
                <HardDrive className="h-4 w-4 text-primary" />
                <CardTitle className="text-base">
                  账号媒体缓存管理（media-cache）
                </CardTitle>
              </div>
              <CardDescription>
                统计并按作用域清理{" "}
                <code className="font-mono text-xs">
                  accounts/{overview?.account_id ?? "<account_id>"}/media-cache/
                </code>{" "}
                下已解码的临时媒体副本。
              </CardDescription>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={loading || isCleaning}
              onClick={() => void refreshMediaStatsOnly()}
              title="刷新媒体缓存统计"
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", loading && "animate-spin")}
              />
              <span>刷新统计</span>
            </Button>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {/* 4 格媒体分类占用 */}
          <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
            <div className="rounded-md border bg-background/60 px-3 py-2.5">
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <HardDrive className="h-3.5 w-3.5" />
                <span>总缓存占用</span>
              </div>
              <div className="mt-1 font-mono text-sm font-semibold">
                {formatByteSize(mediaCache?.total_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                共 {(mediaCache?.total_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2.5">
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <FileImage className="h-3.5 w-3.5" />
                <span>图片缓存</span>
              </div>
              <div className="mt-1 font-mono text-sm font-semibold">
                {formatByteSize(mediaCache?.image_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                {(mediaCache?.image_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2.5">
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <FileAudio className="h-3.5 w-3.5" />
                <span>语音缓存（WAV）</span>
              </div>
              <div className="mt-1 font-mono text-sm font-semibold">
                {formatByteSize(mediaCache?.audio_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                {(mediaCache?.audio_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div className="rounded-md border bg-background/60 px-3 py-2.5">
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <FileWarning className="h-3.5 w-3.5" />
                <span>临时及其他文件</span>
              </div>
              <div className="mt-1 font-mono text-sm font-semibold">
                {formatByteSize(mediaCache?.other_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-[11px] text-muted-foreground">
                {(mediaCache?.other_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>
          </div>

          {(mediaCache?.oldest_modified_unix ||
            mediaCache?.newest_modified_unix) && (
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-[11px] text-muted-foreground font-mono">
              {mediaCache.oldest_modified_unix && (
                <span>
                  最早缓存：{formatMessageTime(mediaCache.oldest_modified_unix)}
                </span>
              )}
              {mediaCache.newest_modified_unix && (
                <span>
                  最近缓存：{formatMessageTime(mediaCache.newest_modified_unix)}
                </span>
              )}
            </div>
          )}

          {/* 按作用域与时间筛选清理栏 */}
          <div className="space-y-3 rounded-md border bg-background/40 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="text-xs font-medium">按作用域清理缓存</div>
              <div className="flex items-center gap-1.5">
                <span className="text-[11px] text-muted-foreground">
                  时间范围：
                </span>
                {OLDER_THAN_OPTIONS.map((opt) => (
                  <button
                    key={String(opt.value)}
                    type="button"
                    disabled={isCleaning || isDryRunning}
                    onClick={() => {
                      setOlderThanDays(opt.value);
                      setDryRunReport(null);
                    }}
                    className={cn(
                      "cursor-pointer rounded border px-2 py-0.5 text-[11px] transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                      olderThanDays === opt.value
                        ? "border-primary bg-accent font-medium text-accent-foreground"
                        : "bg-background text-muted-foreground hover:text-foreground",
                    )}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="flex flex-wrap gap-2">
              {CLEAN_SCOPE_OPTIONS.map((opt) => (
                <Button
                  key={opt.scope}
                  type="button"
                  variant={
                    pendingCleanScope === opt.scope
                      ? "destructive"
                      : opt.scope === "all"
                        ? "outline"
                        : "secondary"
                  }
                  size="sm"
                  disabled={
                    isCleaning ||
                    isSyncing ||
                    (mediaCache?.total_files ?? 0) === 0
                  }
                  onClick={() => handleRequestCleanScope(opt.scope)}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  <span>{opt.label}</span>
                </Button>
              ))}
            </div>
          </div>

          {/* 二次确认提示面板 */}
          {pendingScopeMeta && (
            <div className="rounded-md border border-destructive/40 bg-destructive/5 p-3.5 space-y-3">
              <div className="flex items-start gap-2.5">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-destructive" />
                <div className="space-y-1 text-xs">
                  <div className="font-semibold text-foreground">
                    二次确认：{pendingScopeMeta.label}（
                    {OLDER_THAN_OPTIONS.find((o) => o.value === olderThanDays)
                      ?.label ?? "全部时间"}
                    ）
                  </div>
                  <p className="text-muted-foreground">
                    {pendingScopeMeta.description}
                  </p>
                  <p className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                    <ShieldCheck className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
                    <span>
                      安全边界：仅删除 media-cache/ 顶层常规文件并跳过符号链接与子目录，绝不触碰{" "}
                      <code className="font-mono">db/</code>、
                      <code className="font-mono">fts.db</code>、
                      <code className="font-mono">vault.dpapi</code> 与微信源目录。
                    </span>
                  </p>
                </div>
              </div>

              {dryRunReport && (
                <div className="rounded border bg-background/80 px-3 py-2 text-xs">
                  预演试算：预计清理{" "}
                  <span className="font-mono font-semibold">
                    {dryRunReport.deleted_files}
                  </span>{" "}
                  个文件，释放{" "}
                  <span className="font-mono font-semibold">
                    {formatByteSize(dryRunReport.freed_bytes)}
                  </span>
                  {dryRunReport.skipped_files > 0
                    ? `（跳过 ${dryRunReport.skipped_files} 个受保护条目）`
                    : ""}
                  ，清理后剩余{" "}
                  <span className="font-mono">
                    {dryRunReport.remaining_files}
                  </span>{" "}
                  个文件（{formatByteSize(dryRunReport.remaining_bytes)}）。
                </div>
              )}

              <div className="flex flex-wrap items-center justify-end gap-2">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={isCleaning || isDryRunning}
                  onClick={() => {
                    setPendingCleanScope(null);
                    setDryRunReport(null);
                  }}
                >
                  取消
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={isCleaning || isDryRunning}
                  onClick={() => void handleRunCleanDryRun()}
                >
                  {isDryRunning ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <RotateCw className="h-3.5 w-3.5" />
                  )}
                  <span>预演试算</span>
                </Button>
                <Button
                  type="button"
                  variant="destructive"
                  size="sm"
                  disabled={isCleaning || isDryRunning}
                  onClick={() => void handleConfirmClean()}
                >
                  {isCleaning ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Trash2 className="h-3.5 w-3.5" />
                  )}
                  <span>{isCleaning ? "正在清理..." : "确认清理"}</span>
                </Button>
              </div>
            </div>
          )}

          {cleanError && (
            <div className="flex items-start gap-2.5 rounded-md border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-medium">
                  [{cleanError.code}] {cleanError.message}
                </div>
                {cleanError.hint && (
                  <div className="opacity-90">{cleanError.hint}</div>
                )}
              </div>
            </div>
          )}

          {cleanReport && (
            <div className="rounded-md border border-emerald-500/35 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
              缓存清理完成：已删除{" "}
              <span className="font-mono font-semibold">
                {cleanReport.deleted_files}
              </span>{" "}
              个文件，释放{" "}
              <span className="font-mono font-semibold">
                {formatByteSize(cleanReport.freed_bytes)}
              </span>
              {cleanReport.skipped_files > 0
                ? `，安全跳过 ${cleanReport.skipped_files} 个非常规/受保护条目`
                : ""}
              ；当前剩余 {cleanReport.remaining_files} 个文件（
              {formatByteSize(cleanReport.remaining_bytes)}）。
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
