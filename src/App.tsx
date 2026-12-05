import {
  AlertCircle,
  Archive,
  BarChart3,
  CheckCircle2,
  ChevronRight,
  FolderCog,
  FolderOpen,
  KeyRound,
  Loader2,
  MessageSquare,
  Moon,
  Palette,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Settings2,
  Sparkles,
  Sun,
  UserRound,
} from "lucide-react";
import type { ComponentType } from "react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import chatfolioLogo from "@/assets/chatfolio-logo.png";
import { SetupWizardPanel } from "@/components/SetupWizardPanel";
import { AiAnalysisWorkspace } from "@/components/ai/AiAnalysisWorkspace";
import {
  type AppearanceSettings,
  THEME_PRESET_OPTIONS,
  ThemeSettingsDrawer,
} from "@/components/ThemeSettingsDrawer";
import { ExportWorkspace } from "@/components/export/ExportWorkspace";
import { ChatStatsWorkspace } from "@/components/analytics/ChatStatsWorkspace";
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
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  type AppShellStatus,
  BlobUrlPool,
  checkForUpdates,
  discoverSetupAccounts,
  formatIpcError,
  type GlobalConfig,
  getAccountSelfAvatar,
  getAppShellStatus,
  getDefaultWorkspaceDir,
  isDesktopHost,
  isTauriRuntime,
  loadGlobalConfig,
  normalizeGlobalConfigAppearance,
  onLiveSyncStatus,
  pickDirectory,
  resolveRuntimeMode,
  resolveShellFfmpegSource,
  saveGlobalConfig,
  type SetupAccountItem,
  syncWindowTheme,
  type ThemePreference,
  type UpdateCheckResultDto,
  validateFfmpegPathInput,
  validateProxyUrlInput,
  validateWorkspaceDirInput,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

type NavId = "wizard" | "chat" | "search" | "stats" | "sync" | "export" | "ai" | "overview";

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
    id: "stats",
    label: "数据洞察",
    icon: BarChart3,
  },
  {
    id: "sync",
    label: "同步管理",
    icon: RefreshCw,
  },
  {
    id: "export",
    label: "离线导出",
    icon: Archive,
  },
  {
    id: "ai",
    label: "AI 对话分析",
    icon: Sparkles,
  },
  {
    id: "overview",
    label: "设置",
    icon: Settings2,
  },
];

const NAV_BUSY_LABELS: Partial<Record<NavId, string>> = {
  wizard: "后台处理中...",
  search: "后台索引中...",
  stats: "后台统计中...",
  sync: "后台同步中...",
  export: "后台导出中...",
  ai: "后台分析中...",
};

const SIDEBAR_NAV: NavItem[] = PRIMARY_NAV.filter(
  (item) => item.id !== "wizard" && item.id !== "overview",
);

const DEFAULT_APPEARANCE: AppearanceSettings = {
  theme: "light",
  theme_preset: "warm",
  font_family: "auto",
  ui_radius: "auto",
  ui_density: "default",
};

const THEME_MODE_LABELS: Record<ThemePreference, string> = {
  system: "跟随系统",
  light: "浅色",
  dark: "深色",
};

function applyAppearanceToDom(
  appearance: AppearanceSettings,
  prefersDark: boolean,
): boolean {
  const shouldUseDark =
    appearance.theme === "dark" ||
    (appearance.theme === "system" && prefersDark);
  const root = document.documentElement;
  root.classList.toggle("dark", shouldUseDark);
  root.dataset.themePreset = appearance.theme_preset;
  root.dataset.font = appearance.font_family;
  root.dataset.radius = appearance.ui_radius;
  root.dataset.density = appearance.ui_density;
  return shouldUseDark;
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
  const appA = normalizeGlobalConfigAppearance(a);
  const appB = normalizeGlobalConfigAppearance(b);
  return (
    a.schema_version === b.schema_version &&
    a.workspace_dir.trim() === b.workspace_dir.trim() &&
    a.active_account_id === b.active_account_id &&
    a.update_check_enabled === b.update_check_enabled &&
    (a.live_sync_enabled ?? true) === (b.live_sync_enabled ?? true) &&
    (a.proxy_url ?? "") === (b.proxy_url ?? "") &&
    (a.ffmpeg_path ?? "") === (b.ffmpeg_path ?? "") &&
    appA.theme === appB.theme &&
    appA.theme_preset === appB.theme_preset &&
    appA.font_family === appB.font_family &&
    appA.ui_radius === appB.ui_radius &&
    appA.ui_density === appB.ui_density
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
  const [mountedTabs, setMountedTabs] = useState<Partial<Record<NavId, boolean>>>({});
  const [busyTabs, setBusyTabs] = useState<Partial<Record<NavId, boolean>>>({});
  const nonChatMainRef = useRef<HTMLElement | null>(null);
  const nonChatScrollMapRef = useRef<Partial<Record<NavId, number>>>({});
  const activeNavRef = useRef<NavId>(activeNav);
  activeNavRef.current = activeNav;

  const setTabBusy = useCallback((tab: NavId, busy: boolean) => {
    setBusyTabs((prev) => {
      if (Boolean(prev[tab]) === busy) {
        return prev;
      }
      if (!busy) {
        const next = { ...prev };
        delete next[tab];
        return next;
      }
      return { ...prev, [tab]: true };
    });
  }, []);

  const handleWizardBusyChange = useCallback(
    (busy: boolean) => setTabBusy("wizard", busy),
    [setTabBusy],
  );
  const handleSearchBusyChange = useCallback(
    (busy: boolean) => setTabBusy("search", busy),
    [setTabBusy],
  );
  const handleStatsBusyChange = useCallback(
    (busy: boolean) => setTabBusy("stats", busy),
    [setTabBusy],
  );
  const handleSyncBusyChange = useCallback(
    (busy: boolean) => setTabBusy("sync", busy),
    [setTabBusy],
  );
  const handleExportBusyChange = useCallback(
    (busy: boolean) => setTabBusy("export", busy),
    [setTabBusy],
  );
  const handleAiBusyChange = useCallback(
    (busy: boolean) => setTabBusy("ai", busy),
    [setTabBusy],
  );

  const selectNav = useCallback(
    (nextNav: NavId, markUserPicked = true) => {
      if (markUserPicked) {
        userPickedNavRef.current = true;
      }
      const prevNav = activeNavRef.current;
      if (prevNav !== nextNav && prevNav !== "chat" && nonChatMainRef.current) {
        nonChatScrollMapRef.current[prevNav] = nonChatMainRef.current.scrollTop;
      }
      setActiveNav(nextNav);
    },
    [],
  );
  const [updateCheckResult, setUpdateCheckResult] =
    useState<UpdateCheckResultDto | null>(null);
  const [themeDrawerOpen, setThemeDrawerOpen] = useState<boolean>(false);
  const [accountMenuOpen, setAccountMenuOpen] = useState<boolean>(false);
  const [resolvedDark, setResolvedDark] = useState<boolean>(false);
  const [activeAccountProfile, setActiveAccountProfile] =
    useState<SetupAccountItem | null>(null);
  const [activeAccountAvatarUrl, setActiveAccountAvatarUrl] = useState<
    string | null
  >(null);
  const accountAvatarPoolRef = useRef<BlobUrlPool | null>(null);
  const accountMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    accountAvatarPoolRef.current = new BlobUrlPool(8);
    return () => {
      accountAvatarPoolRef.current?.clear();
      accountAvatarPoolRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (!accountMenuOpen) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (
        accountMenuRef.current &&
        !accountMenuRef.current.contains(event.target as Node)
      ) {
        setAccountMenuOpen(false);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setAccountMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [accountMenuOpen]);

  useEffect(() => {
    setMountedTabs((prev) => (prev[activeNav] ? prev : { ...prev, [activeNav]: true }));
  }, [activeNav]);

  useLayoutEffect(() => {
    if (activeNav !== "chat" && nonChatMainRef.current) {
      nonChatMainRef.current.scrollTop = nonChatScrollMapRef.current[activeNav] ?? 0;
    }
  }, [activeNav]);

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
          selectNav(config.active_account_id ? "chat" : "wizard", false);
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

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void onLiveSyncStatus((status) => {
      if (!active) {
        return;
      }
      setSavedConfig((prev) =>
        prev && (prev.live_sync_enabled ?? true) !== status.enabled
          ? { ...prev, live_sync_enabled: status.enabled }
          : prev,
      );
      setDraftConfig((prev) =>
        prev && (prev.live_sync_enabled ?? true) !== status.enabled
          ? { ...prev, live_sync_enabled: status.enabled }
          : prev,
      );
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

  const activeAccountId =
    savedConfig?.active_account_id ?? draftConfig?.active_account_id ?? null;

  useEffect(() => {
    let cancelled = false;
    if (!activeAccountId) {
      setActiveAccountProfile(null);
      setActiveAccountAvatarUrl(null);
      return;
    }

    const pool = accountAvatarPoolRef.current;
    void (async () => {
      try {
        const accounts = await discoverSetupAccounts();
        if (cancelled) {
          return;
        }
        const matched =
          accounts.find((item) => item.account_id === activeAccountId) ?? null;
        setActiveAccountProfile(matched);
        if (matched?.has_avatar && pool) {
          const cached = pool.get(activeAccountId);
          if (cached) {
            setActiveAccountAvatarUrl(cached);
            return;
          }
          const avatar = await getAccountSelfAvatar(activeAccountId);
          if (cancelled) {
            return;
          }
          if (avatar.bytes.byteLength > 0) {
            const url = pool.setBytes(
              activeAccountId,
              avatar.bytes,
              avatar.mimeType,
            );
            setActiveAccountAvatarUrl(url);
            return;
          }
        }
        if (!cancelled) {
          setActiveAccountAvatarUrl(null);
        }
      } catch {
        if (!cancelled) {
          setActiveAccountAvatarUrl(null);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [activeAccountId, workspaceRefreshNonce]);

  const appearance: AppearanceSettings = useMemo(() => {
    const src = draftConfig ?? savedConfig;
    return src ? normalizeGlobalConfigAppearance(src) : DEFAULT_APPEARANCE;
  }, [draftConfig, savedConfig]);

  const activeTheme: ThemePreference = appearance.theme;

  useEffect(() => {
    const mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
    const initialDark = applyAppearanceToDom(appearance, mediaQuery.matches);
    setResolvedDark(initialDark);
    void syncWindowTheme({
      theme: appearance.theme,
      theme_preset: appearance.theme_preset,
      resolved_dark: initialDark,
    }).catch(() => {});

    if (appearance.theme !== "system") {
      return;
    }

    const handleChange = (event: MediaQueryListEvent) => {
      const nextDark = applyAppearanceToDom(appearance, event.matches);
      setResolvedDark(nextDark);
      void syncWindowTheme({
        theme: appearance.theme,
        theme_preset: appearance.theme_preset,
        resolved_dark: nextDark,
      }).catch(() => {});
    };
    mediaQuery.addEventListener("change", handleChange);
    return () => {
      mediaQuery.removeEventListener("change", handleChange);
    };
  }, [appearance]);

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

  const handleUpdateAppearance = useCallback(
    async (patch: Partial<AppearanceSettings>) => {
      setSaveFeedback(null);
      setDraftConfig((prev) => (prev ? { ...prev, ...patch } : prev));

      if (!desktopHost) {
        setSavedConfig((prev) => (prev ? { ...prev, ...patch } : prev));
        return;
      }

      const seq = ++themeSaveSeqRef.current;
      try {
        const latestOnDisk = await loadGlobalConfig();
        const persisted = await saveGlobalConfig({
          ...latestOnDisk,
          ...patch,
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
                theme_preset: persisted.theme_preset,
                font_family: persisted.font_family,
                ui_radius: persisted.ui_radius,
                ui_density: persisted.ui_density,
                active_account_id: persisted.active_account_id,
                ffmpeg_path: persisted.ffmpeg_path ?? null,
                live_sync_enabled:
                  persisted.live_sync_enabled ?? prev.live_sync_enabled,
              }
            : persisted,
        );
      } catch (err) {
        if (seq === themeSaveSeqRef.current) {
          setLoadError(`保存外观设置失败：${formatIpcError(err)}`);
        }
      }
    },
    [desktopHost],
  );

  const handleResetAppearance = useCallback(() => {
    void handleUpdateAppearance(DEFAULT_APPEARANCE);
  }, [handleUpdateAppearance]);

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
                live_sync_enabled:
                  latestConfig.live_sync_enabled ?? prev.live_sync_enabled,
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
        "选择 ChatFolio 独立工作目录",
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
    if (source === "system_path") {
      return { variant: "success" as const, label: "系统 PATH 可用" };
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

  const activePresetMeta =
    THEME_PRESET_OPTIONS.find((item) => item.id === appearance.theme_preset) ??
    THEME_PRESET_OPTIONS[0];
  const activeAccountTitle =
    activeAccountProfile?.nick_name?.trim() ||
    activeAccountProfile?.display_name?.trim() ||
    activeAccountId ||
    "未激活账号";

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
      {/* 左侧导航栏（窄窗自动收拢为紧凑图标栏，配置入口沉底至账号菜单） */}
      <aside className="flex w-16 shrink-0 flex-col border-r bg-sidebar md:w-60 lg:w-64">
        <div className="flex h-15 items-center justify-center px-2 md:justify-between md:px-4">
          <div className="flex items-center gap-2.5">
            <img
              src={chatfolioLogo}
              alt="ChatFolio"
              className="h-8 w-8 shrink-0 rounded-lg object-contain"
            />
            <span
              className="hidden text-base font-semibold tracking-tight md:inline"
              style={{ fontFamily: "var(--font-heading)" }}
            >
              ChatFolio
            </span>
          </div>
          <Badge variant="outline" className="hidden font-mono text-[11px] md:inline-flex">
            v{shellStatus?.app_version ?? __APP_VERSION__}
          </Badge>
        </div>

        <Separator />

        <nav className="flex-1 space-y-5 overflow-y-auto px-2 py-4 md:px-3">
          <div className="space-y-1">
            {SIDEBAR_NAV.map((item) => {
              const Icon = item.icon;
              const isActive = activeNav === item.id;
              const isBusy = Boolean(busyTabs[item.id]);
              const busyLabel = NAV_BUSY_LABELS[item.id] ?? "后台运行中...";
              const navTitle = isBusy ? `${item.label}（${busyLabel}）` : item.label;
              return (
                <button
                  key={item.id}
                  type="button"
                  title={navTitle}
                  aria-label={navTitle}
                  onClick={() => selectNav(item.id)}
                  className={cn(
                    "relative flex w-full cursor-pointer items-center justify-center rounded-lg px-2 py-2.5 text-left text-[15px] transition-colors md:justify-between md:px-3 md:py-2.5",
                    isActive
                      ? "bg-accent font-medium text-accent-foreground"
                      : "text-muted-foreground hover:bg-accent/60 hover:text-foreground",
                  )}
                >
                  <span className="flex items-center gap-3 truncate">
                    <Icon className="h-[18px] w-[18px] shrink-0" />
                    <span className="hidden truncate md:inline">{item.label}</span>
                  </span>
                  {isBusy && (
                    <>
                      <span
                        className="absolute right-2 top-2 h-2 w-2 rounded-full bg-primary animate-pulse md:hidden"
                        aria-hidden="true"
                      />
                      <Loader2
                        className="hidden h-3.5 w-3.5 shrink-0 animate-spin text-primary md:block"
                        aria-hidden="true"
                      />
                    </>
                  )}
                </button>
              );
            })}
          </div>
        </nav>

        <Separator />

        {/* 沉底账号与设置上弹菜单（仿 ChatGPT 底部账号菜单排布） */}
        <div ref={accountMenuRef} className="relative p-2 md:p-3">
          {accountMenuOpen && (
            <div
              role="menu"
              aria-label="账号与设置菜单"
              className="absolute bottom-full left-2 z-40 mb-2 w-60 rounded-xl border bg-popover p-1.5 text-popover-foreground shadow-xl md:left-3 md:right-3 md:w-auto"
            >
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  selectNav("wizard");
                  setAccountMenuOpen(false);
                }}
                className="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-accent"
              >
                {activeAccountAvatarUrl ? (
                  <img
                    src={activeAccountAvatarUrl}
                    alt={activeAccountTitle}
                    className="h-8 w-8 shrink-0 rounded-md border object-cover"
                  />
                ) : (
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-primary/12 text-primary">
                    <UserRound className="h-4 w-4" />
                  </div>
                )}
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium text-foreground">
                    {activeAccountTitle}
                  </div>
                  <div className="truncate font-mono text-xs text-muted-foreground">
                    {activeAccountProfile?.alias?.trim() ||
                      activeAccountId ||
                      "选择账号"}
                  </div>
                </div>
                <ChevronRight className="h-4 w-4 shrink-0 text-muted-foreground" />
              </button>

              <Separator className="my-1.5" />

              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  selectNav("wizard");
                  setAccountMenuOpen(false);
                }}
                className={cn(
                  "flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm transition-colors hover:bg-accent",
                  activeNav === "wizard" && "bg-accent/70 font-medium",
                )}
              >
                <KeyRound className="h-4 w-4 shrink-0 text-muted-foreground" />
                <span>引导与账号</span>
              </button>

              <button
                type="button"
                role="menuitem"
                disabled={!draftConfig}
                onClick={() => {
                  setAccountMenuOpen(false);
                  setThemeDrawerOpen(true);
                }}
                className="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm transition-colors hover:bg-accent disabled:opacity-50"
              >
                <Palette className="h-4 w-4 shrink-0 text-muted-foreground" />
                <span>外观设置</span>
              </button>

              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  selectNav("overview");
                  setAccountMenuOpen(false);
                }}
                className={cn(
                  "flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-sm transition-colors hover:bg-accent",
                  activeNav === "overview" && "bg-accent/70 font-medium",
                )}
              >
                <Settings2 className="h-4 w-4 shrink-0 text-muted-foreground" />
                <span>设置</span>
              </button>
            </div>
          )}

          <button
            type="button"
            aria-haspopup="menu"
            aria-expanded={accountMenuOpen}
            aria-label="账号与设置菜单"
            onClick={() => setAccountMenuOpen((prev) => !prev)}
            className={cn(
              "flex w-full cursor-pointer items-center justify-center gap-2.5 rounded-xl border bg-card/85 p-1.5 text-left transition-colors hover:bg-accent/60 md:justify-start md:px-3 md:py-2.5",
              (accountMenuOpen || activeNav === "wizard" || activeNav === "overview") &&
                "border-primary/40 bg-accent/55",
            )}
            title={`${activeAccountTitle} · 账号与设置`}
          >
            {activeAccountAvatarUrl ? (
              <img
                src={activeAccountAvatarUrl}
                alt={activeAccountTitle}
                className="h-8 w-8 shrink-0 rounded-md border object-cover"
              />
            ) : (
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-primary/12 text-primary">
                <UserRound className="h-4 w-4" />
              </div>
            )}
            <div className="hidden min-w-0 flex-1 md:block">
              <div className="truncate text-sm font-medium text-foreground">
                {activeAccountTitle}
              </div>
              <div className="truncate text-xs text-muted-foreground">
                {activeAccountProfile?.alias?.trim() ||
                  activeAccountId ||
                  "点击管理账号与设置"}
              </div>
            </div>
            <ChevronRight
              className={cn(
                "hidden h-4 w-4 shrink-0 text-muted-foreground transition-transform md:block",
                accountMenuOpen && "-rotate-90",
              )}
            />
            {busyTabs.wizard && (
              <Loader2
                className="h-3.5 w-3.5 shrink-0 animate-spin text-primary"
                aria-hidden="true"
              />
            )}
          </button>
        </div>
      </aside>

      {/* 右侧主区 */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* 顶部状态栏 */}
        <header className="flex h-15 shrink-0 items-center justify-between border-b bg-card/50 px-6">
          <div className="flex items-center gap-3">
            <h1 className="text-lg font-semibold">
              {PRIMARY_NAV.find((i) => i.id === activeNav)?.label ??
                "ChatFolio"}
            </h1>
            {!desktopHost && (
              <Badge variant="warning">演示模式</Badge>
            )}
            {updateCheckResult?.status === "available" &&
              updateCheckResult.available_version && (
                <button
                  type="button"
                  onClick={() => selectNav("overview")}
                  className="cursor-pointer"
                  title="前往设置查看更新"
                >
                  <Badge variant="default">
                    发现新版本 v{updateCheckResult.available_version}
                  </Badge>
                </button>
              )}
          </div>

          <div className="flex items-center gap-1">
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-9 w-9 text-muted-foreground hover:text-foreground"
              disabled={!draftConfig}
              onClick={() =>
                void handleUpdateAppearance({
                  theme: resolvedDark ? "light" : "dark",
                })
              }
              title={resolvedDark ? "切换为浅色" : "切换为深色"}
              aria-label={resolvedDark ? "切换为浅色" : "切换为深色"}
            >
              {resolvedDark ? (
                <Sun className="h-[18px] w-[18px]" />
              ) : (
                <Moon className="h-[18px] w-[18px]" />
              )}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-9 w-9 text-muted-foreground hover:text-foreground"
              disabled={!draftConfig}
              onClick={() => setThemeDrawerOpen(true)}
              title={`外观设置（${activePresetMeta.label}）`}
              aria-label="打开外观设置"
            >
              <Palette className="h-[18px] w-[18px]" />
            </Button>
          </div>
        </header>

        {/* 主内容区（全部页面首次访问后常驻并通过 hidden 切换，保障各页面状态与后台任务不因切页中断） */}
        {(mountedTabs.chat || activeNav === "chat") && (
          <main
            className={cn(
              "flex min-w-0 flex-1 overflow-hidden",
              activeNav !== "chat" && "hidden",
            )}
          >
            <ChatViewerWorkspace
              activeAccountId={
                savedConfig?.active_account_id ??
                draftConfig?.active_account_id ??
                null
              }
              isActive={activeNav === "chat"}
              jumpTarget={pendingJumpTarget}
              onJumpTargetConsumed={() => setPendingJumpTarget(null)}
              refreshNonce={workspaceRefreshNonce}
              onNavigateToWizard={() => selectNav("wizard")}
            />
          </main>
        )}
        <main
          ref={nonChatMainRef}
          className={cn(
            "flex-1 overflow-y-auto p-6 lg:p-8",
            activeNav === "chat" && "hidden",
          )}
        >
          <div className="mx-auto max-w-6xl space-y-6">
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

            {(mountedTabs.overview || activeNav === "overview") && (
              <div className={cn("space-y-5", activeNav !== "overview" && "hidden")}>
                {/* 工作区与当前账号 */}
                <Card>
                  <CardHeader className="pb-3">
                    <div className="flex items-center justify-between gap-4">
                      <div className="flex flex-wrap items-center gap-2">
                        <CardTitle>工作区与账号</CardTitle>
                        {runtimeMode === "portable" ? (
                          <Badge variant="warning">便携版</Badge>
                        ) : (
                          <Badge variant="outline">安装版</Badge>
                        )}
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        <Button
                          size="sm"
                          onClick={() => selectNav("wizard")}
                        >
                          <KeyRound className="h-3.5 w-3.5" />
                          <span>切换账号</span>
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
                    <div className="flex items-center gap-3 rounded-md border bg-background/60 p-3">
                      {activeAccountAvatarUrl ? (
                        <img
                          src={activeAccountAvatarUrl}
                          alt={activeAccountTitle}
                          className="h-9 w-9 shrink-0 rounded-md border object-cover"
                        />
                      ) : (
                        <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md bg-primary/12 text-primary">
                          <UserRound className="h-4 w-4" />
                        </div>
                      )}
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-sm font-medium">
                          {activeAccountId ? activeAccountTitle : "未激活账号"}
                        </div>
                        <div className="truncate font-mono text-xs text-muted-foreground">
                          {activeAccountId ?? "请前往引导与账号初始化"}
                        </div>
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
                            placeholder="例如 D:\ChatFolio\workspace"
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
                        {workspaceValidationError && (
                          <p className="text-xs text-destructive">
                            {workspaceValidationError}
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="flex flex-wrap items-center justify-between gap-3">
                        <div className="space-y-0.5">
                          <div className="text-sm font-medium">外观与排版</div>
                          <div className="text-xs text-muted-foreground">
                            {activePresetMeta.label} · {THEME_MODE_LABELS[appearance.theme]} · 字体 {appearance.font_family}
                          </div>
                        </div>
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={isLoading || !draftConfig}
                          onClick={() => setThemeDrawerOpen(true)}
                        >
                          <Palette className="h-3.5 w-3.5" />
                          <span>自定义外观</span>
                        </Button>
                      </div>

                      <Separator />

                      <div className="space-y-2">
                        <label
                          htmlFor="proxy-url-input"
                          className="text-sm font-medium"
                        >
                          网络代理（可选，用于检查更新与远端 AI 接口）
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
                            FFmpeg 路径（可选，留空自动探测内置或系统 PATH）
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
                          placeholder="留空自动探测内置组件或系统 PATH，例如 C:\Tools\ffmpeg\bin\ffmpeg.exe"
                          value={ffmpegInput}
                          disabled={isLoading || !draftConfig}
                          onChange={(e) => {
                            setSaveFeedback(null);
                            setFfmpegInput(e.target.value);
                          }}
                        />
                        {ffmpegValidationError && (
                          <p className="text-xs text-destructive">
                            {ffmpegValidationError}
                          </p>
                        )}
                      </div>

                      <Separator />

                      <div className="space-y-3">
                        <div className="flex items-center justify-between gap-4">
                          <div className="text-sm font-medium">
                            自动检查更新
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

            {(mountedTabs.wizard || activeNav === "wizard") && (
              <div className={cn(activeNav !== "wizard" && "hidden")}>
                <SetupWizardPanel
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  isActive={activeNav === "wizard"}
                  onBusyChange={handleWizardBusyChange}
                  onAccountActivated={handleAccountActivated}
                />
              </div>
            )}

            {(mountedTabs.search || activeNav === "search") && (
              <div className={cn(activeNav !== "search" && "hidden")}>
                <FtsSearchWorkspace
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  refreshNonce={workspaceRefreshNonce}
                  isActive={activeNav === "search"}
                  onBusyChange={handleSearchBusyChange}
                  onNavigateToWizard={() => selectNav("wizard")}
                  onJumpToMessage={(target) => {
                    const nonce = ++jumpNonceRef.current;
                    setPendingJumpTarget({
                      ...target,
                      nonce,
                    });
                    selectNav("chat");
                  }}
                />
              </div>
            )}

            {(mountedTabs.stats || activeNav === "stats") && (
              <div className={cn(activeNav !== "stats" && "hidden")}>
                <ChatStatsWorkspace
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  refreshNonce={workspaceRefreshNonce}
                  isActive={activeNav === "stats"}
                  onBusyChange={handleStatsBusyChange}
                  onNavigateToWizard={() => selectNav("wizard")}
                />
              </div>
            )}

            {(mountedTabs.sync || activeNav === "sync") && (
              <div className={cn(activeNav !== "sync" && "hidden")}>
                <SyncManagerWorkspace
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  isActive={activeNav === "sync"}
                  onBusyChange={handleSyncBusyChange}
                  onNavigateToWizard={() => selectNav("wizard")}
                  onNavigateToSearch={() => selectNav("search")}
                  onNavigateToChat={() => selectNav("chat")}
                  onSyncCompleted={() =>
                    setWorkspaceRefreshNonce((prev) => prev + 1)
                  }
                />
              </div>
            )}

            {(mountedTabs.export || activeNav === "export") && (
              <div className={cn(activeNav !== "export" && "hidden")}>
                <ExportWorkspace
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  defaultTheme={activeTheme}
                  refreshNonce={workspaceRefreshNonce}
                  isActive={activeNav === "export"}
                  onBusyChange={handleExportBusyChange}
                  onNavigateToWizard={() => selectNav("wizard")}
                />
              </div>
            )}

            {(mountedTabs.ai || activeNav === "ai") && (
              <div className={cn(activeNav !== "ai" && "hidden")}>
                <AiAnalysisWorkspace
                  activeAccountId={
                    savedConfig?.active_account_id ??
                    draftConfig?.active_account_id ??
                    null
                  }
                  refreshNonce={workspaceRefreshNonce}
                  isActive={activeNav === "ai"}
                  onBusyChange={handleAiBusyChange}
                  onNavigateToWizard={() => selectNav("wizard")}
                />
              </div>
            )}
          </div>
        </main>
      </div>

      <ThemeSettingsDrawer
        open={themeDrawerOpen}
        value={appearance}
        disabled={isLoading || !draftConfig}
        onChange={(patch) => void handleUpdateAppearance(patch)}
        onReset={handleResetAppearance}
        onClose={() => setThemeDrawerOpen(false)}
      />
    </div>
  );
}
