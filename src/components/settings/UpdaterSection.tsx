import {
  AlertCircle,
  CheckCircle2,
  Download,
  Loader2,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  type AppError,
  cancelUpdateDownload,
  checkForUpdates,
  downloadAndInstallUpdate,
  getUpdaterStatus,
  listenUpdateProgress,
  parseAppError,
  type RuntimeMode,
  type UpdateCheckResultDto,
  type UpdateInstallResultDto,
  type UpdateProgressDto,
  type UpdateProgressPhase,
  type UpdaterPubkeySource,
  type UpdaterStatusDto,
} from "@/lib/tauri";

export interface UpdaterSectionProps {
  runtimeMode?: RuntimeMode;
  refreshNonce?: number;
  initialCheckResult?: UpdateCheckResultDto | null;
  onCheckResultChange?: (result: UpdateCheckResultDto | null) => void;
}

function formatUpdaterBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "未知大小";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function formatPubkeySourceLabel(source: UpdaterPubkeySource): string {
  if (source === "tauri_config") {
    return "tauri.conf.json";
  }
  if (source === "compile_env") {
    return "编译期注入";
  }
  return "未配置";
}

function formatProgressPhaseLabel(phase: UpdateProgressPhase): string {
  switch (phase) {
    case "checking":
      return "正在检查更新";
    case "downloading":
      return "正在下载安装包";
    case "verifying":
      return "正在校验 minisign 签名";
    case "installing":
      return "正在安装更新";
    case "completed":
      return "安装已完成";
    case "cancelled":
      return "已取消下载";
    case "failed":
      return "更新执行失败";
  }
}

export function UpdaterSection({
  runtimeMode = "installed",
  refreshNonce = 0,
  initialCheckResult = null,
  onCheckResultChange,
}: UpdaterSectionProps) {
  const [status, setStatus] = useState<UpdaterStatusDto | null>(null);
  const [statusLoading, setStatusLoading] = useState<boolean>(true);
  const [checkResult, setCheckResult] = useState<UpdateCheckResultDto | null>(
    initialCheckResult,
  );
  const [hasUserInteracted, setHasUserInteracted] = useState<boolean>(false);
  const [isChecking, setIsChecking] = useState<boolean>(false);
  const [isInstalling, setIsInstalling] = useState<boolean>(false);
  const [isCancelling, setIsCancelling] = useState<boolean>(false);
  const [progress, setProgress] = useState<UpdateProgressDto | null>(null);
  const [installResult, setInstallResult] =
    useState<UpdateInstallResultDto | null>(null);
  const [actionError, setActionError] = useState<AppError | null>(null);

  const loadStatus = useCallback(async () => {
    setStatusLoading(true);
    try {
      const nextStatus = await getUpdaterStatus();
      setStatus(nextStatus);
    } catch (err) {
      setActionError(parseAppError(err));
    } finally {
      setStatusLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadStatus();
  }, [loadStatus, refreshNonce]);

  useEffect(() => {
    if (!hasUserInteracted && initialCheckResult) {
      setCheckResult(initialCheckResult);
    }
  }, [initialCheckResult, hasUserInteracted]);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void listenUpdateProgress((payload) => {
      if (!active) {
        return;
      }
      setProgress(payload);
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

  const handleManualCheck = async () => {
    setHasUserInteracted(true);
    setIsChecking(true);
    setActionError(null);
    setInstallResult(null);
    setProgress(null);

    try {
      const result = await checkForUpdates({ manual: true });
      setCheckResult(result);
      onCheckResultChange?.(result);
    } catch (err) {
      setActionError(parseAppError(err));
    } finally {
      setIsChecking(false);
      await loadStatus();
    }
  };

  const handleDownloadAndInstall = async () => {
    if (!checkResult || checkResult.status !== "available") {
      return;
    }
    setHasUserInteracted(true);
    setIsInstalling(true);
    setIsCancelling(false);
    setActionError(null);
    setInstallResult(null);

    try {
      const result = await downloadAndInstallUpdate({
        expected_version: checkResult.available_version,
      });
      setInstallResult(result);
    } catch (err) {
      setActionError(parseAppError(err));
    } finally {
      setIsInstalling(false);
      setIsCancelling(false);
      await loadStatus();
    }
  };

  const handleCancelDownload = async () => {
    setIsCancelling(true);
    setActionError(null);
    try {
      await cancelUpdateDownload();
    } catch (err) {
      setActionError(parseAppError(err));
      setIsCancelling(false);
    }
  };

  const isBusy = Boolean(status?.busy) || isChecking || isInstalling;
  const isPortable =
    runtimeMode === "portable" ||
    Boolean(status?.portable_mode || checkResult?.portable_mode);
  const canAutoInstall = Boolean(
    checkResult?.status === "available" &&
      checkResult.can_auto_install &&
      !isPortable,
  );
  const showProgressPanel =
    isInstalling ||
    (progress !== null &&
      (progress.phase === "downloading" ||
        progress.phase === "verifying" ||
        progress.phase === "installing"));

  const progressPercent =
    progress?.percent !== null && progress?.percent !== undefined
      ? Math.max(0, Math.min(100, progress.percent))
      : null;

  return (
    <div className="space-y-3 rounded-lg border bg-background/50 p-3.5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-xs font-medium text-foreground">
              签名自更新状态
            </span>
            <Badge variant="outline" className="font-mono text-[10px]">
              当前 v{status?.current_version ?? "0.1.0"}
            </Badge>
            {statusLoading ? (
              <Badge variant="secondary" className="text-[10px]">
                读取中...
              </Badge>
            ) : status?.configured ? (
              <Badge variant="success" className="gap-1 text-[10px]">
                <ShieldCheck className="h-3 w-3" />
                <span>
                  minisign 公钥就绪（{formatPubkeySourceLabel(status.pubkey_source)} ·{" "}
                  {status.endpoints_count} 端点）
                </span>
              </Badge>
            ) : (
              <Badge variant="secondary" className="gap-1 text-[10px]">
                <ShieldAlert className="h-3 w-3" />
                <span>未配置正式发布公钥</span>
              </Badge>
            )}
            {isPortable ? (
              <Badge variant="warning" className="text-[10px]">
                便携版（数据隔离于程序目录）
              </Badge>
            ) : (
              <Badge variant="outline" className="text-[10px]">
                安装版
              </Badge>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground">
            <span>
              代理通道：
              {status?.proxy_configured && status.proxy_display ? (
                <code className="ml-1 font-mono text-foreground">
                  {status.proxy_display}
                </code>
              ) : (
                "直连（未配置代理）"
              )}
            </span>
            {status?.has_pending_update && status.pending_version && (
              <span>
                待安装版本：
                <code className="ml-1 font-mono text-foreground">
                  v{status.pending_version}
                </code>
              </span>
            )}
          </div>
        </div>

        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={isBusy}
          onClick={() => void handleManualCheck()}
        >
          {isChecking ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <RefreshCw className="h-3.5 w-3.5" />
          )}
          <span>{isChecking ? "正在检查..." : "立即检查更新"}</span>
        </Button>
      </div>

      {!statusLoading && status && !status.configured && (
        <div className="rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
          当前构建未注入正式发布 minisign 公钥或更新端点，已安全降级为禁用签名更新检查与安装（绝不跳过签名验证）。
        </div>
      )}

      {isPortable && (
        <div className="flex items-start gap-2 rounded-md border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
          <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
          <span>
            当前运行在便携版（检测到 <code className="font-mono">.memotrace-portable</code>）：配置与数据均隔离存放在程序目录{" "}
            <code className="font-mono">workspace/</code> 与{" "}
            <code className="font-mono">data/</code>{" "}
            中，仅支持只读检查新版本与查看发布说明，不会触发就地覆盖安装。
          </span>
        </div>
      )}

      {checkResult && checkResult.status === "available" && (
        <div className="space-y-2.5 rounded-md border border-primary/30 bg-primary/5 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant="default" className="font-mono text-[11px]">
                发现新版本 v{checkResult.available_version ?? "未知"}
              </Badge>
              {checkResult.pub_date && (
                <span className="font-mono text-[11px] text-muted-foreground">
                  发布时间：{checkResult.pub_date}
                </span>
              )}
            </div>

            {canAutoInstall && (
              <Button
                type="button"
                size="sm"
                disabled={isBusy}
                onClick={() => void handleDownloadAndInstall()}
              >
                {isInstalling ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Download className="h-3.5 w-3.5" />
                )}
                <span>{isInstalling ? "正在下载安装..." : "下载并安装"}</span>
              </Button>
            )}
          </div>

          <p className="text-xs text-muted-foreground">{checkResult.message}</p>

          {checkResult.notes && (
            <div className="max-h-40 overflow-y-auto rounded border bg-background/80 p-2.5 text-xs leading-relaxed text-foreground whitespace-pre-wrap break-words">
              {checkResult.notes}
            </div>
          )}

          {!canAutoInstall && (
            <div className="text-[11px] text-amber-700 dark:text-amber-300">
              {isPortable
                ? "当前为便携版，不会触发就地覆盖安装：请手动下载新版 Portable ZIP 并覆盖程序文件（注意不要覆盖 workspace/ 与 data/ 数据目录）。"
                : "当前环境暂不支持自动安装，请前往发布页手动下载对应版本。"}
            </div>
          )}
        </div>
      )}

      {checkResult && checkResult.status === "up_to_date" && (
        <div className="flex items-start gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
          <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
          <span>{checkResult.message}</span>
        </div>
      )}

      {checkResult &&
        (checkResult.status === "not_configured" ||
          checkResult.status === "disabled") && (
          <div className="rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
            {checkResult.message}
          </div>
        )}

      {showProgressPanel && (
        <div className="space-y-2 rounded-md border bg-card p-3">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex items-center gap-2 font-medium text-foreground">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>
                {progress
                  ? formatProgressPhaseLabel(progress.phase)
                  : "正在准备下载更新"}
                {progress?.version ? ` (v${progress.version})` : ""}
              </span>
            </div>
            <div className="flex items-center gap-2">
              <span className="font-mono text-[11px] text-muted-foreground">
                {formatUpdaterBytes(progress?.downloaded_bytes ?? 0)}
                {progress?.total_bytes !== null &&
                progress?.total_bytes !== undefined
                  ? ` / ${formatUpdaterBytes(progress.total_bytes)}`
                  : ""}
                {progressPercent !== null ? ` (${progressPercent}%)` : ""}
              </span>
              {isInstalling && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={isCancelling}
                  onClick={() => void handleCancelDownload()}
                >
                  <XCircle className="h-3.5 w-3.5" />
                  <span>{isCancelling ? "正在取消..." : "取消下载"}</span>
                </Button>
              )}
            </div>
          </div>

          <div className="h-2 w-full overflow-hidden rounded-full bg-muted">
            <div
              className={
                progressPercent !== null
                  ? "h-full bg-primary transition-all duration-200"
                  : "h-full w-1/3 animate-pulse bg-primary"
              }
              style={
                progressPercent !== null
                  ? { width: `${progressPercent}%` }
                  : undefined
              }
            />
          </div>

          {progress?.message && (
            <div className="text-[11px] text-muted-foreground">
              {progress.message}
            </div>
          )}
        </div>
      )}

      {installResult && installResult.status === "installed" && (
        <div className="flex items-start gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
          <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="space-y-0.5">
            <div className="font-medium">
              {installResult.installed_version
                ? `已完成 v${installResult.installed_version} 签名校验与安装`
                : "已完成更新签名校验与安装"}
            </div>
            <div>
              {installResult.message}
              {installResult.restart_recommended
                ? " 请重启 MemoTrace 应用以使新版本生效。"
                : ""}
            </div>
          </div>
        </div>
      )}

      {installResult && installResult.status === "cancelled" && (
        <div className="rounded-md border bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
          {installResult.message}
        </div>
      )}

      {actionError && (
        <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="space-y-0.5">
            <div className="font-medium">
              [{actionError.code}] {actionError.message}
            </div>
            {actionError.hint && (
              <div className="opacity-90">{actionError.hint}</div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
