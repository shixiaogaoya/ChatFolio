import {
  Activity,
  AlertCircle,
  AlertTriangle,
  BellRing,
  Check,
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
  Radio,
  RefreshCw,
  RotateCw,
  Search,
  ShieldAlert,
  Trash2,
  Zap,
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
import { ChartTooltipOverlay, useChartTooltip } from "@/components/ui/chart-tooltip";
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
  getLiveSyncStatus,
  getMediaCacheStats,
  getSyncOverview,
  type IncrementalSyncReportDto,
  isDesktopHost,
  type LiveSyncStateKind,
  type LiveSyncStatusDto,
  type LiveSyncUpdatedEventDto,
  type MediaCacheCleanReportDto,
  type MediaCacheCleanScope,
  type MediaCacheStatsDto,
  onLiveSyncStatus,
  onLiveSyncUpdated,
  onSyncProgress,
  parseAppError,
  runIncrementalSync,
  setLiveSyncEnabled,
  simulateSyntheticLiveMessage,
  type SyncDiffReason,
  type SyncOverviewDto,
  type SyncProgressDto,
  type SyncProgressStage,
  syncFtsIndex,
  triggerLiveSyncNow,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface SyncManagerWorkspaceProps {
  activeAccountId: string | null;
  isActive?: boolean;
  onBusyChange?: (busy: boolean) => void;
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

const LIVE_SYNC_STATE_META: Record<
  LiveSyncStateKind,
  {
    label: string;
    variant:
      | "default"
      | "secondary"
      | "outline"
      | "success"
      | "warning"
      | "destructive";
  }
> = {
  watching: { label: "实时监听中", variant: "success" },
  syncing: { label: "正在同步", variant: "default" },
  paused: { label: "已暂停", variant: "secondary" },
  unsupported_source: { label: "不支持自动监听", variant: "outline" },
  source_unavailable: { label: "源目录不可用", variant: "warning" },
  needs_rescan: { label: "需重扫分片密钥", variant: "warning" },
  error: { label: "同步异常", variant: "destructive" },
};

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
  { value: null, label: "全部" },
  { value: 7, label: "7天前" },
  { value: 30, label: "30天前" },
  { value: 90, label: "90天前" },
];

function getStageOrder(stage: SyncProgressStage): number {
  return SYNC_STAGES.findIndex((item) => item.stage === stage);
}

export function SyncManagerWorkspace({
  activeAccountId,
  isActive = true,
  onBusyChange,
  onNavigateToWizard,
  onNavigateToSearch: _onNavigateToSearch,
  onNavigateToChat: _onNavigateToChat,
  onSyncCompleted,
}: SyncManagerWorkspaceProps) {
  const accountSeqRef = useRef(0);
  const cleanMenuRef = useRef<HTMLDivElement | null>(null);
  const desktopHost = isDesktopHost();

  const [overview, setOverview] = useState<SyncOverviewDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [overviewError, setOverviewError] = useState<AppError | null>(null);

  const [liveStatus, setLiveStatus] = useState<LiveSyncStatusDto | null>(null);
  const [liveStatusLoading, setLiveStatusLoading] = useState(false);
  const [isTogglingLiveSync, setIsTogglingLiveSync] = useState(false);
  const [isTriggeringLiveSync, setIsTriggeringLiveSync] = useState(false);
  const [isSimulatingLiveMsg, setIsSimulatingLiveMsg] = useState(false);
  const [liveSyncError, setLiveSyncError] = useState<AppError | null>(null);
  const [lastLiveEvent, setLastLiveEvent] =
    useState<LiveSyncUpdatedEventDto | null>(null);

  const [updateFts, setUpdateFts] = useState(true);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [showAllDiffDbs, setShowAllDiffDbs] = useState(false);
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
  const [selectedCleanScope, setSelectedCleanScope] =
    useState<MediaCacheCleanScope>("all");
  const [showCleanMenu, setShowCleanMenu] = useState(false);
  const [pendingCleanScope, setPendingCleanScope] =
    useState<MediaCacheCleanScope | null>(null);
  const [dryRunReport, setDryRunReport] =
    useState<MediaCacheCleanReportDto | null>(null);
  const [isDryRunning, setIsDryRunning] = useState(false);
  const [isCleaning, setIsCleaning] = useState(false);
  const [cleanReport, setCleanReport] =
    useState<MediaCacheCleanReportDto | null>(null);
  const [cleanError, setCleanError] = useState<AppError | null>(null);
  const [hoveredCacheKind, setHoveredCacheKind] = useState<
    "image" | "audio" | "other" | null
  >(null);
  const { tooltip, showTooltip, hideTooltip } = useChartTooltip();

  useEffect(() => {
    if (!showCleanMenu) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        cleanMenuRef.current &&
        !cleanMenuRef.current.contains(event.target as Node)
      ) {
        setShowCleanMenu(false);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setShowCleanMenu(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [showCleanMenu]);

  const loadOverview = useCallback(
    async (options: { silent?: boolean } = {}) => {
      const capturedSeq = accountSeqRef.current;
      if (!options.silent) {
        setLoading(true);
        setOverviewError(null);
      }

      if (!activeAccountId) {
        setOverview(null);
        if (!options.silent) {
          setLoading(false);
        }
        return;
      }

      try {
        const next = await getSyncOverview(activeAccountId);
        if (capturedSeq !== accountSeqRef.current) {
          return;
        }
        setOverview(next);
        setOverviewError(null);
      } catch (err) {
        if (capturedSeq !== accountSeqRef.current) {
          return;
        }
        if (!options.silent) {
          setOverviewError(parseAppError(err));
        }
      } finally {
        if (capturedSeq === accountSeqRef.current && !options.silent) {
          setLoading(false);
        }
      }
    },
    [activeAccountId],
  );

  const loadLiveSyncStatus = useCallback(async () => {
    const capturedSeq = accountSeqRef.current;
    if (!activeAccountId) {
      setLiveStatus(null);
      setLiveStatusLoading(false);
      return;
    }
    setLiveStatusLoading(true);
    try {
      const status = await getLiveSyncStatus();
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      if (!status.account_id || status.account_id === activeAccountId) {
        setLiveStatus(status);
      }
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setLiveSyncError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setLiveStatusLoading(false);
      }
    }
  }, [activeAccountId]);

  useEffect(() => {
    accountSeqRef.current += 1;
    setOverview(null);
    setOverviewError(null);
    setLiveStatus(null);
    setLiveSyncError(null);
    setLastLiveEvent(null);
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
    setIsTogglingLiveSync(false);
    setIsTriggeringLiveSync(false);
    setIsSimulatingLiveMsg(false);

    void loadOverview();
    void loadLiveSyncStatus();
  }, [activeAccountId, loadOverview, loadLiveSyncStatus]);

  useEffect(() => {
    if (!isActive) {
      hideTooltip();
      setShowCleanMenu(false);
    }
  }, [hideTooltip, isActive]);

  useEffect(() => {
    onBusyChange?.(
      isSyncing || isFtsSyncing || isCleaning || isTriggeringLiveSync,
    );
  }, [isCleaning, isFtsSyncing, isSyncing, isTriggeringLiveSync, onBusyChange]);

  useEffect(() => {
    let active = true;
    let unlistenProgress: (() => void) | null = null;
    let unlistenLiveStatus: (() => void) | null = null;
    let unlistenLiveUpdated: (() => void) | null = null;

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
        unlistenProgress = fn;
      }
    });

    void onLiveSyncStatus((status) => {
      if (!active) {
        return;
      }
      if (activeAccountId && status.account_id && status.account_id !== activeAccountId) {
        return;
      }
      setLiveStatus(status);
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlistenLiveStatus = fn;
      }
    });

    void onLiveSyncUpdated((event) => {
      if (!active) {
        return;
      }
      if (!activeAccountId || event.account_id !== activeAccountId) {
        return;
      }
      setLastLiveEvent(event);
      setLiveSyncError(null);
      void loadOverview({ silent: true });
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlistenLiveUpdated = fn;
      }
    });

    return () => {
      active = false;
      unlistenProgress?.();
      unlistenLiveStatus?.();
      unlistenLiveUpdated?.();
    };
  }, [activeAccountId, overview?.account_id, loadOverview]);

  const handleToggleLiveSync = async (nextEnabled: boolean) => {
    if (!activeAccountId || isTogglingLiveSync) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsTogglingLiveSync(true);
    setLiveSyncError(null);
    try {
      const updated = await setLiveSyncEnabled(nextEnabled);
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setLiveStatus(updated);
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setLiveSyncError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsTogglingLiveSync(false);
      }
    }
  };

  const handleTriggerLiveSyncNow = async () => {
    if (!activeAccountId || isTriggeringLiveSync) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsTriggeringLiveSync(true);
    setLiveSyncError(null);
    try {
      const updated = await triggerLiveSyncNow();
      if (capturedSeq !== accountSeqRef.current) {
        return;
      }
      setLiveStatus(updated);
      void loadOverview({ silent: true });
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setLiveSyncError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsTriggeringLiveSync(false);
      }
    }
  };

  const handleSimulateLiveMessage = async () => {
    if (desktopHost || isSimulatingLiveMsg) {
      return;
    }
    const capturedSeq = accountSeqRef.current;
    setIsSimulatingLiveMsg(true);
    setLiveSyncError(null);
    try {
      await simulateSyntheticLiveMessage(null);
    } catch (err) {
      if (capturedSeq === accountSeqRef.current) {
        setLiveSyncError(parseAppError(err));
      }
    } finally {
      if (capturedSeq === accountSeqRef.current) {
        setIsSimulatingLiveMsg(false);
      }
    }
  };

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
              "实时同步管理与媒体缓存治理需要在「引导与账号」中先绑定密钥保险库（vault.dpapi）并完成首次并行解密。"}
          </CardDescription>
        </CardHeader>
        <CardContent className="text-xs text-muted-foreground">
          {overviewError?.hint ||
            "完成首次解密后，本机账号默认开启自动实时只读监听并即时合并 -wal 增量帧，也可手动执行全库同步与安全清理 media-cache/。"}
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
  const liveStateMeta = liveStatus
    ? LIVE_SYNC_STATE_META[liveStatus.state]
    : null;
  const latestSyncedUnix =
    Math.max(
      liveStatus?.last_synced_unix ?? 0,
      overview?.last_synced_unix ?? 0,
    ) || null;
  const canTriggerLiveCheck =
    Boolean(activeAccountId) &&
    !loading &&
    !isSyncing &&
    !isTriggeringLiveSync &&
    liveStatus?.state !== "paused" &&
    liveStatus?.state !== "unsupported_source" &&
    liveStatus?.state !== "source_unavailable";

  return (
    <div className="space-y-6">
      {/* 源目录不可用离线提示 */}
      {overview && !overview.source_available && (
        <div className="flex items-center gap-2.5 rounded-lg border border-amber-500/35 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-800 dark:text-amber-200">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>源目录不可用，仅支持本地索引与缓存管理。</span>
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

      {/* 顶部实时同步总控卡 */}
      <Card>
        <CardHeader className="pb-4">
          <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
            <div
              className="flex flex-wrap items-center gap-2.5"
              title={overview?.db_storage_dir || undefined}
            >
              <Database className="h-4.5 w-4.5 text-primary" />
              <CardTitle>同步管理</CardTitle>
              {liveStateMeta && (
                <Badge
                  variant={liveStateMeta.variant}
                  className="gap-1.5 font-sans tabular-nums"
                >
                  {liveStatus?.state === "syncing" ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <Radio className="h-3 w-3" />
                  )}
                  <span>{liveStateMeta.label}</span>
                </Badge>
              )}
              {overview && (
                <Badge
                  variant={sourceAvailable ? "success" : "warning"}
                  className="font-sans"
                >
                  {sourceAvailable ? "源目录在线" : "源目录不可用"}
                </Badge>
              )}
              {liveStatus?.fts_pending && (
                <Badge
                  variant="outline"
                  className="gap-1 font-sans text-[11px] tabular-nums"
                >
                  <Activity className="h-3 w-3 text-primary" />
                  <span>索引追平中</span>
                </Badge>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <div className="inline-flex items-center gap-2 rounded-lg border bg-background/70 px-2.5 py-1 font-sans text-xs">
                <Switch
                  aria-label="自动实时同步"
                  checked={liveStatus?.enabled ?? true}
                  disabled={
                    liveStatusLoading || isTogglingLiveSync || !liveStatus
                  }
                  onCheckedChange={(checked) =>
                    void handleToggleLiveSync(checked)
                  }
                />
                <span className="font-medium text-foreground">
                  {liveStatus?.enabled === false ? "已暂停实时同步" : "自动实时同步"}
                </span>
              </div>

              <Button
                type="button"
                size="sm"
                disabled={!canTriggerLiveCheck}
                onClick={() => void handleTriggerLiveSyncNow()}
                title={
                  liveStatus?.state === "paused"
                    ? "实时同步已暂停，请先开启自动实时同步或点击「立即全库同步」"
                    : "立即执行一次单飞增量检测与 WAL 快路径同步"
                }
              >
                {isTriggeringLiveSync ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Zap className="h-3.5 w-3.5" />
                )}
                <span>{isTriggeringLiveSync ? "检测中..." : "立即检测"}</span>
              </Button>

              <Button
                type="button"
                variant="outline"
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
                <span>{isSyncing ? "全库同步中..." : "立即全库同步"}</span>
              </Button>

              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={
                  loading || isSyncing || isFtsSyncing || !overview?.has_decrypted_db
                }
                onClick={() => void handleStandaloneFtsSync(false)}
              >
                {isFtsSyncing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Search className="h-3.5 w-3.5" />
                )}
                <span>更新索引</span>
              </Button>

              {!desktopHost && (
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={
                    isSimulatingLiveMsg ||
                    isSyncing ||
                    liveStatus?.enabled === false
                  }
                  onClick={() => void handleSimulateLiveMessage()}
                  title={
                    liveStatus?.enabled === false
                      ? "请先恢复自动实时同步后再模拟新消息"
                      : "使用 wxid_synthetic_* 数据触发模拟收到新消息事件"
                  }
                >
                  {isSimulatingLiveMsg ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <BellRing className="h-3.5 w-3.5" />
                  )}
                  <span>模拟收到新消息</span>
                </Button>
              )}

              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="h-8 w-8"
                disabled={loading || isSyncing}
                onClick={() => {
                  void loadOverview();
                  void loadLiveSyncStatus();
                }}
                title="刷新状态"
                aria-label="刷新状态"
              >
                <RefreshCw
                  className={cn("h-4 w-4", loading && "animate-spin")}
                />
              </Button>
            </div>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {/* 实时同步状态摘要与分片缺失/异常诊断 */}
          {liveStatus && (
            <div className="rounded-lg border bg-background/50 px-4 py-3 font-sans text-xs space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-medium text-foreground">
                  {liveStatus.status_message}
                </span>
                <div className="flex flex-wrap items-center gap-3 text-muted-foreground tabular-nums">
                  <span>
                    最近变更：
                    {liveStatus.last_change_detected_unix
                      ? formatMessageTime(liveStatus.last_change_detected_unix)
                      : "暂无"}
                  </span>
                  <span>
                    快路径 {liveStatus.last_fast_patched_count} 库 · 全解{" "}
                    {liveStatus.last_full_decrypted_count} 库
                  </span>
                </div>
              </div>

              {(liveStatus.state === "needs_rescan" ||
                liveStatus.missing_key_dbs.length > 0) && (
                <div className="flex flex-col gap-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-amber-900 dark:text-amber-200 sm:flex-row sm:items-center sm:justify-between">
                  <div className="space-y-1">
                    <div className="flex items-center gap-1.5 font-medium">
                      <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                      <span>
                        检测到新数据库分片缺少解密密钥（其余已知分片仍照常实时更新）
                      </span>
                    </div>
                    {liveStatus.missing_key_dbs.length > 0 && (
                      <div className="font-mono text-[11px] opacity-90 break-all">
                        缺失密钥分片：{liveStatus.missing_key_dbs.join("、")}
                      </div>
                    )}
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="shrink-0 border-amber-500/50 bg-background/80 text-xs"
                    onClick={onNavigateToWizard}
                  >
                    <KeyRound className="h-3.5 w-3.5" />
                    <span>前往向导重扫密钥</span>
                  </Button>
                </div>
              )}

              {(liveStatus.state === "error" || liveStatus.last_error_message) && (
                <div className="flex items-start gap-2 rounded-md border border-destructive/35 bg-destructive/10 px-3 py-2 text-destructive">
                  <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                  <div className="space-y-0.5">
                    <div className="font-medium">
                      {liveStatus.last_error_code
                        ? `[${liveStatus.last_error_code}] `
                        : ""}
                      {liveStatus.last_error_message || "实时监听出现异常"}
                    </div>
                  </div>
                </div>
              )}

              {liveStatus.state === "unsupported_source" && (
                <div className="text-[11px] text-muted-foreground">
                  离线备份目录或明文直导账号不启动后台文件监听，可使用右上角「立即全库同步」按需手动刷新。
                </div>
              )}
            </div>
          )}

          {liveSyncError && (
            <div className="flex items-start gap-2.5 rounded-md border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-medium">
                  [{liveSyncError.code}] {liveSyncError.message}
                </div>
                {liveSyncError.hint && (
                  <div className="opacity-90">{liveSyncError.hint}</div>
                )}
              </div>
            </div>
          )}

          {lastLiveEvent && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/5 px-3.5 py-2 font-sans text-xs text-emerald-800 dark:text-emerald-200 tabular-nums">
              <div className="flex items-center gap-2">
                <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
                <span>
                  最近自动同步：变更 {lastLiveEvent.changed_dbs.length} 个库（快路径{" "}
                  {lastLiveEvent.fast_patched_count} / 全解{" "}
                  {lastLiveEvent.full_decrypted_count} · WAL{" "}
                  {lastLiveEvent.wal_frames_applied} 帧）
                  {lastLiveEvent.fts_scheduled ? " · 已排期延迟追平 FTS" : ""}
                </span>
              </div>
              <span className="text-[11px] opacity-80">
                {formatMessageTime(lastLiveEvent.synced_at_unix)}
              </span>
            </div>
          )}

          {/* 4 格状态摘要 */}
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <div className="rounded-xl border bg-background/60 p-4">
              <div className="text-xs text-muted-foreground">最近同步</div>
              <div className="mt-1.5 truncate font-sans text-base font-semibold tabular-nums">
                {latestSyncedUnix
                  ? formatMessageTime(latestSyncedUnix)
                  : "暂无记录"}
              </div>
            </div>

            <div className="rounded-xl border bg-background/60 p-4">
              <div className="text-xs text-muted-foreground">待更新库</div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {diffPreview
                  ? `${changedDbs.length} / ${diffPreview.total_source_dbs}`
                  : "不可用"}
              </div>
            </div>

            <div className="rounded-xl border bg-background/60 p-4">
              <div className="text-xs text-muted-foreground">待合并 WAL</div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {diffPreview ? `${pendingWalDbs} 库` : "—"}
              </div>
            </div>

            <div className="rounded-xl border bg-background/60 p-4">
              <div className="text-xs text-muted-foreground">全文索引</div>
              <div className="mt-1.5 flex items-center gap-2 text-sm font-medium">
                <span className="font-mono text-lg font-semibold tabular-nums">
                  {(ftsStatus?.indexed_messages ?? 0).toLocaleString()}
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
          <div className="rounded-lg border bg-background/40 px-4 py-3 space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3">
                <Switch
                  aria-label="同步后更新全文索引"
                  checked={updateFts || rebuildFts}
                  disabled={isSyncing || rebuildFts}
                  onCheckedChange={(checked) => setUpdateFts(checked)}
                />
                <span className="text-sm font-medium">同步后更新全文索引</span>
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
        </CardContent>
      </Card>

      {/* 待同步变更数据库预览列表 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex items-center justify-between gap-2">
            <CardTitle className="text-base">
              源数据库变更预览
            </CardTitle>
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
              当前 {diffPreview.total_source_dbs}{" "}
              个源数据库与本地明文副本一致。
            </div>
          ) : (
            <div className="space-y-2">
              {(showAllDiffDbs ? changedDbs : changedDbs.slice(0, 5)).map(
                (item) => {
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
                },
              )}
              {changedDbs.length > 5 && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-7 px-2 text-xs text-muted-foreground"
                  onClick={() => setShowAllDiffDbs((prev) => !prev)}
                >
                  {showAllDiffDbs
                    ? "收起变更列表"
                    : `展开全部 ${changedDbs.length} 项变更`}
                </Button>
              )}
            </div>
          )}
        </CardContent>
      </Card>

      {/* 媒体缓存分类统计与安全清理区 */}
      <Card>
        <CardHeader className="pb-4">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <HardDrive className="h-4.5 w-4.5 text-primary" />
              <CardTitle className="text-base">媒体缓存清理</CardTitle>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-8 w-8"
              disabled={loading || isCleaning}
              onClick={() => void refreshMediaStatsOnly()}
              title="刷新统计"
              aria-label="刷新媒体缓存统计"
            >
              <RefreshCw
                className={cn("h-4 w-4", loading && "animate-spin")}
              />
            </Button>
          </div>
        </CardHeader>

        <CardContent className="space-y-4">
          {/* 媒体缓存占比堆叠条（可悬停查看详细占比） */}
          {(() => {
            const totalBytes = mediaCache?.total_bytes ?? 0;
            if (totalBytes <= 0 || !mediaCache) {
              return null;
            }
            const segs: {
              key: "image" | "audio" | "other";
              label: string;
              bytes: number;
              files: number;
              colorClass: string;
              dotClass: string;
            }[] = [
              {
                key: "image",
                label: "图片缓存",
                bytes: mediaCache.image_bytes,
                files: mediaCache.image_files,
                colorClass: "bg-primary",
                dotClass: "bg-primary",
              },
              {
                key: "audio",
                label: "语音缓存",
                bytes: mediaCache.audio_bytes,
                files: mediaCache.audio_files,
                colorClass: "bg-teal-600/80 dark:bg-teal-400/80",
                dotClass: "bg-teal-600 dark:bg-teal-400",
              },
              {
                key: "other",
                label: "临时文件",
                bytes: mediaCache.other_bytes,
                files: mediaCache.other_files,
                colorClass: "bg-amber-500/80",
                dotClass: "bg-amber-500",
              },
            ];
            return (
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
                  <span>缓存空间占比分布</span>
                  <div className="flex items-center gap-3">
                    {segs.map((seg) => (
                      <span key={seg.key} className="inline-flex items-center gap-1.5">
                        <span className={cn("h-2 w-2 rounded-full", seg.dotClass)} />
                        <span>{seg.label}</span>
                      </span>
                    ))}
                  </div>
                </div>
                <div
                  className="flex h-3.5 w-full overflow-hidden rounded-full bg-muted/75"
                  onMouseLeave={() => {
                    setHoveredCacheKind(null);
                    hideTooltip();
                  }}
                >
                  {segs.map((seg) => {
                    if (seg.bytes <= 0) {
                      return null;
                    }
                    const pct = (seg.bytes / totalBytes) * 100;
                    const isDimmed =
                      hoveredCacheKind !== null && hoveredCacheKind !== seg.key;
                    return (
                      <div
                        key={seg.key}
                        onMouseEnter={(e) => {
                          setHoveredCacheKind(seg.key);
                          showTooltip(
                            e.currentTarget,
                            <div className="space-y-1">
                              <div className="flex items-center gap-1.5 font-medium text-foreground">
                                <span className={cn("h-2.5 w-2.5 rounded-full", seg.dotClass)} />
                                <span>{seg.label}</span>
                              </div>
                              <div className="flex items-center justify-between gap-3 font-mono tabular-nums">
                                <span className="font-semibold text-foreground">
                                  {formatByteSize(seg.bytes)}
                                </span>
                                <span className="text-muted-foreground">
                                  {pct.toFixed(1)}% · {seg.files.toLocaleString()} 个
                                </span>
                              </div>
                            </div>,
                          );
                        }}
                        className={cn(
                          "h-full min-w-[3px] cursor-pointer transition-all",
                          seg.colorClass,
                          isDimmed && "opacity-35",
                        )}
                        style={{ flexGrow: seg.bytes, flexBasis: 0 }}
                      />
                    );
                  })}
                </div>
              </div>
            );
          })()}

          {/* 4 格媒体分类占用 */}
          <div
            className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4"
            onMouseLeave={() => {
              setHoveredCacheKind(null);
              hideTooltip();
            }}
          >
            <div className="rounded-xl border bg-background/60 p-4">
              <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                <HardDrive className="h-4 w-4" />
                <span>总缓存</span>
              </div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {formatByteSize(mediaCache?.total_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground tabular-nums">
                {(mediaCache?.total_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div
              onMouseEnter={() => setHoveredCacheKind("image")}
              className={cn(
                "rounded-xl border p-4 transition-colors",
                hoveredCacheKind === "image"
                  ? "border-primary/50 bg-primary/8"
                  : "bg-background/60",
              )}
            >
              <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                <FileImage className="h-4 w-4" />
                <span>图片</span>
              </div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {formatByteSize(mediaCache?.image_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground tabular-nums">
                {(mediaCache?.image_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div
              onMouseEnter={() => setHoveredCacheKind("audio")}
              className={cn(
                "rounded-xl border p-4 transition-colors",
                hoveredCacheKind === "audio"
                  ? "border-primary/50 bg-primary/8"
                  : "bg-background/60",
              )}
            >
              <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                <FileAudio className="h-4 w-4" />
                <span>语音</span>
              </div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {formatByteSize(mediaCache?.audio_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground tabular-nums">
                {(mediaCache?.audio_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>

            <div
              onMouseEnter={() => setHoveredCacheKind("other")}
              className={cn(
                "rounded-xl border p-4 transition-colors",
                hoveredCacheKind === "other"
                  ? "border-primary/50 bg-primary/8"
                  : "bg-background/60",
              )}
            >
              <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
                <FileWarning className="h-4 w-4" />
                <span>临时文件</span>
              </div>
              <div className="mt-1.5 font-mono text-lg font-semibold tabular-nums">
                {formatByteSize(mediaCache?.other_bytes ?? 0)}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground tabular-nums">
                {(mediaCache?.other_files ?? 0).toLocaleString()} 个文件
              </div>
            </div>
          </div>

          {/* 滑动时间胶囊 + 组合清理按钮 */}
          {(() => {
            const activeOlderIdx = Math.max(
              0,
              OLDER_THAN_OPTIONS.findIndex((o) => o.value === olderThanDays),
            );
            const currentCleanOption =
              CLEAN_SCOPE_OPTIONS.find((o) => o.scope === selectedCleanScope) ??
              CLEAN_SCOPE_OPTIONS[0];
            const cleanDisabled =
              isCleaning ||
              isSyncing ||
              (mediaCache?.total_files ?? 0) === 0;
            const confirmOpen = pendingCleanScope === selectedCleanScope;

            return (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-background/40 px-4 py-3.5">
                {/* 滑动时间胶囊 */}
                <div
                  role="radiogroup"
                  aria-label="缓存保留时间范围"
                  className="relative inline-grid grid-cols-4 rounded-full border bg-muted/70 p-1"
                >
                  <span
                    aria-hidden="true"
                    className="pointer-events-none absolute top-1 bottom-1 left-1 w-[calc((100%-0.5rem)/4)] rounded-full bg-card shadow-xs transition-transform duration-200 ease-out"
                    style={{
                      transform: `translateX(${activeOlderIdx * 100}%)`,
                    }}
                  />
                  {OLDER_THAN_OPTIONS.map((opt) => {
                    const active = olderThanDays === opt.value;
                    return (
                      <button
                        key={String(opt.value)}
                        type="button"
                        role="radio"
                        aria-checked={active}
                        disabled={isCleaning || isDryRunning}
                        onClick={() => {
                          setOlderThanDays(opt.value);
                          setDryRunReport(null);
                        }}
                        className={cn(
                          "relative z-10 cursor-pointer rounded-full px-3.5 py-1.5 text-center text-sm transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                          active
                            ? "font-medium text-foreground"
                            : "text-muted-foreground hover:text-foreground",
                        )}
                      >
                        {opt.label}
                      </button>
                    );
                  })}
                </div>

                {/* 主按钮（触发/收起确认）+ 下拉切换范围按钮（仅切换选项，不直接触发删除确认） */}
                <div ref={cleanMenuRef} className="relative inline-flex items-center">
                  <Button
                    type="button"
                    variant={confirmOpen ? "secondary" : "outline"}
                    size="sm"
                    disabled={cleanDisabled}
                    onClick={() => {
                      if (confirmOpen) {
                        setPendingCleanScope(null);
                        setDryRunReport(null);
                      } else {
                        handleRequestCleanScope(selectedCleanScope);
                      }
                    }}
                    className="rounded-r-none border-r-0"
                  >
                    <Trash2 className="h-4 w-4" />
                    <span>{currentCleanOption.label}</span>
                  </Button>
                  <Button
                    type="button"
                    variant={confirmOpen ? "secondary" : "outline"}
                    size="sm"
                    disabled={cleanDisabled}
                    onClick={() => setShowCleanMenu((prev) => !prev)}
                    aria-label="选择缓存清理类型"
                    aria-expanded={showCleanMenu}
                    className="rounded-l-none px-2.5"
                  >
                    <ChevronDown className="h-4 w-4" />
                  </Button>

                  {showCleanMenu && (
                    <div
                      role="menu"
                      className="absolute right-0 bottom-full z-30 mb-1.5 w-48 rounded-xl border bg-popover p-1.5 text-popover-foreground shadow-lg"
                    >
                      {CLEAN_SCOPE_OPTIONS.map((opt) => {
                        const selected = opt.scope === selectedCleanScope;
                        return (
                          <button
                            key={opt.scope}
                            type="button"
                            role="menuitem"
                            onClick={() => {
                              setSelectedCleanScope(opt.scope);
                              setPendingCleanScope(null);
                              setDryRunReport(null);
                              setCleanError(null);
                              setShowCleanMenu(false);
                            }}
                            className={cn(
                              "flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg px-3 py-2 text-left text-sm transition-colors hover:bg-accent",
                              selected && "bg-accent/60 font-medium",
                            )}
                          >
                            <span>{opt.label}</span>
                            {selected && <Check className="h-4 w-4 text-primary" />}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              </div>
            );
          })()}

          {/* 二次确认提示面板 */}
          {pendingScopeMeta && (
            <div className="space-y-3 rounded-xl border bg-muted/40 p-4">
              <div className="flex items-start gap-2.5">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                <div className="space-y-1 text-sm">
                  <div className="font-semibold text-foreground">
                    确认{pendingScopeMeta.label}（
                    {OLDER_THAN_OPTIONS.find((o) => o.value === olderThanDays)
                      ?.label ?? "全部"}
                    ）
                  </div>
                  <p className="text-xs text-muted-foreground">
                    {pendingScopeMeta.description}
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
      <ChartTooltipOverlay tooltip={tooltip} />
    </div>
  );
}
