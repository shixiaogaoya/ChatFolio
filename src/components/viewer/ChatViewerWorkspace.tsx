import {
  AlertCircle,
  AlertTriangle,
  ArrowUpRight,
  BellRing,
  KeyRound,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  ShieldAlert,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { ImageLightbox } from "@/components/viewer/ImageLightbox";
import {
  type DetailModalMode,
  MessageDetailModal,
} from "@/components/viewer/MessageDetailModal";
import { MessageStreamPane } from "@/components/viewer/MessageStreamPane";
import { SessionListPane } from "@/components/viewer/SessionListPane";
import { VideoPlayerModal } from "@/components/viewer/VideoPlayerModal";
import {
  buildVoiceSaveFileName,
  collectSessionLightboxItems,
  findNextVoiceMessage,
  formatSessionTime,
  getMessageLightboxId,
  getViewerMessageKey,
  type ViewerMediaLoader,
  type VoicePlaybackRate,
  type VoicePlaybackState,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  BlobUrlPool,
  getContactAvatar,
  getLiveSyncStatus,
  getSessionMessages,
  getSessionMessagesAround,
  getViewerAccountContext,
  isDesktopHost,
  listViewerSessions,
  type LiveSyncStatusDto,
  type LiveSyncUpdatedEventDto,
  MediaLoadQueue,
  onLiveSyncStatus,
  onLiveSyncUpdated,
  parseAppError,
  readCachedMedia,
  type ResolvedMediaDto,
  resolveViewerImage,
  resolveViewerVoice,
  saveCachedMediaAs,
  setLiveSyncEnabled,
  simulateSyntheticLiveMessage,
  type TimelineCursor,
  type ViewerAccountContextDto,
  type ViewerMessageDto,
  type ViewerSessionDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface ChatJumpTarget {
  sessionId: string;
  timestamp: number;
  localId: number;
  shard: string;
  nonce: number;
}

export interface ChatViewerWorkspaceProps {
  activeAccountId: string | null;
  onNavigateToWizard: () => void;
  onNavigateToSync?: () => void;
  jumpTarget?: ChatJumpTarget | null;
  onJumpTargetConsumed?: () => void;
  refreshNonce?: number;
}

const MESSAGE_PAGE_SIZE = 25;
const LIVE_BUSY_RETRY_DELAY_MS = 150;
const LIVE_BUSY_MAX_RETRIES = 2;
const LIVE_MEDIA_AUTO_RETRY_DELAY_MS = 700;

function sleepMs(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

async function withBusyRetry<T>(
  task: () => Promise<T>,
  isStale: () => boolean,
): Promise<T> {
  let attempt = 0;
  while (true) {
    try {
      return await task();
    } catch (err) {
      const parsed = parseAppError(err);
      if (
        parsed.code === "ACCOUNT_BUSY" &&
        attempt < LIVE_BUSY_MAX_RETRIES &&
        !isStale()
      ) {
        attempt += 1;
        await sleepMs(LIVE_BUSY_RETRY_DELAY_MS);
        if (isStale()) {
          throw err;
        }
        continue;
      }
      throw err;
    }
  }
}

const INITIAL_VOICE_STATE: VoicePlaybackState = {
  activeKey: null,
  activeCacheKey: null,
  loadingKey: null,
  isPlaying: false,
  currentTimeSec: 0,
  durationSec: 0,
  playbackRate: 1,
  autoPlayNext: true,
  savingKey: null,
  saveNotice: null,
  errorKey: null,
  errorMessage: null,
};

export function ChatViewerWorkspace({
  activeAccountId,
  onNavigateToWizard,
  onNavigateToSync,
  jumpTarget = null,
  onJumpTargetConsumed,
  refreshNonce,
}: ChatViewerWorkspaceProps) {
  const desktopHost = isDesktopHost();
  const avatarPool = useMemo(() => new BlobUrlPool(256), []);
  const messageMediaPool = useMemo(() => new BlobUrlPool(160), []);
  const mediaQueue = useMemo(() => new MediaLoadQueue(4), []);
  const missingAvatarsRef = useRef<Set<string>>(new Set());
  const resolvedMediaCacheRef = useRef<Map<string, ResolvedMediaDto>>(
    new Map(),
  );
  const avatarInFlightRef = useRef<Map<string, Promise<string | null>>>(
    new Map(),
  );
  const imageInFlightRef = useRef<
    Map<
      string,
      Promise<{
        url: string | null;
        resolved: ResolvedMediaDto;
        poolKey: string;
      } | null>
    >
  >(new Map());

  const accountGenRef = useRef(0);
  const [accountGeneration, setAccountGeneration] = useState(0);
  const sessionGenRef = useRef(0);
  const voiceReqSeqRef = useRef(0);

  const audioRef = useRef<HTMLAudioElement | null>(null);
  const activeVoiceBlobUrlRef = useRef<string | null>(null);

  const [accountContext, setAccountContext] =
    useState<ViewerAccountContextDto | null>(null);
  const [contextLoading, setContextLoading] = useState(false);
  const [contextError, setContextError] = useState<AppError | null>(null);
  const [busyBannerError, setBusyBannerError] = useState<AppError | null>(null);

  const [sessions, setSessions] = useState<ViewerSessionDto[]>([]);
  const sessionsRef = useRef<ViewerSessionDto[]>(sessions);
  sessionsRef.current = sessions;
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(
    null,
  );
  const selectedSessionIdRef = useRef<string | null>(selectedSessionId);
  selectedSessionIdRef.current = selectedSessionId;
  const [unreadSessionIds, setUnreadSessionIds] = useState<Set<string>>(
    () => new Set(),
  );

  const [liveSyncStatus, setLiveSyncStatus] =
    useState<LiveSyncStatusDto | null>(null);
  const [isTogglingLiveSync, setIsTogglingLiveSync] = useState(false);
  const [isSimulatingLiveMsg, setIsSimulatingLiveMsg] = useState(false);
  const [liveActionNotice, setLiveActionNotice] = useState<string | null>(null);
  const [anchorNewMessageCount, setAnchorNewMessageCount] = useState(0);
  const [liveArrivedKeys, setLiveArrivedKeys] = useState<Set<string>>(
    () => new Set(),
  );
  const liveArrivedKeysRef = useRef<Set<string>>(liveArrivedKeys);
  liveArrivedKeysRef.current = liveArrivedKeys;
  const voiceAutoRetriedKeysRef = useRef<Set<string>>(new Set());
  const liveRefreshInFlightRef = useRef(false);
  const pendingLiveEventRef = useRef<LiveSyncUpdatedEventDto | null>(null);

  const [messages, setMessages] = useState<ViewerMessageDto[]>([]);
  const messagesRef = useRef<ViewerMessageDto[]>(messages);
  messagesRef.current = messages;
  const [hasMore, setHasMore] = useState(false);
  const [hasNewer, setHasNewer] = useState(false);
  const hasNewerRef = useRef(hasNewer);
  hasNewerRef.current = hasNewer;
  const nextCursorRef = useRef<TimelineCursor | null>(null);
  const [isLoadingInitialMessages, setIsLoadingInitialMessages] =
    useState(false);
  const [isLoadingOlderMessages, setIsLoadingOlderMessages] = useState(false);
  const [isLoadingNewerMessages, setIsLoadingNewerMessages] = useState(false);
  const isLoadingNewerLockRef = useRef(false);
  const [messagesError, setMessagesError] = useState<AppError | null>(null);
  const [highlightedAnchor, setHighlightedAnchor] = useState<{
    timestamp: number;
    localId: number;
    shard: string;
    nonce: number;
  } | null>(null);
  const [anchorNotFoundNotice, setAnchorNotFoundNotice] = useState(false);

  const pendingJumpTargetRef = useRef<ChatJumpTarget | null | undefined>(
    jumpTarget,
  );
  pendingJumpTargetRef.current = jumpTarget;
  const consumedJumpNonceRef = useRef<number | null>(null);
  const skipInitialLoadSessionRef = useRef<string | null>(null);
  const prevViewerDepsRef = useRef<{
    sessionId: string | null;
    accountContext: ViewerAccountContextDto | null;
  }>({ sessionId: null, accountContext: null });
  const prevRefreshNonceRef = useRef<number | undefined>(refreshNonce);

  const [voiceState, setVoiceState] =
    useState<VoicePlaybackState>(INITIAL_VOICE_STATE);
  const voiceStateRef = useRef<VoicePlaybackState>(voiceState);
  voiceStateRef.current = voiceState;
  const voicePlaybackRateRef = useRef<VoicePlaybackRate>(
    voiceState.playbackRate,
  );
  voicePlaybackRateRef.current = voiceState.playbackRate;
  const autoPlayNextRef = useRef<boolean>(voiceState.autoPlayNext);
  autoPlayNextRef.current = voiceState.autoPlayNext;
  const resolvedVoiceCacheRef = useRef<Map<string, ResolvedMediaDto>>(
    new Map(),
  );
  const playVoiceMessageRef = useRef<(msg: ViewerMessageDto) => Promise<void>>(
    async () => {},
  );
  const accountContextRef = useRef<ViewerAccountContextDto | null>(null);
  accountContextRef.current = accountContext;

  const [detailModal, setDetailModal] = useState<{
    message: ViewerMessageDto;
    mode: DetailModalMode;
  } | null>(null);
  const [activeLightboxId, setActiveLightboxId] = useState<string | null>(null);
  const [activeVideoMessage, setActiveVideoMessage] =
    useState<ViewerMessageDto | null>(null);

  const lightboxItems = useMemo(
    () => collectSessionLightboxItems(messages),
    [messages],
  );

  const stopAndCleanupVoice = useCallback(() => {
    voiceReqSeqRef.current += 1;
    const audio = audioRef.current;
    if (audio) {
      audio.pause();
      audio.removeAttribute("src");
      audio.load();
    }
    if (activeVoiceBlobUrlRef.current) {
      URL.revokeObjectURL(activeVoiceBlobUrlRef.current);
      activeVoiceBlobUrlRef.current = null;
    }
    setVoiceState((prev) => ({
      ...INITIAL_VOICE_STATE,
      playbackRate: prev.playbackRate,
      autoPlayNext: prev.autoPlayNext,
    }));
  }, []);

  // 初始化单实例 HTMLAudioElement 并在卸载时清理全部资源
  useEffect(() => {
    const audio = new Audio();
    audioRef.current = audio;

    const handleLoadedMetadata = () => {
      const dur = audio.duration;
      if (Number.isFinite(dur) && dur > 0) {
        setVoiceState((prev) => ({
          ...prev,
          durationSec: dur,
        }));
      }
    };
    const handleEnded = () => {
      const endedKey = voiceStateRef.current.activeKey;
      const shouldAutoPlay = autoPlayNextRef.current;
      setVoiceState((prev) => ({
        ...prev,
        isPlaying: false,
        currentTimeSec: 0,
      }));
      if (shouldAutoPlay && endedKey) {
        const nextVoice = findNextVoiceMessage(messagesRef.current, endedKey);
        if (nextVoice) {
          void playVoiceMessageRef.current(nextVoice);
        }
      }
    };
    const handleTimeUpdate = () => {
      setVoiceState((prev) => ({
        ...prev,
        currentTimeSec: audio.currentTime,
        durationSec:
          Number.isFinite(audio.duration) && audio.duration > 0
            ? audio.duration
            : prev.durationSec,
      }));
    };
    const handleError = () => {
      setVoiceState((prev) => ({
        ...prev,
        isPlaying: false,
        loadingKey: null,
        errorKey: prev.activeKey,
        errorMessage: "音频播放失败（WAV 数据异常或当前浏览器不支持）。",
      }));
    };

    audio.addEventListener("loadedmetadata", handleLoadedMetadata);
    audio.addEventListener("durationchange", handleLoadedMetadata);
    audio.addEventListener("ended", handleEnded);
    audio.addEventListener("timeupdate", handleTimeUpdate);
    audio.addEventListener("error", handleError);

    return () => {
      audio.removeEventListener("loadedmetadata", handleLoadedMetadata);
      audio.removeEventListener("durationchange", handleLoadedMetadata);
      audio.removeEventListener("ended", handleEnded);
      audio.removeEventListener("timeupdate", handleTimeUpdate);
      audio.removeEventListener("error", handleError);
      stopAndCleanupVoice();
      audioRef.current = null;
      mediaQueue.bumpGeneration();
      avatarInFlightRef.current.clear();
      imageInFlightRef.current.clear();
      resolvedVoiceCacheRef.current.clear();
      avatarPool.clear();
      messageMediaPool.clear();
    };
  }, [avatarPool, mediaQueue, messageMediaPool, stopAndCleanupVoice]);

  const handleAccountBusy = useCallback((err: AppError) => {
    setBusyBannerError(err);
  }, []);

  const loadContextAndSessions = useCallback(async () => {
    const capturedAccGen = accountGenRef.current;
    setContextLoading(true);
    setContextError(null);
    setBusyBannerError(null);

    if (!activeAccountId) {
      setAccountContext(null);
      setSessions([]);
      setSelectedSessionId(null);
      setMessages([]);
      setContextLoading(false);
      return;
    }

    try {
      const ctx = await getViewerAccountContext();
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      setAccountContext(ctx);
      setSessionsLoading(true);
      const list = await listViewerSessions(null);
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      setSessions(list);
      setSelectedSessionId((prev) => {
        const pendingJump = pendingJumpTargetRef.current;
        if (pendingJump && pendingJump.nonce !== consumedJumpNonceRef.current) {
          return pendingJump.sessionId;
        }
        if (prev && list.some((item) => item.session_id === prev)) {
          return prev;
        }
        const preferredTop = list.find(
          (item) =>
            !item.is_folded &&
            item.session_kind !== "folded_group" &&
            item.session_kind !== "service_account" &&
            item.session_kind !== "subscription_account",
        );
        return (preferredTop ?? list[0])?.session_id ?? null;
      });
    } catch (err) {
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      const parsed = parseAppError(err);
      setContextError(parsed);
      if (parsed.code === "ACCOUNT_BUSY") {
        setBusyBannerError(parsed);
      }
    } finally {
      if (capturedAccGen === accountGenRef.current) {
        setContextLoading(false);
        setSessionsLoading(false);
      }
    }
  }, [activeAccountId]);

  // 账号切换时重置全部缓存、代际、Blob URL 池与音频
  useEffect(() => {
    const nextGen = mediaQueue.bumpGeneration();
    accountGenRef.current = nextGen;
    setAccountGeneration(nextGen);
    sessionGenRef.current += 1;

    avatarInFlightRef.current.clear();
    imageInFlightRef.current.clear();
    avatarPool.clear();
    messageMediaPool.clear();
    missingAvatarsRef.current.clear();
    resolvedMediaCacheRef.current.clear();
    resolvedVoiceCacheRef.current.clear();
    stopAndCleanupVoice();
    setDetailModal(null);
    setActiveLightboxId(null);
    setActiveVideoMessage(null);
    setSelectedSessionId(null);
    setUnreadSessionIds(new Set());
    setAnchorNewMessageCount(0);
    setLiveArrivedKeys(new Set());
    voiceAutoRetriedKeysRef.current.clear();
    pendingLiveEventRef.current = null;
    setLiveActionNotice(null);
    setMessages([]);
    nextCursorRef.current = null;
    setHasMore(false);
    setHasNewer(false);
    setHighlightedAnchor(null);
    setAnchorNotFoundNotice(false);
    skipInitialLoadSessionRef.current = null;

    void loadContextAndSessions();
  }, [
    activeAccountId,
    avatarPool,
    loadContextAndSessions,
    mediaQueue,
    messageMediaPool,
    stopAndCleanupVoice,
  ]);

  // 外部刷新信号（如完成解密或配置保存后）重新同步上下文与会话
  useEffect(() => {
    if (
      refreshNonce === undefined ||
      refreshNonce === prevRefreshNonceRef.current
    ) {
      return;
    }
    prevRefreshNonceRef.current = refreshNonce;
    const nextGen = mediaQueue.bumpGeneration();
    accountGenRef.current = nextGen;
    setAccountGeneration(nextGen);
    sessionGenRef.current += 1;
    avatarInFlightRef.current.clear();
    imageInFlightRef.current.clear();
    avatarPool.clear();
    messageMediaPool.clear();
    missingAvatarsRef.current.clear();
    resolvedMediaCacheRef.current.clear();
    resolvedVoiceCacheRef.current.clear();
    setUnreadSessionIds(new Set());
    setAnchorNewMessageCount(0);
    setLiveArrivedKeys(new Set());
    voiceAutoRetriedKeysRef.current.clear();
    pendingLiveEventRef.current = null;
    setLiveActionNotice(null);
    stopAndCleanupVoice();
    setDetailModal(null);
    setActiveLightboxId(null);
    setActiveVideoMessage(null);
    void loadContextAndSessions();
  }, [
    refreshNonce,
    avatarPool,
    loadContextAndSessions,
    mediaQueue,
    messageMediaPool,
    stopAndCleanupVoice,
  ]);

  const loadLiveSyncStatus = useCallback(async () => {
    const capturedAccGen = accountGenRef.current;
    if (!activeAccountId) {
      setLiveSyncStatus(null);
      return;
    }
    try {
      const status = await getLiveSyncStatus();
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      if (!status.account_id || status.account_id === activeAccountId) {
        setLiveSyncStatus(status);
      }
    } catch {
      // 仅保留顶部现有状态胶囊展示，不打断浏览主流程
    }
  }, [activeAccountId]);

  useEffect(() => {
    void loadLiveSyncStatus();
  }, [loadLiveSyncStatus, refreshNonce]);

  const processLiveSyncUpdated = useCallback(
    async (initialEvent: LiveSyncUpdatedEventDto) => {
      if (!activeAccountId || initialEvent.account_id !== activeAccountId) {
        return;
      }

      if (liveRefreshInFlightRef.current) {
        const prevPending = pendingLiveEventRef.current;
        pendingLiveEventRef.current = prevPending
          ? {
              ...initialEvent,
              changed_dbs: Array.from(
                new Set([
                  ...prevPending.changed_dbs,
                  ...initialEvent.changed_dbs,
                ]),
              ),
              contact_changed:
                prevPending.contact_changed || initialEvent.contact_changed,
              session_changed:
                prevPending.session_changed || initialEvent.session_changed,
              message_changed:
                prevPending.message_changed || initialEvent.message_changed,
            }
          : initialEvent;
        return;
      }

      liveRefreshInFlightRef.current = true;
      let currentEvent: LiveSyncUpdatedEventDto | null = initialEvent;

      try {
        while (currentEvent) {
          const event = currentEvent;
          pendingLiveEventRef.current = null;

          const capturedAccGen = accountGenRef.current;
          const isAccountStale = () => capturedAccGen !== accountGenRef.current;
          if (isAccountStale() || event.account_id !== activeAccountId) {
            break;
          }

          const prevSessionsSnapshot = sessionsRef.current;
          const activeSessionIdBefore = selectedSessionIdRef.current;
          const prevActiveSessionMeta = activeSessionIdBefore
            ? prevSessionsSnapshot.find(
                (item) => item.session_id === activeSessionIdBefore,
              ) ?? null
            : null;

          let nextSessions: ViewerSessionDto[] | null = null;
          try {
            nextSessions = await withBusyRetry(
              () => listViewerSessions(null),
              isAccountStale,
            );
          } catch {
            // 若在 2 次 150ms 退避后仍忙或暂不可读，静默跳过本轮以防闪烁报错
          }

          if (isAccountStale()) {
            break;
          }

          if (nextSessions) {
            const prevMap = new Map(
              prevSessionsSnapshot.map((item) => [item.session_id, item]),
            );
            const activeSessionIdNow = selectedSessionIdRef.current;
            const newlyUnread: string[] = [];

            for (const item of nextSessions) {
              if (item.session_id === activeSessionIdNow) {
                continue;
              }
              const old = prevMap.get(item.session_id);
              const changed = !old
                ? event.session_changed || event.message_changed
                : item.last_timestamp > old.last_timestamp ||
                  item.last_message_preview !== old.last_message_preview;
              if (changed) {
                newlyUnread.push(item.session_id);
              }
            }

            setSessions(nextSessions);
            if (newlyUnread.length > 0) {
              setUnreadSessionIds((prev) => {
                const next = new Set(prev);
                let mutated = false;
                for (const id of newlyUnread) {
                  if (!next.has(id)) {
                    next.add(id);
                    mutated = true;
                  }
                }
                return mutated ? next : prev;
              });
            }
          }

          const currentSessionId = selectedSessionIdRef.current;
          const capturedSessionGen = sessionGenRef.current;
          const isSessionStale = () =>
            capturedAccGen !== accountGenRef.current ||
            capturedSessionGen !== sessionGenRef.current ||
            selectedSessionIdRef.current !== currentSessionId;

          if (
            currentSessionId &&
            (event.message_changed || event.session_changed) &&
            !isSessionStale()
          ) {
            if (hasNewerRef.current) {
              // 历史锚点浏览模式：不强行拼接造成时间线断层，仅统计并累加新消息数供提示胶囊跳转
              const nextActiveSessionMeta = nextSessions?.find(
                (item) => item.session_id === currentSessionId,
              );
              const sessionUpdated = prevActiveSessionMeta
                ? Boolean(
                    nextActiveSessionMeta &&
                      (nextActiveSessionMeta.last_timestamp >
                        prevActiveSessionMeta.last_timestamp ||
                        nextActiveSessionMeta.last_message_preview !==
                          prevActiveSessionMeta.last_message_preview),
                  )
                : Boolean(nextActiveSessionMeta);

              if (sessionUpdated) {
                let delta = 1;
                try {
                  const latestPage = await withBusyRetry(
                    () =>
                      getSessionMessages({
                        session_id: currentSessionId,
                        before: null,
                        limit: 30,
                      }),
                    isSessionStale,
                  );
                  if (!isSessionStale() && prevActiveSessionMeta) {
                    const newerCount = latestPage.messages.filter(
                      (msg) => msg.timestamp > prevActiveSessionMeta.last_timestamp,
                    ).length;
                    if (newerCount > 0) {
                      delta = newerCount;
                    }
                  }
                } catch {
                  // 回退保底 +1
                }
                if (!isSessionStale()) {
                  setAnchorNewMessageCount((prev) => prev + delta);
                }
              }
            } else {
              const currentMessages = messagesRef.current;
              const lastMsg = currentMessages[currentMessages.length - 1];
              if (lastMsg) {
                try {
                  const around = await withBusyRetry(
                    () =>
                      getSessionMessagesAround({
                        session_id: currentSessionId,
                        anchor: {
                          timestamp: lastMsg.timestamp,
                          local_id: lastMsg.local_id,
                          shard: lastMsg.shard,
                        },
                        before: 0,
                        after: 50,
                      }),
                    isSessionStale,
                  );
                  if (!isSessionStale()) {
                    const existingKeys = new Set(
                      messagesRef.current.map(getViewerMessageKey),
                    );
                    const uniqueNewer = around.messages.filter(
                      (item) => !existingKeys.has(getViewerMessageKey(item)),
                    );
                    if (uniqueNewer.length > 0) {
                      setMessages((prev) => {
                        const prevKeys = new Set(prev.map(getViewerMessageKey));
                        const toAppend = uniqueNewer.filter(
                          (item) => !prevKeys.has(getViewerMessageKey(item)),
                        );
                        return toAppend.length > 0
                          ? [...prev, ...toAppend]
                          : prev;
                      });
                      setLiveArrivedKeys((prev) => {
                        const next = new Set(prev);
                        for (const item of uniqueNewer) {
                          next.add(getViewerMessageKey(item));
                        }
                        return next;
                      });
                    }
                    if (around.has_newer) {
                      setHasNewer(true);
                    }
                  }
                } catch {
                  // 退避重试后仍忙碌时静默跳过，等待下一次事件
                }
              } else {
                // 空会话回退首页拉取
                try {
                  const page = await withBusyRetry(
                    () =>
                      getSessionMessages({
                        session_id: currentSessionId,
                        before: null,
                        limit: MESSAGE_PAGE_SIZE,
                      }),
                    isSessionStale,
                  );
                  if (!isSessionStale() && page.messages.length > 0) {
                    const chronological = [...page.messages].reverse();
                    setMessages(chronological);
                    nextCursorRef.current = page.next_cursor;
                    setHasMore(page.has_more);
                    setHasNewer(false);
                    setLiveArrivedKeys((prev) => {
                      const next = new Set(prev);
                      for (const item of chronological) {
                        next.add(getViewerMessageKey(item));
                      }
                      return next;
                    });
                  }
                } catch {
                  // 静默跳过
                }
              }
            }
          }

          currentEvent = pendingLiveEventRef.current;
        }
      } finally {
        liveRefreshInFlightRef.current = false;
      }
    },
    [activeAccountId],
  );

  useEffect(() => {
    let active = true;
    let unlistenStatus: (() => void) | null = null;
    let unlistenUpdated: (() => void) | null = null;

    void onLiveSyncStatus((status) => {
      if (!active) {
        return;
      }
      if (
        activeAccountId &&
        status.account_id &&
        status.account_id !== activeAccountId
      ) {
        return;
      }
      setLiveSyncStatus(status);
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlistenStatus = fn;
      }
    });

    void onLiveSyncUpdated((event) => {
      if (!active) {
        return;
      }
      if (!activeAccountId || event.account_id !== activeAccountId) {
        return;
      }
      void processLiveSyncUpdated(event);
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlistenUpdated = fn;
      }
    });

    return () => {
      active = false;
      unlistenStatus?.();
      unlistenUpdated?.();
    };
  }, [activeAccountId, processLiveSyncUpdated]);

  const loadInitialSessionMessages = useCallback(
    async (sessionId: string) => {
      sessionGenRef.current += 1;
      const capturedAccGen = accountGenRef.current;
      const capturedSessionGen = sessionGenRef.current;
      setIsLoadingInitialMessages(true);
      setMessagesError(null);
      setMessages([]);
      nextCursorRef.current = null;
      setHasMore(false);
      setHasNewer(false);
      setHighlightedAnchor(null);
      setAnchorNotFoundNotice(false);

      try {
        const page = await getSessionMessages({
          session_id: sessionId,
          before: null,
          limit: MESSAGE_PAGE_SIZE,
        });
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        const chronological = [...page.messages].reverse();
        setMessages(chronological);
        nextCursorRef.current = page.next_cursor;
        setHasMore(page.has_more);
      } catch (err) {
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        const parsed = parseAppError(err);
        setMessagesError(parsed);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
      } finally {
        if (
          capturedAccGen === accountGenRef.current &&
          capturedSessionGen === sessionGenRef.current
        ) {
          setIsLoadingInitialMessages(false);
        }
      }
    },
    [],
  );

  const loadSessionMessagesAround = useCallback(
    async (target: ChatJumpTarget) => {
      sessionGenRef.current += 1;
      const capturedAccGen = accountGenRef.current;
      const capturedSessionGen = sessionGenRef.current;
      imageInFlightRef.current.clear();
      messageMediaPool.clear();
      stopAndCleanupVoice();
      setDetailModal(null);
      setActiveLightboxId(null);
      setActiveVideoMessage(null);

      setIsLoadingInitialMessages(true);
      setMessagesError(null);
      setMessages([]);
      nextCursorRef.current = null;
      setHasMore(false);
      setHasNewer(false);
      setAnchorNotFoundNotice(false);

      try {
        const res = await getSessionMessagesAround({
          session_id: target.sessionId,
          anchor: {
            timestamp: target.timestamp,
            local_id: target.localId,
            shard: target.shard,
          },
          before: 20,
          after: 20,
        });
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        setMessages(res.messages);
        nextCursorRef.current = res.older_cursor;
        setHasMore(res.has_older);
        setHasNewer(res.has_newer);
        setAnchorNotFoundNotice(!res.anchor_found);
        setHighlightedAnchor({
          timestamp: target.timestamp,
          localId: target.localId,
          shard: target.shard,
          nonce: target.nonce,
        });
      } catch (err) {
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        const parsed = parseAppError(err);
        setMessagesError(parsed);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
      } finally {
        if (
          capturedAccGen === accountGenRef.current &&
          capturedSessionGen === sessionGenRef.current
        ) {
          setIsLoadingInitialMessages(false);
        }
      }
    },
    [messageMediaPool, stopAndCleanupVoice],
  );

  // 响应检索跳转锚点（声明在会话加载 effect 之前，确保优先拦截重复初始拉取）
  useEffect(() => {
    if (!jumpTarget || !accountContext) {
      return;
    }
    if (jumpTarget.nonce === consumedJumpNonceRef.current) {
      return;
    }
    consumedJumpNonceRef.current = jumpTarget.nonce;

    const willSessionEffectRun =
      selectedSessionId !== jumpTarget.sessionId ||
      prevViewerDepsRef.current.sessionId !== selectedSessionId ||
      prevViewerDepsRef.current.accountContext !== accountContext;
    if (willSessionEffectRun) {
      skipInitialLoadSessionRef.current = jumpTarget.sessionId;
    }
    if (selectedSessionId !== jumpTarget.sessionId) {
      setSelectedSessionId(jumpTarget.sessionId);
    }
    setUnreadSessionIds((prev) => {
      if (!prev.has(jumpTarget.sessionId)) {
        return prev;
      }
      const next = new Set(prev);
      next.delete(jumpTarget.sessionId);
      return next;
    });
    setAnchorNewMessageCount(0);
    void loadSessionMessagesAround(jumpTarget);
    onJumpTargetConsumed?.();
  }, [
    accountContext,
    jumpTarget,
    selectedSessionId,
    loadSessionMessagesAround,
    onJumpTargetConsumed,
  ]);

  // 切换会话时回收旧会话媒体 Blob URL、丢弃过期请求并停止音频播放
  useEffect(() => {
    prevViewerDepsRef.current = {
      sessionId: selectedSessionId,
      accountContext,
    };

    if (
      selectedSessionId &&
      accountContext &&
      skipInitialLoadSessionRef.current === selectedSessionId
    ) {
      skipInitialLoadSessionRef.current = null;
      return;
    }
    if (!selectedSessionId || !accountContext) {
      if (skipInitialLoadSessionRef.current) {
        return;
      }
      sessionGenRef.current += 1;
      imageInFlightRef.current.clear();
      resolvedVoiceCacheRef.current.clear();
      messageMediaPool.clear();
      stopAndCleanupVoice();
      setDetailModal(null);
      setActiveLightboxId(null);
      setActiveVideoMessage(null);
      setMessages([]);
      nextCursorRef.current = null;
      setHasMore(false);
      setHasNewer(false);
      setHighlightedAnchor(null);
      setAnchorNotFoundNotice(false);
      setMessagesError(null);
      return;
    }
    skipInitialLoadSessionRef.current = null;

    sessionGenRef.current += 1;
    imageInFlightRef.current.clear();
    resolvedVoiceCacheRef.current.clear();
    messageMediaPool.clear();
    stopAndCleanupVoice();
    setDetailModal(null);
    setActiveLightboxId(null);
    setActiveVideoMessage(null);
    setAnchorNewMessageCount(0);
    setUnreadSessionIds((prev) => {
      if (!prev.has(selectedSessionId)) {
        return prev;
      }
      const next = new Set(prev);
      next.delete(selectedSessionId);
      return next;
    });

    void loadInitialSessionMessages(selectedSessionId);
  }, [
    selectedSessionId,
    accountContext,
    messageMediaPool,
    stopAndCleanupVoice,
    loadInitialSessionMessages,
  ]);

  const handleLoadOlderMessages = useCallback(async (): Promise<boolean> => {
    if (!selectedSessionId || !hasMore || !nextCursorRef.current) {
      return false;
    }
    const capturedAccGen = accountGenRef.current;
    const capturedSessionGen = sessionGenRef.current;
    setIsLoadingOlderMessages(true);
    setMessagesError(null);

    try {
      const page = await getSessionMessages({
        session_id: selectedSessionId,
        before: nextCursorRef.current,
        limit: MESSAGE_PAGE_SIZE,
      });
      if (
        capturedAccGen !== accountGenRef.current ||
        capturedSessionGen !== sessionGenRef.current
      ) {
        return false;
      }

      const olderChrono = [...page.messages].reverse();
      setMessages((prev) => {
        if (olderChrono.length === 0) {
          return prev;
        }
        const existingKeys = new Set(prev.map(getViewerMessageKey));
        const uniqueOlder = olderChrono.filter(
          (item) => !existingKeys.has(getViewerMessageKey(item)),
        );
        return uniqueOlder.length > 0 ? [...uniqueOlder, ...prev] : prev;
      });
      nextCursorRef.current = page.next_cursor;
      setHasMore(page.has_more);
      return olderChrono.length > 0;
    } catch (err) {
      if (
        capturedAccGen === accountGenRef.current &&
        capturedSessionGen === sessionGenRef.current
      ) {
        const parsed = parseAppError(err);
        setMessagesError(parsed);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
      }
      return false;
    } finally {
      if (
        capturedAccGen === accountGenRef.current &&
        capturedSessionGen === sessionGenRef.current
      ) {
        setIsLoadingOlderMessages(false);
      }
    }
  }, [selectedSessionId, hasMore]);

  const handleLoadNewerMessages = useCallback(async (): Promise<boolean> => {
    if (!selectedSessionId || !hasNewer || isLoadingNewerLockRef.current) {
      return false;
    }
    const lastMsg = messagesRef.current[messagesRef.current.length - 1];
    if (!lastMsg) {
      return false;
    }

    isLoadingNewerLockRef.current = true;
    const capturedAccGen = accountGenRef.current;
    const capturedSessionGen = sessionGenRef.current;
    setIsLoadingNewerMessages(true);
    setMessagesError(null);

    try {
      const page = await getSessionMessagesAround({
        session_id: selectedSessionId,
        anchor: {
          timestamp: lastMsg.timestamp,
          local_id: lastMsg.local_id,
          shard: lastMsg.shard,
        },
        before: 0,
        after: MESSAGE_PAGE_SIZE,
      });
      if (
        capturedAccGen !== accountGenRef.current ||
        capturedSessionGen !== sessionGenRef.current
      ) {
        return false;
      }

      let appendedCount = 0;
      setMessages((prev) => {
        if (page.messages.length === 0) {
          return prev;
        }
        const existingKeys = new Set(prev.map(getViewerMessageKey));
        const uniqueNewer = page.messages.filter(
          (item) => !existingKeys.has(getViewerMessageKey(item)),
        );
        appendedCount = uniqueNewer.length;
        return uniqueNewer.length > 0 ? [...prev, ...uniqueNewer] : prev;
      });
      setHasNewer(page.has_newer);
      return appendedCount > 0;
    } catch (err) {
      if (
        capturedAccGen === accountGenRef.current &&
        capturedSessionGen === sessionGenRef.current
      ) {
        const parsed = parseAppError(err);
        setMessagesError(parsed);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
      }
      return false;
    } finally {
      isLoadingNewerLockRef.current = false;
      if (
        capturedAccGen === accountGenRef.current &&
        capturedSessionGen === sessionGenRef.current
      ) {
        setIsLoadingNewerMessages(false);
      }
    }
  }, [selectedSessionId, hasNewer]);

  const handleRefreshSessions = useCallback(async () => {
    const capturedAccGen = accountGenRef.current;
    setSessionsLoading(true);
    setBusyBannerError(null);
    try {
      const list = await listViewerSessions(null);
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      setSessions(list);
    } catch (err) {
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      const parsed = parseAppError(err);
      if (parsed.code === "ACCOUNT_BUSY") {
        setBusyBannerError(parsed);
      }
    } finally {
      if (capturedAccGen === accountGenRef.current) {
        setSessionsLoading(false);
      }
    }
  }, []);

  const mediaLoader = useMemo<ViewerMediaLoader>(
    () => ({
      loadImageUrl: async ({
        md5,
        localFileStem,
        thumbMd5,
        recordDataId,
        timestamp,
        sessionId,
        kind,
        variant,
        forceRefresh = false,
      }) => {
        const lookupKey = [
          md5 || "",
          localFileStem || "",
          thumbMd5 || "",
          recordDataId || "",
        ].join("|");
        if (!md5 && !localFileStem && !thumbMd5 && !recordDataId) {
          return null;
        }
        const cacheMapKey = `${kind}:${variant}:${lookupKey}`;
        const poolKey = `${kind}:${variant}:${lookupKey}`;
        const cachedResolved = forceRefresh
          ? undefined
          : resolvedMediaCacheRef.current.get(cacheMapKey);
        const existingUrl = forceRefresh ? undefined : messageMediaPool.get(poolKey);
        if (cachedResolved && (existingUrl || !cachedResolved.cache_key)) {
          return {
            url: existingUrl ?? null,
            resolved: cachedResolved,
            poolKey,
          };
        }

        const capturedAccGen = accountGenRef.current;
        const capturedSessionGen = sessionGenRef.current;
        const inFlightKey = `${capturedAccGen}:${capturedSessionGen}:${kind}:${variant}:${lookupKey}`;
        if (!forceRefresh) {
          const pending = imageInFlightRef.current.get(inFlightKey);
          if (pending) {
            return pending;
          }
        }

        const checkSharedStale = () =>
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current;

        const taskPromise = (async () => {
          const outcome = await mediaQueue.enqueue(
            capturedAccGen,
            async () => {
              const resolved =
                (!forceRefresh
                  ? resolvedMediaCacheRef.current.get(cacheMapKey)
                  : undefined) ??
                (await resolveViewerImage({
                  md5,
                  local_file_stem: localFileStem ?? null,
                  thumb_md5: thumbMd5 ?? null,
                  record_data_id: recordDataId ?? null,
                  timestamp: timestamp ?? null,
                  session_id: sessionId,
                  kind,
                  variant,
                }));
              if (checkSharedStale()) {
                return null;
              }
              if (resolved.status !== "not_found" && resolved.cache_key) {
                resolvedMediaCacheRef.current.set(cacheMapKey, resolved);
              } else {
                resolvedMediaCacheRef.current.delete(cacheMapKey);
              }

              if (!resolved.cache_key) {
                return { url: null, resolved, poolKey };
              }
              const pooled = forceRefresh ? undefined : messageMediaPool.get(poolKey);
              if (pooled) {
                return { url: pooled, resolved, poolKey };
              }
              let bytes: ArrayBuffer;
              try {
                bytes = await readCachedMedia(resolved.cache_key);
              } catch (readErr) {
                const parsedReadErr = parseAppError(readErr);
                if (parsedReadErr.code === "MEDIA_NOT_FOUND") {
                  resolvedMediaCacheRef.current.delete(cacheMapKey);
                  return {
                    url: null,
                    resolved: {
                      status: "not_found",
                      cache_key: null,
                      mime_type: null,
                      cache_hit: false,
                      fallback_reason: parsedReadErr.message,
                    } satisfies ResolvedMediaDto,
                    poolKey,
                  };
                }
                throw readErr;
              }
              if (checkSharedStale()) {
                return null;
              }
              const url = messageMediaPool.setBytes(
                poolKey,
                bytes,
                resolved.mime_type || "image/png",
              );
              return { url, resolved, poolKey };
            },
            checkSharedStale,
          );

          if (outcome.stale || !outcome.value) {
            return null;
          }
          return outcome.value;
        })().finally(() => {
          if (imageInFlightRef.current.get(inFlightKey) === taskPromise) {
            imageInFlightRef.current.delete(inFlightKey);
          }
        });

        imageInFlightRef.current.set(inFlightKey, taskPromise);
        return taskPromise;
      },

      loadAvatarUrl: async ({ username }) => {
        const existing = avatarPool.get(username);
        if (existing) {
          return existing;
        }
        if (missingAvatarsRef.current.has(username)) {
          return null;
        }
        const capturedAccGen = accountGenRef.current;
        const inFlightKey = `${capturedAccGen}:${username}`;
        const pending = avatarInFlightRef.current.get(inFlightKey);
        if (pending) {
          return pending;
        }

        const taskPromise = (async () => {
          const outcome = await mediaQueue.enqueue(
            capturedAccGen,
            async () => {
              const res = await getContactAvatar(username);
              if (capturedAccGen !== accountGenRef.current) {
                return null;
              }
              return avatarPool.setBytes(username, res.bytes, res.mimeType);
            },
            () => capturedAccGen !== accountGenRef.current,
          );
          if (outcome.stale) {
            return null;
          }
          return outcome.value;
        })()
          .catch((err: unknown) => {
            if (capturedAccGen !== accountGenRef.current) {
              return null;
            }
            const parsed = parseAppError(err);
            if (parsed.code === "ACCOUNT_BUSY") {
              throw err;
            }
            missingAvatarsRef.current.add(username);
            return null;
          })
          .finally(() => {
            if (avatarInFlightRef.current.get(inFlightKey) === taskPromise) {
              avatarInFlightRef.current.delete(inFlightKey);
            }
          });

        avatarInFlightRef.current.set(inFlightKey, taskPromise);
        return taskPromise;
      },

      retainImage: (poolKey: string) => {
        messageMediaPool.retain(poolKey);
      },

      releaseImage: (poolKey: string) => {
        messageMediaPool.release(poolKey);
      },
    }),
    [avatarPool, mediaQueue, messageMediaPool],
  );

  const resolveVoiceMediaCached = useCallback(
    async (msg: ViewerMessageDto): Promise<ResolvedMediaDto> => {
      if (msg.content.type !== "voice") {
        throw new Error("Expected voice message");
      }
      const cacheMapKey = `${msg.session_id}::${getViewerMessageKey(msg)}`;
      const cached = resolvedVoiceCacheRef.current.get(cacheMapKey);
      if (cached?.cache_key) {
        return { ...cached, cache_hit: true };
      }
      const resolved = await resolveViewerVoice({
        session_id: msg.session_id,
        local_id: msg.local_id,
        server_id: msg.server_id,
        client_msg_id: msg.content.client_msg_id,
      });
      if (resolved.cache_key) {
        resolvedVoiceCacheRef.current.set(cacheMapKey, resolved);
      }
      return resolved;
    },
    [],
  );

  const handleToggleVoice = useCallback(
    async (msg: ViewerMessageDto) => {
      if (msg.content.type !== "voice") {
        return;
      }
      const audio = audioRef.current;
      if (!audio) {
        return;
      }
      const msgKey = getViewerMessageKey(msg);
      const currentState = voiceStateRef.current;

      if (currentState.activeKey === msgKey && activeVoiceBlobUrlRef.current) {
        if (currentState.isPlaying) {
          audio.pause();
          setVoiceState((prev) => ({ ...prev, isPlaying: false }));
        } else {
          try {
            const rate = voicePlaybackRateRef.current;
            audio.defaultPlaybackRate = rate;
            audio.playbackRate = rate;
            await audio.play();
            setVoiceState((prev) => ({
              ...prev,
              isPlaying: true,
              errorKey: null,
              errorMessage: null,
            }));
          } catch {
            setVoiceState((prev) => ({
              ...prev,
              isPlaying: false,
              errorKey: msgKey,
              errorMessage: "无法恢复音频播放。",
            }));
          }
        }
        return;
      }

      // 切换语音：立即停止前一条并释放旧 Blob URL（保留倍速与连播偏好）
      stopAndCleanupVoice();
      const reqSeq = ++voiceReqSeqRef.current;
      const capturedAccGen = accountGenRef.current;
      const capturedSessionGen = sessionGenRef.current;

      setVoiceState((prev) => ({
        ...INITIAL_VOICE_STATE,
        playbackRate: prev.playbackRate,
        autoPlayNext: prev.autoPlayNext,
        activeKey: msgKey,
        loadingKey: msgKey,
      }));

      try {
        const isVoiceReqStale = () =>
          reqSeq !== voiceReqSeqRef.current ||
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current;
        const voiceCacheMapKey = `${msg.session_id}::${msgKey}`;

        const loadVoiceBytesWithOptionalRetry = async (): Promise<{
          resolved: ResolvedMediaDto;
          bytes: ArrayBuffer;
        } | null> => {
          for (let attempt = 0; attempt < 2; attempt += 1) {
            const resolved = await resolveVoiceMediaCached(msg);
            if (isVoiceReqStale()) {
              return null;
            }
            if (resolved.cache_key) {
              try {
                const bytes = await readCachedMedia(resolved.cache_key);
                if (isVoiceReqStale()) {
                  return null;
                }
                return { resolved, bytes };
              } catch (readErr) {
                const parsedReadErr = parseAppError(readErr);
                if (parsedReadErr.code !== "MEDIA_NOT_FOUND") {
                  throw readErr;
                }
                resolvedVoiceCacheRef.current.delete(voiceCacheMapKey);
              }
            }

            const canAutoRetryOnce =
              attempt === 0 &&
              liveArrivedKeysRef.current.has(msgKey) &&
              !voiceAutoRetriedKeysRef.current.has(msgKey);
            if (canAutoRetryOnce) {
              voiceAutoRetriedKeysRef.current.add(msgKey);
              resolvedVoiceCacheRef.current.delete(voiceCacheMapKey);
              await sleepMs(LIVE_MEDIA_AUTO_RETRY_DELAY_MS);
              if (isVoiceReqStale()) {
                return null;
              }
              continue;
            }

            setVoiceState((prev) => ({
              ...INITIAL_VOICE_STATE,
              playbackRate: prev.playbackRate,
              autoPlayNext: prev.autoPlayNext,
              activeKey: msgKey,
              errorKey: msgKey,
              errorMessage:
                resolved.fallback_reason || "本地未找到可用语音 SILK 数据。",
            }));
            return null;
          }
          return null;
        };

        const loadedVoice = await loadVoiceBytesWithOptionalRetry();
        if (!loadedVoice || isVoiceReqStale()) {
          return;
        }
        const { resolved, bytes } = loadedVoice;

        const blob = new Blob([bytes], {
          type: resolved.mime_type || "audio/wav",
        });
        const url = URL.createObjectURL(blob);
        activeVoiceBlobUrlRef.current = url;
        const rate = voicePlaybackRateRef.current;
        audio.defaultPlaybackRate = rate;
        audio.src = url;
        audio.playbackRate = rate;
        await audio.play();
        audio.playbackRate = rate;

        if (
          reqSeq !== voiceReqSeqRef.current ||
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          URL.revokeObjectURL(url);
          if (activeVoiceBlobUrlRef.current === url) {
            activeVoiceBlobUrlRef.current = null;
          }
          return;
        }

        const nominalDur =
          typeof msg.content.length_ms === "number" && msg.content.length_ms > 0
            ? msg.content.length_ms / 1000
            : 0;
        setVoiceState((prev) => ({
          ...prev,
          activeKey: msgKey,
          activeCacheKey: resolved.cache_key,
          loadingKey: null,
          isPlaying: true,
          currentTimeSec: 0,
          durationSec:
            Number.isFinite(audio.duration) && audio.duration > 0
              ? audio.duration
              : nominalDur,
          errorKey: null,
          errorMessage: null,
        }));
      } catch (err) {
        if (reqSeq !== voiceReqSeqRef.current) {
          return;
        }
        stopAndCleanupVoice();
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
        setVoiceState((prev) => ({
          ...INITIAL_VOICE_STATE,
          playbackRate: prev.playbackRate,
          autoPlayNext: prev.autoPlayNext,
          activeKey: msgKey,
          errorKey: msgKey,
          errorMessage: `[${parsed.code}] ${parsed.message}`,
        }));
      }
    },
    [resolveVoiceMediaCached, stopAndCleanupVoice],
  );
  playVoiceMessageRef.current = handleToggleVoice;

  const handleSeekVoice = useCallback(
    (msg: ViewerMessageDto, timeSec: number) => {
      if (msg.content.type !== "voice") {
        return;
      }
      const audio = audioRef.current;
      if (!audio) {
        return;
      }
      const msgKey = getViewerMessageKey(msg);
      if (voiceStateRef.current.activeKey !== msgKey) {
        return;
      }
      const fallbackDur =
        typeof msg.content.length_ms === "number" && msg.content.length_ms > 0
          ? msg.content.length_ms / 1000
          : 0;
      const maxDur =
        Number.isFinite(audio.duration) && audio.duration > 0
          ? audio.duration
          : voiceStateRef.current.durationSec || fallbackDur;
      const clamped = Math.max(
        0,
        maxDur > 0 ? Math.min(timeSec, maxDur) : timeSec,
      );
      audio.currentTime = clamped;
      setVoiceState((prev) => ({
        ...prev,
        currentTimeSec: clamped,
      }));
    },
    [],
  );

  const handleChangeVoiceRate = useCallback((rate: VoicePlaybackRate) => {
    voicePlaybackRateRef.current = rate;
    const audio = audioRef.current;
    if (audio) {
      audio.defaultPlaybackRate = rate;
      audio.playbackRate = rate;
    }
    setVoiceState((prev) => ({
      ...prev,
      playbackRate: rate,
    }));
  }, []);

  const handleToggleVoiceAutoPlay = useCallback(() => {
    setVoiceState((prev) => {
      const next = !prev.autoPlayNext;
      autoPlayNextRef.current = next;
      return {
        ...prev,
        autoPlayNext: next,
      };
    });
  }, []);

  const handlePlayNextVoice = useCallback(() => {
    const activeKey = voiceStateRef.current.activeKey;
    if (!activeKey) {
      return;
    }
    const nextVoice = findNextVoiceMessage(messagesRef.current, activeKey);
    if (nextVoice) {
      void handleToggleVoice(nextVoice);
    }
  }, [handleToggleVoice]);

  const handleSaveVoiceWav = useCallback(
    async (msg: ViewerMessageDto) => {
      if (msg.content.type !== "voice") {
        return;
      }
      const msgKey = getViewerMessageKey(msg);
      if (voiceStateRef.current.savingKey === msgKey) {
        return;
      }
      const capturedAccGen = accountGenRef.current;
      const capturedSessionGen = sessionGenRef.current;

      setVoiceState((prev) => ({
        ...prev,
        savingKey: msgKey,
        saveNotice: null,
      }));

      try {
        let cacheKey =
          voiceStateRef.current.activeKey === msgKey
            ? voiceStateRef.current.activeCacheKey
            : null;
        if (!cacheKey) {
          const resolved = await resolveVoiceMediaCached(msg);
          if (
            capturedAccGen !== accountGenRef.current ||
            capturedSessionGen !== sessionGenRef.current
          ) {
            return;
          }
          if (!resolved.cache_key) {
            setVoiceState((prev) => ({
              ...prev,
              savingKey: prev.savingKey === msgKey ? null : prev.savingKey,
              saveNotice: {
                key: msgKey,
                kind: "error",
                text:
                  resolved.fallback_reason ||
                  "本地未找到可用语音 SILK 数据，无法另存 WAV。",
              },
            }));
            return;
          }
          cacheKey = resolved.cache_key;
        }

        const suggested = buildVoiceSaveFileName(msg, cacheKey);
        const result = await saveCachedMediaAs({
          account_id: accountContextRef.current?.account_id ?? null,
          cache_key: cacheKey,
          suggested_file_name: suggested,
        });
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        setVoiceState((prev) => ({
          ...prev,
          savingKey: prev.savingKey === msgKey ? null : prev.savingKey,
          saveNotice: result.cancelled
            ? { key: msgKey, kind: "info", text: "已取消另存 WAV" }
            : result.saved
              ? {
                  key: msgKey,
                  kind: "success",
                  text: `已保存 WAV：${result.saved_path ?? suggested}`,
                }
              : null,
        }));
      } catch (err) {
        if (
          capturedAccGen !== accountGenRef.current ||
          capturedSessionGen !== sessionGenRef.current
        ) {
          return;
        }
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          setBusyBannerError(parsed);
        }
        setVoiceState((prev) => ({
          ...prev,
          savingKey: prev.savingKey === msgKey ? null : prev.savingKey,
          saveNotice: {
            key: msgKey,
            kind: "error",
            text: `[${parsed.code}] ${parsed.message}`,
          },
        }));
      }
    },
    [resolveVoiceMediaCached],
  );

  const handleToggleLiveSyncInViewer = useCallback(async () => {
    if (!activeAccountId || !liveSyncStatus || isTogglingLiveSync) {
      return;
    }
    const capturedAccGen = accountGenRef.current;
    setIsTogglingLiveSync(true);
    setLiveActionNotice(null);
    try {
      const updated = await setLiveSyncEnabled(!liveSyncStatus.enabled);
      if (capturedAccGen !== accountGenRef.current) {
        return;
      }
      setLiveSyncStatus(updated);
    } catch (err) {
      if (capturedAccGen === accountGenRef.current) {
        setLiveActionNotice(parseAppError(err).message);
      }
    } finally {
      if (capturedAccGen === accountGenRef.current) {
        setIsTogglingLiveSync(false);
      }
    }
  }, [activeAccountId, isTogglingLiveSync, liveSyncStatus]);

  const handleSimulateLiveMessageInViewer = useCallback(async () => {
    if (desktopHost || isSimulatingLiveMsg) {
      return;
    }
    const capturedAccGen = accountGenRef.current;
    setIsSimulatingLiveMsg(true);
    setLiveActionNotice(null);
    try {
      await simulateSyntheticLiveMessage(selectedSessionId);
    } catch (err) {
      if (capturedAccGen === accountGenRef.current) {
        setLiveActionNotice(parseAppError(err).message);
      }
    } finally {
      if (capturedAccGen === accountGenRef.current) {
        setIsSimulatingLiveMsg(false);
      }
    }
  }, [desktopHost, isSimulatingLiveMsg, selectedSessionId]);

  const selectedSession = useMemo(() => {
    const found = sessions.find((item) => item.session_id === selectedSessionId);
    if (found) {
      return found;
    }
    if (selectedSessionId) {
      return {
        session_id: selectedSessionId,
        title: selectedSessionId,
        is_group: selectedSessionId.endsWith("@chatroom"),
        is_folded: false,
        last_timestamp: 0,
        last_message_preview: null,
        has_avatar: false,
      } satisfies ViewerSessionDto;
    }
    return null;
  }, [sessions, selectedSessionId]);

  // 无激活账号或明文数据库缺失空态
  if (
    !activeAccountId ||
    contextError?.code === "ACCOUNT_NOT_ACTIVE" ||
    contextError?.code === "DECRYPTED_DB_MISSING"
  ) {
    const isMissingDb = contextError?.code === "DECRYPTED_DB_MISSING";
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <Card className="w-full max-w-lg">
          <CardHeader>
            <div className="flex items-center gap-2.5">
              <KeyRound className="h-5 w-5 text-primary" />
              <CardTitle>
                {isMissingDb
                  ? "当前账号尚未生成明文数据库"
                  : "尚未激活可浏览账号"}
              </CardTitle>
            </div>
            <CardDescription>
              {contextError?.message ||
                "请先在「引导与账号」中探测或导入密钥，并执行首次并行只读解密。"}
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-2 text-xs text-muted-foreground">
            <p>
              {contextError?.hint ||
                "所有解密与媒体解码产物统一保存在独立工作目录中，微信原始目录 xwechat_files 全程保持只读。"}
            </p>
          </CardContent>
          <CardFooter className="justify-between border-t pt-4">
            <Button
              variant="outline"
              size="sm"
              onClick={() => void loadContextAndSessions()}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>重新检查</span>
            </Button>
            <Button size="sm" onClick={onNavigateToWizard}>
              <KeyRound className="h-3.5 w-3.5" />
              <span>前往引导与账号</span>
            </Button>
          </CardFooter>
        </Card>
      </div>
    );
  }

  // 账号忙碌全屏只读拦截（解密/切号期间禁止抢占句柄）
  if (contextError?.code === "ACCOUNT_BUSY") {
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <Card className="w-full max-w-lg border-amber-500/40">
          <CardHeader>
            <div className="flex items-center gap-2.5 text-amber-700 dark:text-amber-300">
              <ShieldAlert className="h-5 w-5" />
              <CardTitle>当前账号正在解密或切换中</CardTitle>
            </div>
            <CardDescription>{contextError.message}</CardDescription>
          </CardHeader>
          <CardContent className="text-xs text-muted-foreground">
            {contextError.hint ||
              "为防止 Windows 只读 SQLite 文件句柄冲突，请等待后台解密或账号切换完成后点击重试。"}
          </CardContent>
          <CardFooter className="justify-end border-t pt-4">
            <Button
              size="sm"
              onClick={() => void loadContextAndSessions()}
              disabled={contextLoading}
            >
              <RefreshCw
                className={
                  contextLoading ? "h-3.5 w-3.5 animate-spin" : "h-3.5 w-3.5"
                }
              />
              <span>重试加载</span>
            </Button>
          </CardFooter>
        </Card>
      </div>
    );
  }

  if (contextError && !accountContext) {
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <Card className="w-full max-w-lg border-destructive/40">
          <CardHeader>
            <div className="flex items-center gap-2.5 text-destructive">
              <AlertCircle className="h-5 w-5" />
              <CardTitle>无法打开聊天浏览上下文</CardTitle>
            </div>
            <CardDescription>
              [{contextError.code}] {contextError.message}
            </CardDescription>
          </CardHeader>
          {contextError.hint && (
            <CardContent className="text-xs text-muted-foreground">
              {contextError.hint}
            </CardContent>
          )}
          <CardFooter className="justify-between border-t pt-4">
            <Button variant="outline" size="sm" onClick={onNavigateToWizard}>
              前往引导与账号
            </Button>
            <Button
              size="sm"
              onClick={() => void loadContextAndSessions()}
              disabled={contextLoading}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>重试</span>
            </Button>
          </CardFooter>
        </Card>
      </div>
    );
  }

  if (contextLoading && !accountContext) {
    return (
      <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
        <Loader2 className="h-4 w-4 animate-spin" />
        <span>正在初始化只读浏览上下文...</span>
      </div>
    );
  }

  return (
    <div className="flex flex-1 min-w-0 min-h-0 flex-col overflow-hidden">
      {/* 聊天页顶栏实时同步状态胶囊条 */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-card/35 px-4 py-1.5 font-sans text-xs tabular-nums">
        <div className="flex min-w-0 items-center gap-2 text-muted-foreground">
          <span className="truncate">
            {liveActionNotice
              ? liveActionNotice
              : liveSyncStatus?.last_synced_unix
                ? `最近同步 ${formatSessionTime(liveSyncStatus.last_synced_unix)}`
                : "只读实时同步已接入"}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {!desktopHost && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={
                isSimulatingLiveMsg || liveSyncStatus?.enabled === false
              }
              onClick={() => void handleSimulateLiveMessageInViewer()}
              className="h-7 gap-1.5 rounded-full px-2.5 font-sans text-[11px]"
              title={
                liveSyncStatus?.enabled === false
                  ? "请先恢复实时同步后再模拟收到新消息"
                  : "使用 wxid_synthetic_* 样本向当前会话模拟发送一条新消息"
              }
            >
              {isSimulatingLiveMsg ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <BellRing className="h-3 w-3" />
              )}
              <span>模拟收到新消息</span>
            </Button>
          )}

          {(() => {
            const state = liveSyncStatus?.state ?? null;
            const isAlertState =
              state === "needs_rescan" ||
              state === "error" ||
              state === "source_unavailable" ||
              state === "unsupported_source";

            const pillLabel = !liveSyncStatus
              ? "同步状态检测中"
              : state === "watching"
                ? "实时监听中"
                : state === "syncing"
                  ? "正在同步..."
                  : state === "paused"
                    ? "实时同步已暂停"
                    : state === "needs_rescan"
                      ? "需重扫分片密钥"
                      : state === "source_unavailable"
                        ? "源目录不可用"
                        : state === "unsupported_source"
                          ? "不支持自动监听"
                          : "实时同步异常";

            const pillToneClass =
              state === "watching"
                ? "border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                : state === "syncing"
                  ? "border-primary/40 bg-primary/10 text-primary"
                  : state === "needs_rescan" || state === "source_unavailable"
                    ? "border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200"
                    : state === "error"
                      ? "border-destructive/40 bg-destructive/10 text-destructive"
                      : "border-border bg-muted/60 text-muted-foreground";

            return (
              <div className="inline-flex items-center gap-1.5">
                {isAlertState && onNavigateToSync ? (
                  <button
                    type="button"
                    onClick={onNavigateToSync}
                    className={cn(
                      "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-full border px-2.5 font-sans text-[11px] font-medium tabular-nums transition-opacity hover:opacity-85",
                      pillToneClass,
                    )}
                    title={
                      liveSyncStatus?.status_message ||
                      "点击前往「同步管理」查看详情并处理"
                    }
                  >
                    <AlertTriangle className="h-3 w-3 shrink-0" />
                    <span>{pillLabel}</span>
                    <ArrowUpRight className="h-3 w-3 shrink-0 opacity-80" />
                  </button>
                ) : (
                  <span
                    className={cn(
                      "inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 font-sans text-[11px] font-medium tabular-nums",
                      pillToneClass,
                    )}
                    title={liveSyncStatus?.status_message}
                  >
                    {state === "syncing" ? (
                      <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                    ) : (
                      <span
                        className={cn(
                          "h-2 w-2 shrink-0 rounded-full",
                          state === "watching"
                            ? "bg-emerald-500"
                            : state === "paused"
                              ? "bg-muted-foreground/55"
                              : "bg-current",
                        )}
                      />
                    )}
                    <span>{pillLabel}</span>
                  </span>
                )}

                {liveSyncStatus &&
                  state !== "unsupported_source" &&
                  state !== "source_unavailable" && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={isTogglingLiveSync}
                      onClick={() => void handleToggleLiveSyncInViewer()}
                      className="h-7 gap-1 rounded-full border px-2.5 font-sans text-[11px] tabular-nums"
                      title={
                        liveSyncStatus.enabled
                          ? "一键暂停实时同步"
                          : "一键恢复实时同步"
                      }
                    >
                      {isTogglingLiveSync ? (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      ) : liveSyncStatus.enabled ? (
                        <Pause className="h-3 w-3" />
                      ) : (
                        <Play className="h-3 w-3" />
                      )}
                      <span>{liveSyncStatus.enabled ? "暂停" : "恢复"}</span>
                    </Button>
                  )}
              </div>
            );
          })()}
        </div>
      </div>

      {busyBannerError && (
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-amber-500/35 bg-amber-500/10 px-4 py-2 text-xs text-amber-800 dark:text-amber-200">
          <div className="flex items-center gap-2 min-w-0">
            <ShieldAlert className="h-4 w-4 shrink-0" />
            <span className="truncate font-medium">
              当前账号正在解密或切换中：{busyBannerError.message}
            </span>
          </div>
          <Button
            variant="outline"
            size="sm"
            className="h-7 shrink-0 text-xs"
            onClick={() => {
              setBusyBannerError(null);
              void loadContextAndSessions();
            }}
          >
            <RefreshCw className="h-3 w-3" />
            <span>重试</span>
          </Button>
        </div>
      )}

      <div className="flex flex-1 min-w-0 min-h-0 overflow-hidden">
        <SessionListPane
          sessions={sessions}
          selectedSessionId={selectedSessionId}
          unreadSessionIds={unreadSessionIds}
          searchQuery={searchQuery}
          isLoading={sessionsLoading}
          mediaLoader={mediaLoader}
          avatarPool={avatarPool}
          missingAvatars={missingAvatarsRef.current}
          accountGeneration={accountGeneration}
          onSearchChange={setSearchQuery}
          onSelectSession={(id) => {
            setSelectedSessionId(id);
            setUnreadSessionIds((prev) => {
              if (!prev.has(id)) {
                return prev;
              }
              const next = new Set(prev);
              next.delete(id);
              return next;
            });
          }}
          onRefreshSessions={() => void handleRefreshSessions()}
          onAccountBusy={handleAccountBusy}
        />

        <MessageStreamPane
          accountContext={accountContext}
          session={selectedSession}
          messages={messages}
          hasMore={hasMore}
          hasNewer={hasNewer}
          anchorNewMessageCount={anchorNewMessageCount}
          liveArrivedKeys={liveArrivedKeys}
          isLoadingInitial={isLoadingInitialMessages}
          isLoadingOlder={isLoadingOlderMessages}
          isLoadingNewer={isLoadingNewerMessages}
          highlightedAnchor={highlightedAnchor}
          anchorNotFoundNotice={anchorNotFoundNotice}
          loadError={messagesError}
          mediaLoader={mediaLoader}
          avatarPool={avatarPool}
          missingAvatars={missingAvatarsRef.current}
          accountGeneration={accountGeneration}
          voiceState={voiceState}
          onLoadOlder={handleLoadOlderMessages}
          onLoadNewer={handleLoadNewerMessages}
          onReturnToLatest={() => {
            setAnchorNewMessageCount(0);
            if (selectedSessionId) {
              void loadInitialSessionMessages(selectedSessionId);
            }
          }}
          onClearAnchorNewMessages={() => setAnchorNewMessageCount(0)}
          onRefreshSession={() => {
            setAnchorNewMessageCount(0);
            if (selectedSessionId) {
              void loadInitialSessionMessages(selectedSessionId);
            }
          }}
          onToggleVoice={(msg) => void handleToggleVoice(msg)}
          onSeekVoice={handleSeekVoice}
          onChangeVoiceRate={handleChangeVoiceRate}
          onToggleVoiceAutoPlay={handleToggleVoiceAutoPlay}
          onPlayNextVoice={handlePlayNextVoice}
          onStopVoice={stopAndCleanupVoice}
          onSaveVoiceWav={(msg) => void handleSaveVoiceWav(msg)}
          onOpenDetail={(msg, mode) => {
            if (mode === "image") {
              setActiveLightboxId(getMessageLightboxId(msg));
            } else {
              setDetailModal({ message: msg, mode });
            }
          }}
          onOpenLightboxItem={(itemId) => setActiveLightboxId(itemId)}
          onPlayVideo={(msg) => setActiveVideoMessage(msg)}
          onAccountBusy={handleAccountBusy}
        />
      </div>

      <MessageDetailModal
        accountContext={accountContext}
        message={detailModal?.message ?? null}
        mode={detailModal?.mode ?? "meta"}
        mediaLoader={mediaLoader}
        disableEscape={Boolean(activeLightboxId)}
        onClose={() => setDetailModal(null)}
        onOpenLightboxItem={(itemId) => setActiveLightboxId(itemId)}
        onAccountBusy={handleAccountBusy}
      />

      <ImageLightbox
        accountContext={accountContext}
        items={lightboxItems}
        activeId={activeLightboxId}
        mediaLoader={mediaLoader}
        onSelectId={(id) => setActiveLightboxId(id)}
        onClose={() => setActiveLightboxId(null)}
        onAccountBusy={handleAccountBusy}
      />

      <VideoPlayerModal
        message={activeVideoMessage}
        onClose={() => setActiveVideoMessage(null)}
        onAccountBusy={handleAccountBusy}
      />
    </div>
  );
}
