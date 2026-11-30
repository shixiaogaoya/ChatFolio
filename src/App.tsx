import {
  AlertCircle,
  Archive,
  CheckCircle2,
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

type NavId = "wizard" | "chat" | "search" | "sync" | "export" | "overview";

interface NavItem {
  id: NavId;
  label: string;
  icon: ComponentType<{ className?: string }>;
}

const PRIMARY_NAV: NavItem[] = [
  {
    id: "wizard",
    label: "引导与账号",
    icon: KeyRound,
  },
  {
    id: "chat",
    label: "聊天浏览",
    icon: MessageSquare,
  },
  {
    id: "search",
    label: "全文检索",
    icon: Search,
  },
  {
    id: "sync",
    label: "增量同步",
    icon: RefreshCw,
  },
  {
    id: "export",
    label: "离线导出",
    icon: Archive,
  },
  {
    id: "overview",
    label: "设置",
    icon: Settings2,
  },
];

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

export default function App() {
  const desktopHost = isDesktopHost();
  const [activeNav, setActiveNav] = useState<NavId>("wizard");
  const initialNavResolvedRef = useRef<boolean>(false);
  const userPickedNavRef = useRef<boolean>(false);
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

      if (!initialNavResolvedRef.current) {
        initialNavResolvedRef.current = true;
        if (!userPickedNavRef.current) {
          setActiveNav(config.active_account_id ? "chat" : "wizard");
        }
      }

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
      return { variant: "success" as const, label: "内置可用" };
    }
    return {
      variant: "secondary" as const,
      label: "未检测到",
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
        message: "设置已保存",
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
                微信聊天记录本地备份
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
            {PRIMARY_NAV.map((item) => {
              const Icon = item.icon;
              const isActive = activeNav === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => {
                    userPickedNavRef.current = true;
                    setActiveNav(item.id);
                  }}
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
        </nav>

        <Separator />

        <div className="p-3 text-xs text-muted-foreground">
          <div className="flex items-center gap-1.5 font-medium text-foreground">
            <ShieldCheck className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-400" />
            <span>核心层零联网 · 源目录只读</span>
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
                "MemoTrace"}
            </h1>
            {!desktopHost && (
              <Badge variant="warning">浏览器演示模式</Badge>
            )}
            {updateCheckResult?.status === "available" &&
              updateCheckResult.available_version && (
                <button
                  type="button"
                  onClick={() => {
                    userPickedNavRef.current = true;
                    setActiveNav("overview");
                  }}
                  className="cursor-pointer"
                  title="前往设置查看更新"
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
              <div className="flex items-center gap-2.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-800 dark:text-amber-200">
                <AlertCircle className="h-4 w-4 shrink-0" />
                <span>
                  当前处于浏览器演示模式，仅展示本地演示数据；实际解密与设置保存需在桌面端运行。
                </span>
              </div>
            )}

            {loadError && (
              <div className="flex items-start justify-between gap-3 rounded-lg border border-destructive/30 bg-destructive/10 px-4 py-3 text-xs text-destructive">
                <div className="flex items-start gap-2.5">
                  <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
                  <div>
                    <div className="font-medium">数据加载失败</div>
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
                {/* 工作区概览 */}
                <Card>
                  <CardHeader className="pb-3">
                    <div className="flex items-center justify-between gap-4">
                      <div>
                        <div className="flex flex-wrap items-center gap-2">
                          <CardTitle>工作区概览</CardTitle>
                          {runtimeMode === "portable" ? (
                            <Badge variant="warning">便携版</Badge>
                          ) : (
                            <Badge variant="outline">安装版</Badge>
                          )}
                        </div>
                        <CardDescription>
                          所有解密数据、缓存与检索索引统一保存在独立工作目录，不修改微信原数据。
                        </CardDescription>
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        <Button
                          size="sm"
                          onClick={() => setActiveNav("wizard")}
                        >
                          <KeyRound className="h-3.5 w-3.5" />
                          <span>引导与账号</span>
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
                  <CardContent>
                    <div className="rounded-md border bg-background/60 p-3">
                      <div className="text-xs text-muted-foreground">
                        当前激活账号
                      </div>
                      <div className="mt-1 font-mono text-xs font-medium">
                        {draftConfig?.active_account_id ??
                          "未选择（请前往引导与账号初始化）"}
                      </div>
                    </div>
                  </CardContent>
                </Card>

                {/* 设置表单 */}
                <Card>
                  <form onSubmit={(e) => void handleSaveConfig(e)}>
                    <CardHeader>
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <FolderCog className="h-4 w-4 text-muted-foreground" />
                          <CardTitle>设置</CardTitle>
                        </div>
                        {hasUnsavedChanges && (
                          <Badge variant="warning">存在未保存修改</Badge>
                        )}
                      </div>
                    </CardHeader>

                    <CardContent className="space-y-5">
                      <div className="space-y-2">
                        <div className="flex items-center justify-between gap-2">
                          <label
                            htmlFor="workspace-dir-input"
                            className="text-sm font-medium"
                          >
                            工作目录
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
                            请使用独立目录，不可设为微信原始数据目录（xwechat_files）。
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-2">
                        <div className="text-sm font-medium">外观主题</div>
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
                          网络代理（可选，仅用于检查更新）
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
                        {proxyValidationError && (
                          <p className="text-xs text-destructive">
                            {proxyValidationError}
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
                            FFmpeg 路径（可选，留空使用内置）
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
                          placeholder="留空使用软件内置版本，例如 C:\Tools\ffmpeg\bin\ffmpeg.exe"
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
                            用于解码微信高压缩动图，默认使用随包内置版本，通常无需填写。
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-3">
                        <div className="flex items-center justify-between gap-4">
                          <div className="space-y-0.5">
                            <div className="text-sm font-medium">
                              自动检查更新
                            </div>
                            <div className="text-xs text-muted-foreground">
                              默认关闭；开启后在启动时静默检查新版本，需要确认后才安装。
                            </div>
                          </div>
                          <Switch
                            aria-label="自动检查更新"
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

                    <CardFooter className="justify-end border-t pt-4">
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
                          <span>{isSaving ? "保存中..." : "保存设置"}</span>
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
            </div>
          </main>
        )}
      </div>
    </div>
  );
}
