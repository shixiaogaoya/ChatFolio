import {
  AlertCircle,
  Archive,
  CheckCircle2,
  Cpu,
  FolderCog,
  FolderOpen,
  KeyRound,
  MessageSquare,
  Monitor,
  Moon,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Settings2,
  ShieldCheck,
  Sun,
} from "lucide-react";
import type { ComponentType } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { SetupWizardPanel } from "@/components/SetupWizardPanel";
import { ExportWorkspace } from "@/components/export/ExportWorkspace";
import { FtsSearchWorkspace } from "@/components/search/FtsSearchWorkspace";
import { UpdaterSection } from "@/components/settings/UpdaterSection";
import { SyncManagerWorkspace } from "@/components/sync/SyncManagerWorkspace";
import {
  type ChatJumpTarget,
  ChatViewerWorkspace,
} from "@/components/viewer/ChatViewerWorkspace";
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
  type AppShellStatus,
  checkForUpdates,
  formatIpcError,
  type GlobalConfig,
  getAppShellStatus,
  getDefaultWorkspaceDir,
  isDesktopHost,
  isTauriRuntime,
  loadGlobalConfig,
  pickDirectory,
  resolveRuntimeMode,
  resolveShellFfmpegSource,
  saveGlobalConfig,
  type ThemePreference,
  type UpdateCheckResultDto,
  validateFfmpegPathInput,
  validateProxyUrlInput,
  validateWorkspaceDirInput,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

type NavId =
  | "overview"
  | "capabilities"
  | "wizard"
  | "chat"
  | "search"
  | "sync"
  | "export";

interface NavItem {
  id: NavId;
  label: string;
  icon: ComponentType<{ className?: string }>;
  stage: string;
  slice?: string;
  placeholderSummary?: string;
  placeholderScope?: string[];
}

const PRIMARY_NAV: NavItem[] = [
  {
    id: "overview",
    label: "桌面概览 / 工作区设置",
    icon: Settings2,
    stage: "M1 已就绪",
  },
  {
    id: "wizard",
    label: "引导与账号",
    icon: KeyRound,
    stage: "M1 已就绪",
  },
  {
    id: "chat",
    label: "聊天浏览",
    icon: MessageSquare,
    stage: "M2 已就绪",
  },
  {
    id: "search",
    label: "全文检索",
    icon: Search,
    stage: "M2 已就绪",
  },
  {
    id: "sync",
    label: "增量同步",
    icon: RefreshCw,
    stage: "M2 已就绪",
  },
  {
    id: "export",
    label: "离线导出",
    icon: Archive,
    stage: "M3 已就绪",
  },
  {
    id: "capabilities",
    label: "M0 核心底座状态",
    icon: Cpu,
    stage: "M0 已就绪",
  },
];

const PLANNED_NAV: NavItem[] = [];

const THEME_OPTIONS: {
  value: ThemePreference;
  label: string;
  icon: ComponentType<{ className?: string }>;
}[] = [
  { value: "system", label: "跟随系统", icon: Monitor },
  { value: "light", label: "浅色", icon: Sun },
  { value: "dark", label: "深色", icon: Moon },
];

function applyThemeClass(theme: ThemePreference, prefersDark: boolean): void {
  const shouldUseDark =
    theme === "dark" || (theme === "system" && prefersDark);
  document.documentElement.classList.toggle("dark", shouldUseDark);
}

function normalizeOptionalInput(value: string | null | undefined): string {
  return value ?? "";
}

function configsEqual(
  a: GlobalConfig | null,
  b: GlobalConfig | null,
): boolean {
  if (!a || !b) {
    return false;
  }
  return (
    a.schema_version === b.schema_version &&
    a.workspace_dir.trim() === b.workspace_dir.trim() &&
    a.active_account_id === b.active_account_id &&
    a.update_check_enabled === b.update_check_enabled &&
    (a.proxy_url ?? "") === (b.proxy_url ?? "") &&
    (a.ffmpeg_path ?? "") === (b.ffmpeg_path ?? "") &&
    a.theme === b.theme
  );
}

function getCapabilityBadgeVariant(
  status: string,
): "success" | "warning" | "secondary" {
  const normalized = status.trim().toLowerCase();
  if (
    normalized === "ready" ||
    normalized === "ok" ||
    normalized === "available"
  ) {
    return "success";
  }
  if (normalized === "degraded" || normalized === "pending") {
    return "warning";
  }
  return "secondary";
}

export default function App() {
  const desktopHost = isDesktopHost();
  const [activeNav, setActiveNav] = useState<NavId>("overview");
  const [shellStatus, setShellStatus] = useState<AppShellStatus | null>(null);
  const [savedConfig, setSavedConfig] = useState<GlobalConfig | null>(null);
  const [draftConfig, setDraftConfig] = useState<GlobalConfig | null>(null);
  const [proxyInput, setProxyInput] = useState<string>("");
  const [ffmpegInput, setFfmpegInput] = useState<string>("");

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshingStatus, setIsRefreshingStatus] = useState<boolean>(false);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveFeedback, setSaveFeedback] = useState<{
    type: "success" | "error";
    message: string;
  } | null>(null);
  const themeSaveSeqRef = useRef<number>(0);
  const jumpNonceRef = useRef<number>(0);
  const startupUpdateTriggeredRef = useRef<boolean>(false);
  const [pendingJumpTarget, setPendingJumpTarget] =
    useState<ChatJumpTarget | null>(null);
  const [workspaceRefreshNonce, setWorkspaceRefreshNonce] = useState<number>(0);
  const [updateCheckResult, setUpdateCheckResult] =
    useState<UpdateCheckResultDto | null>(null);

  const loadInitialState = useCallback(async () => {
    setIsLoading(true);
    setLoadError(null);
    try {
      const [status, config] = await Promise.all([
        getAppShellStatus(),
        loadGlobalConfig(),
      ]);
      setShellStatus(status);
      setSavedConfig(config);
      setDraftConfig(config);
      setProxyInput(normalizeOptionalInput(config.proxy_url));
      setFfmpegInput(normalizeOptionalInput(config.ffmpeg_path));

      if (
        !startupUpdateTriggeredRef.current &&
        isTauriRuntime() &&
        config.update_check_enabled === true
      ) {
        startupUpdateTriggeredRef.current = true;
        void checkForUpdates({ manual: false })
          .then((result) => {
            setUpdateCheckResult(result);
          })
          .catch(() => {
            // 启动静默检查失败时不弹窗打扰，用户可在设置页手动检查查看详情
          });
      }
    } catch (err) {
      setLoadError(formatIpcError(err));
    } finally {
      setIsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadInitialState();
  }, [loadInitialState]);

  const activeTheme: ThemePreference =
    draftConfig?.theme ?? savedConfig?.theme ?? "system";

  useEffect(() => {
    const mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
    applyThemeClass(activeTheme, mediaQuery.matches);

    if (activeTheme !== "system") {
      return;
    }

    const handleChange = (event: MediaQueryListEvent) => {
      applyThemeClass("system", event.matches);
    };
    mediaQuery.addEventListener("change", handleChange);
    return () => {
      mediaQuery.removeEventListener("change", handleChange);
    };
  }, [activeTheme]);

  const refreshShellStatus = async () => {
    setIsRefreshingStatus(true);
    setLoadError(null);
    try {
      const status = await getAppShellStatus();
      setShellStatus(status);
    } catch (err) {
      setLoadError(formatIpcError(err));
    } finally {
      setIsRefreshingStatus(false);
    }
  };

  const handleSelectTheme = useCallback(
    async (nextTheme: ThemePreference) => {
      setSaveFeedback(null);
      setDraftConfig((prev) =>
        prev ? { ...prev, theme: nextTheme } : prev,
      );

      if (!desktopHost) {
        setSavedConfig((prev) =>
          prev ? { ...prev, theme: nextTheme } : prev,
        );
        return;
      }

      const seq = ++themeSaveSeqRef.current;
      try {
        const latestOnDisk = await loadGlobalConfig();
        const persisted = await saveGlobalConfig({
          ...latestOnDisk,
          theme: nextTheme,
        });
        if (seq !== themeSaveSeqRef.current) {
          return;
        }
        setSavedConfig(persisted);
        setDraftConfig((prev) =>
          prev
            ? {
                ...prev,
                theme: persisted.theme,
                active_account_id: persisted.active_account_id,
                ffmpeg_path: persisted.ffmpeg_path ?? null,
              }
            : persisted,
        );
      } catch (err) {
        if (seq === themeSaveSeqRef.current) {
          setLoadError(`保存界面主题失败：${formatIpcError(err)}`);
        }
      }
    },
    [desktopHost],
  );

  const handleAccountActivated = useCallback(
    async (updatedConfig?: GlobalConfig) => {
      try {
        const [status, latestConfig] = await Promise.all([
          getAppShellStatus(),
          updatedConfig ? Promise.resolve(updatedConfig) : loadGlobalConfig(),
        ]);
        setShellStatus(status);
        setSavedConfig(latestConfig);
        setDraftConfig((prev) =>
          prev
            ? {
                ...prev,
                active_account_id: latestConfig.active_account_id,
                ffmpeg_path: latestConfig.ffmpeg_path ?? null,
              }
            : latestConfig,
        );
        setPendingJumpTarget(null);
        setWorkspaceRefreshNonce((prev) => prev + 1);
      } catch (err) {
        setLoadError(formatIpcError(err));
      }
    },
    [],
  );

  const handleUseDefaultWorkspace = async () => {
    if (!draftConfig) {
      return;
    }
    setSaveFeedback(null);
    try {
      const defaultDir = await getDefaultWorkspaceDir();
      setDraftConfig({
        ...draftConfig,
        workspace_dir: defaultDir,
      });
    } catch (err) {
      setSaveFeedback({
        type: "error",
        message: `读取默认工作目录失败：${formatIpcError(err)}`,
      });
    }
  };

  const handlePickWorkspaceDir = async () => {
    if (!draftConfig) {
      return;
    }
    setSaveFeedback(null);
    try {
      const picked = await pickDirectory(
        "选择 MemoTrace 独立工作目录",
        draftConfig.workspace_dir,
      );
      if (picked) {
        setDraftConfig({
          ...draftConfig,
          workspace_dir: picked,
        });
      }
    } catch (err) {
      setSaveFeedback({
        type: "error",
        message: formatIpcError(err),
      });
    }
  };

  const handleResetDraft = () => {
    if (!savedConfig) {
      return;
    }
    setDraftConfig({ ...savedConfig });
    setProxyInput(normalizeOptionalInput(savedConfig.proxy_url));
    setFfmpegInput(normalizeOptionalInput(savedConfig.ffmpeg_path));
    setSaveFeedback(null);
  };

  const normalizedDraft: GlobalConfig | null = useMemo(() => {
    if (!draftConfig) {
      return null;
    }
    const trimmedProxy = proxyInput.trim();
    const trimmedFfmpeg = ffmpegInput.trim();
    return {
      ...draftConfig,
      workspace_dir: draftConfig.workspace_dir.trim(),
      proxy_url: trimmedProxy ? trimmedProxy : null,
      ffmpeg_path: trimmedFfmpeg ? trimmedFfmpeg : null,
    };
  }, [draftConfig, proxyInput, ffmpegInput]);

  const workspaceValidationError = useMemo(() => {
    if (!draftConfig) {
      return null;
    }
    return validateWorkspaceDirInput(draftConfig.workspace_dir);
  }, [draftConfig]);

  const proxyValidationError = useMemo(
    () => validateProxyUrlInput(proxyInput),
    [proxyInput],
  );

  const ffmpegValidationError = useMemo(
    () => validateFfmpegPathInput(ffmpegInput),
    [ffmpegInput],
  );

  const ffmpegSourceBadge = useMemo(() => {
    if (!shellStatus) {
      return { variant: "secondary" as const, label: "检测中..." };
    }
    const source = resolveShellFfmpegSource(
      shellStatus,
      savedConfig?.ffmpeg_path,
    );
    if (source === "custom") {
      return { variant: "success" as const, label: "自定义本机路径" };
    }
    if (source === "sidecar") {
      return { variant: "success" as const, label: "内置 LGPL sidecar" };
    }
    return {
      variant: "secondary" as const,
      label: "未检测到（WxAM 降级缩略图）",
    };
  }, [shellStatus, savedConfig?.ffmpeg_path]);

  const runtimeMode = useMemo(
    () => resolveRuntimeMode(shellStatus),
    [shellStatus],
  );

  const hasUnsavedChanges = useMemo(
    () => !configsEqual(savedConfig, normalizedDraft),
    [savedConfig, normalizedDraft],
  );

  const handleSaveConfig = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!normalizedDraft) {
      return;
    }

    if (workspaceValidationError) {
      setSaveFeedback({
        type: "error",
        message: workspaceValidationError,
      });
      return;
    }

    if (proxyValidationError) {
      setSaveFeedback({
        type: "error",
        message: proxyValidationError,
      });
      return;
    }

    if (ffmpegValidationError) {
      setSaveFeedback({
        type: "error",
        message: ffmpegValidationError,
      });
      return;
    }

    setIsSaving(true);
    setSaveFeedback(null);
    try {
      const persisted = await saveGlobalConfig(normalizedDraft);
      setSavedConfig(persisted);
      setDraftConfig(persisted);
      setProxyInput(normalizeOptionalInput(persisted.proxy_url));
      setFfmpegInput(normalizeOptionalInput(persisted.ffmpeg_path));
      const updatedStatus = await getAppShellStatus();
      setShellStatus(updatedStatus);
      setWorkspaceRefreshNonce((prev) => prev + 1);
      setSaveFeedback({
        type: "success",
        message: `配置已原子保存至 ${updatedStatus.active_config_path}`,
      });
    } catch (err) {
      setSaveFeedback({
        type: "error",
        message: formatIpcError(err),
      });
    } finally {
      setIsSaving(false);
    }
  };

  const currentPlannedItem = PLANNED_NAV.find((item) => item.id === activeNav);

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
      {/* 左侧导航栏 */}
      <aside className="flex w-64 shrink-0 flex-col border-r bg-card/70">
        <div className="flex h-14 items-center justify-between px-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-md bg-primary text-primary-foreground text-xs font-semibold">
              MT
            </div>
            <div className="leading-tight">
              <div className="text-sm font-semibold tracking-tight">
                MemoTrace
              </div>
              <div className="text-[11px] text-muted-foreground">
                本地只读归档壳层
              </div>
            </div>
          </div>
          <Badge variant="outline" className="font-mono text-[10px]">
            v{shellStatus?.app_version ?? "0.1.0"}
          </Badge>
        </div>

        <Separator />

        <nav className="flex-1 space-y-5 overflow-y-auto px-3 py-4">
          <div className="space-y-1">
            <div className="px-2 pb-1 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
              当前可用
            </div>
            {PRIMARY_NAV.map((item) => {
              const Icon = item.icon;
              const isActive = activeNav === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => setActiveNav(item.id)}
                  className={cn(
                    "flex w-full cursor-pointer items-center justify-between rounded-md px-2.5 py-2 text-left text-sm transition-colors",
                    isActive
                      ? "bg-accent font-medium text-accent-foreground"
                      : "text-muted-foreground hover:bg-accent/60 hover:text-foreground",
                  )}
                >
                  <span className="flex items-center gap-2.5 truncate">
                    <Icon className="h-4 w-4 shrink-0" />
                    <span className="truncate">{item.label}</span>
                  </span>
                </button>
              );
            })}
          </div>

          {PLANNED_NAV.length > 0 && (
            <div className="space-y-1">
              <div className="px-2 pb-1 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                规划切片占位
              </div>
              {PLANNED_NAV.map((item) => {
                const Icon = item.icon;
                const isActive = activeNav === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setActiveNav(item.id)}
                    className={cn(
                      "flex w-full cursor-pointer items-center justify-between rounded-md px-2.5 py-2 text-left text-sm transition-colors",
                      isActive
                        ? "bg-accent font-medium text-accent-foreground"
                        : "text-muted-foreground hover:bg-accent/60 hover:text-foreground",
                    )}
                  >
                    <span className="flex items-center gap-2.5 truncate">
                      <Icon className="h-4 w-4 shrink-0 opacity-75" />
                      <span className="truncate">{item.label}</span>
                    </span>
                    <span className="ml-2 shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                      {item.stage.split(" ")[0]}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </nav>

        <Separator />

        <div className="space-y-2 p-3 text-xs text-muted-foreground">
          <div className="flex items-center gap-1.5 font-medium text-foreground">
            <ShieldCheck className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
            <span>核心层零联网 · 源目录只读</span>
          </div>
          <div className="truncate font-mono text-[11px]">
            平台：{shellStatus?.platform ?? "检测中"}
          </div>
        </div>
      </aside>

      {/* 右侧主区 */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* 顶部状态栏 */}
        <header className="flex h-14 shrink-0 items-center justify-between border-b bg-card/40 px-6">
          <div className="flex items-center gap-3">
            <h1 className="text-sm font-semibold">
              {PRIMARY_NAV.find((i) => i.id === activeNav)?.label ??
                currentPlannedItem?.label ??
                "MemoTrace"}
            </h1>
            {desktopHost ? (
              <Badge variant="success">Tauri 桌面宿主已连接</Badge>
            ) : (
              <Badge variant="warning">
                纯浏览器只读演示模式（未运行在桌面宿主内）
              </Badge>
            )}
            {updateCheckResult?.status === "available" &&
              updateCheckResult.available_version && (
                <button
                  type="button"
                  onClick={() => setActiveNav("overview")}
                  className="cursor-pointer"
                  title="前往工作区设置查看更新详情"
                >
                  <Badge variant="default">
                    发现新版本 v{updateCheckResult.available_version}
                  </Badge>
                </button>
              )}
          </div>

          <div className="flex items-center gap-2">
            <span className="text-xs text-muted-foreground">界面主题</span>
            <div className="inline-flex rounded-md border bg-background p-0.5">
              {THEME_OPTIONS.map((option) => {
                const Icon = option.icon;
                const selected = activeTheme === option.value;
                return (
                  <button
                    key={option.value}
                    type="button"
                    disabled={!draftConfig}
                    onClick={() => void handleSelectTheme(option.value)}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1 rounded px-2 py-1 text-xs transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                      selected
                        ? "bg-accent font-medium text-accent-foreground"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                    title={`切换为${option.label}主题`}
                  >
                    <Icon className="h-3.5 w-3.5" />
                    <span>{option.label}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </header>

        {/* 主内容区 */}
        {activeNav === "chat" ? (
          <main className="flex min-w-0 flex-1 overflow-hidden">
            <ChatViewerWorkspace
              activeAccountId={
                savedConfig?.active_account_id ??
                draftConfig?.active_account_id ??
                null
              }
              jumpTarget={pendingJumpTarget}
              onJumpTargetConsumed={() => setPendingJumpTarget(null)}
              refreshNonce={workspaceRefreshNonce}
              onNavigateToWizard={() => setActiveNav("wizard")}
            />
          </main>
        ) : (
          <main className="flex-1 overflow-y-auto p-6">
            <div className="mx-auto max-w-5xl space-y-5">
            {!desktopHost && (
              <div className="flex items-start gap-3 rounded-lg border border-amber-500/30 bg-amber-500/10 px-4 py-3 text-xs text-amber-800 dark:text-amber-200">
                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                <div className="space-y-0.5">
                  <div className="font-medium">
                    当前处于纯浏览器预览环境，未运行在 Tauri v2 桌面宿主内
                  </div>
                  <div className="opacity-90">
                    界面当前展示安全降级的只读演示数据；实际读写本地{" "}
                    <code className="font-mono">config.json</code> 与调用 Rust
                    核心能力需通过 Tauri 桌面端启动。
                  </div>
                </div>
              </div>
            )}

            {loadError && (
              <div className="flex items-start justify-between gap-3 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
                <div className="flex items-start gap-2.5">
                  <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                  <div>
                    <div className="font-medium">桌面宿主数据加载失败</div>
                    <div className="mt-0.5">{loadError}</div>
                  </div>
                </div>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => void loadInitialState()}
                >
                  重试
                </Button>
              </div>
            )}

            {activeNav === "overview" && (
              <div className="space-y-5">
                {/* 宿主与路径概览 */}
                <Card>
                  <CardHeader className="pb-3">
                    <div className="flex items-center justify-between gap-4">
                      <div>
                        <div className="flex flex-wrap items-center gap-2">
                          <CardTitle>桌面宿主与工作区概览</CardTitle>
                          {runtimeMode === "portable" ? (
                            <Badge variant="warning">
                              便携版（数据隔离于程序目录）
                            </Badge>
                          ) : (
                            <Badge variant="outline">安装版</Badge>
                          )}
                        </div>
                        <CardDescription>
                          所有解密副本、媒体缓存与检索库统一隔离存放在独立工作目录中。
                        </CardDescription>
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        <Button
                          size="sm"
                          onClick={() => setActiveNav("wizard")}
                        >
                          <KeyRound className="h-3.5 w-3.5" />
                          <span>前往引导与账号</span>
                        </Button>
                        <Button
                          variant="outline"
                          size="sm"
                          disabled={isLoading || isRefreshingStatus}
                          onClick={() => void refreshShellStatus()}
                        >
                          <RefreshCw
                            className={cn(
                              "h-3.5 w-3.5",
                              isRefreshingStatus && "animate-spin",
                            )}
                          />
                          <span>刷新状态</span>
                        </Button>
                      </div>
                    </div>
                  </CardHeader>
                  <CardContent className="grid gap-3 sm:grid-cols-2">
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="text-xs text-muted-foreground">
                        当前激活账号
                      </div>
                      <div className="mt-1 font-mono text-xs font-medium">
                        {draftConfig?.active_account_id ??
                          "未选择（请前往引导与账号初始化）"}
                      </div>
                    </div>
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="text-xs text-muted-foreground">
                        生效配置文件（config.json）
                      </div>
                      <div
                        className="mt-1 truncate font-mono text-xs font-medium"
                        title={shellStatus?.active_config_path}
                      >
                        {shellStatus?.active_config_path ?? "加载中..."}
                      </div>
                    </div>
                    <div className="rounded-md border bg-background/60 p-3 sm:col-span-2">
                      <div className="text-xs text-muted-foreground">
                        系统默认工作目录
                      </div>
                      <div
                        className="mt-1 truncate font-mono text-xs font-medium"
                        title={shellStatus?.default_workspace_dir}
                      >
                        {shellStatus?.default_workspace_dir ?? "加载中..."}
                      </div>
                    </div>
                  </CardContent>
                </Card>

                {/* 工作区全局配置编辑 */}
                <Card>
                  <form onSubmit={(e) => void handleSaveConfig(e)}>
                    <CardHeader>
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <FolderCog className="h-4 w-4 text-muted-foreground" />
                          <CardTitle>工作区全局配置（config.json）</CardTitle>
                        </div>
                        {hasUnsavedChanges && (
                          <Badge variant="warning">存在未保存修改</Badge>
                        )}
                      </div>
                      <CardDescription>
                        配置项通过排他临时文件与原子重命名持久化至工作区根目录下的{" "}
                        <code className="font-mono text-xs">config.json</code>。
                      </CardDescription>
                    </CardHeader>

                    <CardContent className="space-y-5">
                      <div className="space-y-2">
                        <div className="flex items-center justify-between gap-2">
                          <label
                            htmlFor="workspace-dir-input"
                            className="text-sm font-medium"
                          >
                            工作目录路径（workspace_dir）
                          </label>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            disabled={isLoading || !draftConfig}
                            onClick={() => void handleUseDefaultWorkspace()}
                          >
                            恢复默认目录
                          </Button>
                        </div>
                        <div className="flex flex-col gap-2 sm:flex-row">
                          <Input
                            id="workspace-dir-input"
                            className={cn(
                              "font-mono text-xs",
                              workspaceValidationError &&
                                "border-destructive focus-visible:ring-destructive",
                            )}
                            placeholder="例如 D:\MemoTrace\workspace"
                            value={draftConfig?.workspace_dir ?? ""}
                            disabled={isLoading || !draftConfig}
                            onChange={(e) => {
                              if (!draftConfig) {
                                return;
                              }
                              setSaveFeedback(null);
                              setDraftConfig({
                                ...draftConfig,
                                workspace_dir: e.target.value,
                              });
                            }}
                          />
                          <Button
                            type="button"
                            variant="outline"
                            className="shrink-0"
                            disabled={isLoading || !draftConfig}
                            onClick={() => void handlePickWorkspaceDir()}
                          >
                            <FolderOpen className="h-3.5 w-3.5" />
                            <span>选择目录</span>
                          </Button>
                        </div>
                        {workspaceValidationError ? (
                          <p className="text-xs text-destructive">
                            {workspaceValidationError}
                          </p>
                        ) : (
                          <p className="text-xs text-muted-foreground">
                            严禁设为微信原始目录（<code className="font-mono">xwechat_files</code>{" "}
                            或 <code className="font-mono">db_storage</code>），确保源数据全程只读。
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-2">
                        <div className="text-sm font-medium">
                          外观主题（theme）
                        </div>
                        <div className="grid grid-cols-3 gap-2">
                          {THEME_OPTIONS.map((option) => {
                            const Icon = option.icon;
                            const selected = activeTheme === option.value;
                            return (
                              <button
                                key={option.value}
                                type="button"
                                disabled={isLoading || !draftConfig}
                                onClick={() => void handleSelectTheme(option.value)}
                                className={cn(
                                  "flex cursor-pointer items-center justify-center gap-2 rounded-md border px-3 py-2 text-xs transition-colors disabled:cursor-not-allowed disabled:opacity-50",
                                  selected
                                    ? "border-primary bg-accent font-medium text-accent-foreground"
                                    : "bg-background text-muted-foreground hover:bg-accent/50 hover:text-foreground",
                                )}
                              >
                                <Icon className="h-3.5 w-3.5" />
                                <span>{option.label}</span>
                              </button>
                            );
                          })}
                        </div>
                      </div>

                      <Separator />

                      <div className="space-y-2">
                        <label
                          htmlFor="proxy-url-input"
                          className="text-sm font-medium"
                        >
                          网络代理地址（proxy_url，可选）
                        </label>
                        <Input
                          id="proxy-url-input"
                          className={cn(
                            "font-mono text-xs",
                            proxyValidationError &&
                              "border-destructive focus-visible:ring-destructive",
                          )}
                          placeholder="留空表示直连，例如 http://127.0.0.1:7897"
                          value={proxyInput}
                          disabled={isLoading || !draftConfig}
                          onChange={(e) => {
                            setSaveFeedback(null);
                            setProxyInput(e.target.value);
                          }}
                        />
                        {proxyValidationError ? (
                          <p className="text-xs text-destructive">
                            {proxyValidationError}
                          </p>
                        ) : (
                          <p className="text-xs text-muted-foreground">
                            仅在未来 M4 宿主更新检查启用时使用；底层{" "}
                            <code className="font-mono">crates/core-*</code>{" "}
                            保持绝对零联网。
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-2">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <label
                            htmlFor="ffmpeg-path-input"
                            className="text-sm font-medium"
                          >
                            本机 ffmpeg 可执行路径（ffmpeg_path，可选）
                          </label>
                          <Badge variant={ffmpegSourceBadge.variant}>
                            {ffmpegSourceBadge.label}
                          </Badge>
                        </div>
                        <Input
                          id="ffmpeg-path-input"
                          className={cn(
                            "font-mono text-xs",
                            ffmpegValidationError &&
                              "border-destructive focus-visible:ring-destructive",
                          )}
                          placeholder="留空时自动启用内置 LGPL sidecar（若未内置则 WxAM 降级缩略图），例如 C:\Tools\ffmpeg\bin\ffmpeg.exe"
                          value={ffmpegInput}
                          disabled={isLoading || !draftConfig}
                          onChange={(e) => {
                            setSaveFeedback(null);
                            setFfmpegInput(e.target.value);
                          }}
                        />
                        {ffmpegValidationError ? (
                          <p className="text-xs text-destructive">
                            {ffmpegValidationError}
                          </p>
                        ) : (
                          <p className="text-xs text-muted-foreground">
                            正式安装包已内置裁剪版 LGPL{" "}
                            <code className="font-mono">ffmpeg</code>{" "}
                            sidecar，留空即可自动启用；仅在需覆盖内置版本或源码开发调试时手填本机绝对路径（禁止落入微信源目录）。
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-3">
                        <div className="flex items-center justify-between gap-4">
                          <div className="space-y-0.5">
                            <div className="text-sm font-medium">
                              更新检查开关（update_check_enabled）
                            </div>
                            <div className="text-xs text-muted-foreground">
                              默认关闭。开启并保存后，桌面端启动时将通过 minisign
                              验签通道静默检查更新（绝不跳过验签，不自动覆盖安装）。
                            </div>
                          </div>
                          <Switch
                            aria-label="更新检查开关"
                            checked={draftConfig?.update_check_enabled ?? false}
                            disabled={isLoading || !draftConfig}
                            onCheckedChange={(checked) => {
                              if (!draftConfig) {
                                return;
                              }
                              setSaveFeedback(null);
                              setDraftConfig({
                                ...draftConfig,
                                update_check_enabled: checked,
                              });
                            }}
                          />
                        </div>

                        <UpdaterSection
                          runtimeMode={runtimeMode}
                          refreshNonce={workspaceRefreshNonce}
                          initialCheckResult={updateCheckResult}
                          onCheckResultChange={setUpdateCheckResult}
                        />
                      </div>

                      {saveFeedback && (
                        <div
                          className={cn(
                            "flex items-start gap-2.5 rounded-md border px-3.5 py-2.5 text-xs",
                            saveFeedback.type === "success"
                              ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                              : "border-destructive/30 bg-destructive/10 text-destructive",
                          )}
                        >
                          {saveFeedback.type === "success" ? (
                            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
                          ) : (
                            <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                          )}
                          <span>{saveFeedback.message}</span>
                        </div>
                      )}
                    </CardContent>

                    <CardFooter className="justify-between border-t pt-4">
                      <div className="text-xs text-muted-foreground">
                        配置模式版本：v{draftConfig?.schema_version ?? 1}
                      </div>
                      <div className="flex items-center gap-2">
                        <Button
                          type="button"
                          variant="outline"
                          disabled={!hasUnsavedChanges || isSaving}
                          onClick={handleResetDraft}
                        >
                          <RotateCcw className="h-3.5 w-3.5" />
                          <span>还原更改</span>
                        </Button>
                        <Button
                          type="submit"
                          disabled={
                            isLoading ||
                            isSaving ||
                            !draftConfig ||
                            Boolean(workspaceValidationError) ||
                            Boolean(proxyValidationError) ||
                            Boolean(ffmpegValidationError)
                          }
                        >
                          <Save className="h-3.5 w-3.5" />
                          <span>
                            {isSaving ? "正在保存..." : "保存 config.json"}
                          </span>
                        </Button>
                      </div>
                    </CardFooter>
                  </form>
                </Card>
              </div>
            )}

            {activeNav === "wizard" && (
              <SetupWizardPanel
                activeAccountId={
                  savedConfig?.active_account_id ??
                  draftConfig?.active_account_id ??
                  null
                }
                onAccountActivated={handleAccountActivated}
              />
            )}

            {activeNav === "search" && (
              <FtsSearchWorkspace
                key={workspaceRefreshNonce}
                activeAccountId={
                  savedConfig?.active_account_id ??
                  draftConfig?.active_account_id ??
                  null
                }
                onNavigateToWizard={() => setActiveNav("wizard")}
                onJumpToMessage={(target) => {
                  const nonce = ++jumpNonceRef.current;
                  setPendingJumpTarget({
                    ...target,
                    nonce,
                  });
                  setActiveNav("chat");
                }}
              />
            )}

            {activeNav === "sync" && (
              <SyncManagerWorkspace
                activeAccountId={
                  savedConfig?.active_account_id ??
                  draftConfig?.active_account_id ??
                  null
                }
                onNavigateToWizard={() => setActiveNav("wizard")}
                onNavigateToSearch={() => setActiveNav("search")}
                onNavigateToChat={() => setActiveNav("chat")}
                onSyncCompleted={() =>
                  setWorkspaceRefreshNonce((prev) => prev + 1)
                }
              />
            )}

            {activeNav === "export" && (
              <ExportWorkspace
                activeAccountId={
                  savedConfig?.active_account_id ??
                  draftConfig?.active_account_id ??
                  null
                }
                defaultTheme={activeTheme}
                refreshNonce={workspaceRefreshNonce}
                onNavigateToWizard={() => setActiveNav("wizard")}
              />
            )}

            {activeNav === "capabilities" && (
              <div className="space-y-5">
                <Card>
                  <CardHeader>
                    <div className="flex items-center justify-between gap-4">
                      <div>
                        <CardTitle>M0 核心底座模块就绪状态</CardTitle>
                        <CardDescription>
                          通过{" "}
                          <code className="font-mono text-xs">
                            get_app_shell_status
                          </code>{" "}
                          读取当前桌面宿主链接的 5 个 Rust 核心 crate 状态。
                        </CardDescription>
                      </div>
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={isLoading || isRefreshingStatus}
                        onClick={() => void refreshShellStatus()}
                      >
                        <RefreshCw
                          className={cn(
                            "h-3.5 w-3.5",
                            isRefreshingStatus && "animate-spin",
                          )}
                        />
                        <span>刷新状态</span>
                      </Button>
                    </div>
                  </CardHeader>
                  <CardContent className="space-y-2.5">
                    {(shellStatus?.core_capabilities ?? []).map((cap) => (
                      <div
                        key={cap.module}
                        className="flex flex-col justify-between gap-2 rounded-md border bg-background/60 px-4 py-3 sm:flex-row sm:items-center"
                      >
                        <div className="space-y-0.5">
                          <div className="font-mono text-sm font-medium">
                            {cap.module}
                          </div>
                          <div className="text-xs text-muted-foreground">
                            {cap.detail}
                          </div>
                        </div>
                        <Badge
                          variant={getCapabilityBadgeVariant(cap.status)}
                          className="w-fit shrink-0 font-mono uppercase"
                        >
                          {cap.status}
                        </Badge>
                      </div>
                    ))}
                  </CardContent>
                </Card>

                <Card>
                  <CardHeader className="pb-3">
                    <CardTitle>架构红线与隔离边界</CardTitle>
                  </CardHeader>
                  <CardContent className="grid gap-2 text-xs text-muted-foreground sm:grid-cols-3">
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="font-medium text-foreground">
                        核心层零联网
                      </div>
                      <p className="mt-1">
                        <code className="font-mono">crates/core-*</code>{" "}
                        不引入任何 HTTP/TLS 网络依赖，全部数据解析在本地完成。
                      </p>
                    </div>
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="font-medium text-foreground">
                        源目录严格只读
                      </div>
                      <p className="mt-1">
                        绝不修改或加锁微信{" "}
                        <code className="font-mono">xwechat_files</code>{" "}
                        原目录，副本写入隔离工作区。
                      </p>
                    </div>
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="font-medium text-foreground">
                        最小只读进程权限
                      </div>
                      <p className="mt-1">
                        内存扫描仅申请{" "}
                        <code className="font-mono">0x0410</code>
                        ，严禁远程注入或调试器权限。
                      </p>
                    </div>
                  </CardContent>
                </Card>
              </div>
            )}

            {currentPlannedItem && (
              <Card>
                <CardHeader>
                  <div className="flex items-center justify-between gap-3">
                    <div className="flex items-center gap-2.5">
                      <currentPlannedItem.icon className="h-5 w-5 text-muted-foreground" />
                      <div>
                        <CardTitle>{currentPlannedItem.label}</CardTitle>
                        <CardDescription className="mt-1">
                          对应 OpenSpec 切片：
                          <code className="ml-1 font-mono text-xs">
                            {currentPlannedItem.slice}
                          </code>
                        </CardDescription>
                      </div>
                    </div>
                    <Badge variant="secondary">
                      {currentPlannedItem.stage}
                    </Badge>
                  </div>
                </CardHeader>
                <CardContent className="space-y-4">
                  <p className="text-sm text-foreground/90">
                    {currentPlannedItem.placeholderSummary}
                  </p>
                  <div className="rounded-md border bg-background/60 p-3.5">
                    <div className="text-xs font-medium text-foreground">
                      规划范围与约束
                    </div>
                    <ul className="mt-2 list-disc space-y-1.5 pl-4 text-xs text-muted-foreground">
                      {currentPlannedItem.placeholderScope?.map((line) => (
                        <li key={line}>{line}</li>
                      ))}
                    </ul>
                  </div>
                </CardContent>
                <CardFooter className="justify-between border-t pt-4">
                  <span className="text-xs text-muted-foreground">
                    当前版本仅完成{" "}
                    <code className="font-mono">init-tauri-shell</code>{" "}
                    桌面壳层骨架，此业务模块按切片路线图后续接入。
                  </span>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setActiveNav("overview")}
                  >
                    返回工作区设置
                  </Button>
                </CardFooter>
              </Card>
            )}
            </div>
          </main>
        )}
      </div>
    </div>
  );
}
