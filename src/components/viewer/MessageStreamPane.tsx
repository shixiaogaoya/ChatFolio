import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDown,
  Download,
  Gauge,
  ListMusic,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  SkipForward,
  Users,
  Volume2,
  X,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { MessageBubble } from "@/components/viewer/MessageBubble";
import type { DetailModalMode } from "@/components/viewer/MessageDetailModal";
import {
  findNextVoiceMessage,
  formatSessionDisplayTitle,
  formatVoiceTimeSec,
  getNextPlaybackRate,
  getViewerMessageKey,
  getViewerWxamBadgeMeta,
  type ViewerMediaLoader,
  type VoicePlaybackRate,
  type VoicePlaybackState,
} from "@/components/viewer/viewerUtils";
import type {
  AppError,
  BlobUrlPool,
  ViewerAccountContextDto,
  ViewerMessageDto,
  ViewerSessionDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface MessageStreamPaneProps {
  isActive?: boolean;
  accountContext: ViewerAccountContextDto | null;
  session: ViewerSessionDto | null;
  messages: ViewerMessageDto[];
  hasMore: boolean;
  hasNewer?: boolean;
  anchorNewMessageCount?: number;
  liveArrivedKeys?: Set<string>;
  isLoadingInitial: boolean;
  isLoadingOlder: boolean;
  isLoadingNewer?: boolean;
  highlightedAnchor?: {
    timestamp: number;
    localId: number;
    shard: string;
    nonce: number;
  } | null;
  anchorNotFoundNotice?: boolean;
  loadError: AppError | null;
  mediaLoader: ViewerMediaLoader;
  avatarPool: BlobUrlPool;
  missingAvatars: Set<string>;
  accountGeneration: number;
  voiceState: VoicePlaybackState;
  onLoadOlder: () => Promise<boolean> | boolean;
  onLoadNewer?: () => Promise<boolean> | boolean;
  onReturnToLatest?: () => void;
  onClearAnchorNewMessages?: () => void;
  onRefreshSession: () => void;
  onToggleVoice: (message: ViewerMessageDto) => void;
  onSeekVoice: (message: ViewerMessageDto, timeSec: number) => void;
  onChangeVoiceRate: (rate: VoicePlaybackRate) => void;
  onToggleVoiceAutoPlay: () => void;
  onPlayNextVoice: () => void;
  onStopVoice: () => void;
  onSaveVoiceWav: (message: ViewerMessageDto) => void;
  onOpenDetail: (message: ViewerMessageDto, mode: DetailModalMode) => void;
  onOpenLightboxItem?: (itemId: string) => void;
  onPlayVideo?: (message: ViewerMessageDto) => void;
  onAccountBusy?: (err: AppError) => void;
}

interface ScrollAnchorSnapshot {
  key: string;
  offsetFromViewportTop: number;
  previousFirstKey: string | null;
}

interface ProgrammaticBottomScrollState {
  seq: number;
  sessionId: string | null;
  targetMaxTop: number;
  lastRetriedMaxTop: number;
  lastScrollTop: number;
  lastScrollHeight: number;
  stalledFrames: number;
  stableBottomFrames: number;
  startedAt: number;
  rafId: number | null;
}

export function MessageStreamPane({
  isActive = true,
  accountContext,
  session,
  messages,
  hasMore,
  hasNewer = false,
  anchorNewMessageCount = 0,
  liveArrivedKeys,
  isLoadingInitial,
  isLoadingOlder,
  isLoadingNewer = false,
  highlightedAnchor = null,
  anchorNotFoundNotice = false,
  loadError,
  mediaLoader,
  avatarPool,
  missingAvatars,
  accountGeneration,
  voiceState,
  onLoadOlder,
  onLoadNewer,
  onReturnToLatest,
  onClearAnchorNewMessages,
  onRefreshSession,
  onToggleVoice,
  onSeekVoice,
  onChangeVoiceRate,
  onToggleVoiceAutoPlay,
  onPlayNextVoice,
  onStopVoice,
  onSaveVoiceWav,
  onOpenDetail,
  onOpenLightboxItem,
  onPlayVideo,
  onAccountBusy,
}: MessageStreamPaneProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [isNearBottom, setIsNearBottom] = useState(true);
  const isNearBottomRef = useRef(true);
  const [unseenBottomCount, setUnseenBottomCount] = useState(0);
  const [activeHighlightKey, setActiveHighlightKey] = useState<string | null>(
    null,
  );

  const isLoadingOlderLockRef = useRef(false);
  const isLoadingNewerLockRef = useRef(false);
  const pendingAnchorRef = useRef<ScrollAnchorSnapshot | null>(null);
  const shouldScrollToBottomRef = useRef(false);
  const scrolledAnchorNonceRef = useRef<number | null>(null);
  const anchorSuppressLoadOlderUntilRef = useRef<number>(0);
  const anchorRetryTimersRef = useRef<number[]>([]);
  const userScrolledAfterAnchorRef = useRef(false);
  const highlightTimerRef = useRef<number | null>(null);
  const activeSessionIdRef = useRef<string | null>(null);
  const prevTailSnapshotRef = useRef<{
    sessionId: string | null;
    count: number;
    lastKey: string | null;
  }>({ sessionId: null, count: 0, lastKey: null });
  const programmaticBottomRef = useRef<ProgrammaticBottomScrollState | null>(
    null,
  );
  const programmaticBottomSeqRef = useRef(0);
  const messagesCountRef = useRef(messages.length);
  messagesCountRef.current = messages.length;
  const savedScrollRef = useRef<{ sessionId: string | null; top: number }>({
    sessionId: null,
    top: 0,
  });
  const wasActiveRef = useRef(isActive);

  const virtualizer = useVirtualizer({
    count: messages.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 96,
    getItemKey: (index) => {
      const msg = messages[index];
      return msg ? getViewerMessageKey(msg) : index;
    },
    overscan: 8,
  });

  // 防止上方刚插入并测量的历史消息把当前视口向下推走
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (
    item,
    _delta,
    instance,
  ) => item.start < (instance.scrollOffset ?? 0);

  const cancelProgrammaticBottomScroll = useCallback(() => {
    const active = programmaticBottomRef.current;
    if (!active) {
      return;
    }
    if (active.rafId !== null) {
      window.cancelAnimationFrame(active.rafId);
    }
    programmaticBottomRef.current = null;
  }, []);

  const startProgrammaticBottomScroll = useCallback(
    (targetSessionId: string | null) => {
      const scrollEl = scrollRef.current;
      const count = messagesCountRef.current;
      if (!scrollEl || count <= 0) {
        return;
      }

      cancelProgrammaticBottomScroll();

      const seq = ++programmaticBottomSeqRef.current;
      isNearBottomRef.current = true;
      setIsNearBottom(true);
      setUnseenBottomCount(0);

      const initialMaxTop = Math.max(
        0,
        scrollEl.scrollHeight - scrollEl.clientHeight,
      );
      const state: ProgrammaticBottomScrollState = {
        seq,
        sessionId: targetSessionId,
        targetMaxTop: initialMaxTop,
        lastRetriedMaxTop: initialMaxTop,
        lastScrollTop: scrollEl.scrollTop,
        lastScrollHeight: scrollEl.scrollHeight,
        stalledFrames: 0,
        stableBottomFrames: 0,
        startedAt: performance.now(),
        rafId: null,
      };
      programmaticBottomRef.current = state;

      virtualizer.scrollToIndex(count - 1, {
        align: "end",
        behavior: "smooth",
      });

      const step = () => {
        const current = programmaticBottomRef.current;
        const el = scrollRef.current;
        const currentCount = messagesCountRef.current;
        if (
          current !== state ||
          state.seq !== programmaticBottomSeqRef.current ||
          !el ||
          activeSessionIdRef.current !== targetSessionId ||
          currentCount <= 0
        ) {
          return;
        }

        const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
        const currentTop = el.scrollTop;
        const gap = maxTop - currentTop;
        const heightChanged =
          Math.abs(el.scrollHeight - state.lastScrollHeight) > 1;
        const moved = Math.abs(currentTop - state.lastScrollTop) > 0.5;

        state.lastScrollHeight = el.scrollHeight;
        state.lastScrollTop = currentTop;

        if (gap <= 2 && !heightChanged) {
          state.stableBottomFrames += 1;
          state.stalledFrames = 0;
        } else {
          state.stableBottomFrames = 0;
          state.stalledFrames = moved ? 0 : state.stalledFrames + 1;
        }

        const elapsed = performance.now() - state.startedAt;
        if (
          (state.stableBottomFrames >= 8 && elapsed >= 350) ||
          elapsed >= 2500
        ) {
          if (gap > 2) {
            virtualizer.scrollToIndex(currentCount - 1, {
              align: "end",
              behavior: "instant",
            });
            el.scrollTop = maxTop;
          }
          programmaticBottomRef.current = null;
          isNearBottomRef.current = true;
          setIsNearBottom(true);
          return;
        }

        if (gap > 2) {
          const nearPreviousTarget = state.targetMaxTop - currentTop <= 180;
          const targetGrew = maxTop > state.lastRetriedMaxTop + 1;
          if (targetGrew && (nearPreviousTarget || state.stalledFrames >= 2)) {
            state.lastRetriedMaxTop = maxTop;
            state.targetMaxTop = maxTop;
            state.stalledFrames = 0;
            virtualizer.scrollToIndex(currentCount - 1, {
              align: "end",
              behavior: "smooth",
            });
          } else if (state.stalledFrames >= 4) {
            state.lastRetriedMaxTop = maxTop;
            state.targetMaxTop = maxTop;
            state.stalledFrames = 0;
            virtualizer.scrollToIndex(currentCount - 1, {
              align: "end",
              behavior: "instant",
            });
            el.scrollTop = maxTop;
          }
        }

        state.rafId = window.requestAnimationFrame(step);
      };

      state.rafId = window.requestAnimationFrame(step);
    },
    [cancelProgrammaticBottomScroll, virtualizer],
  );

  useEffect(() => {
    const nextSessionId = session?.session_id ?? null;
    if (activeSessionIdRef.current !== nextSessionId) {
      activeSessionIdRef.current = nextSessionId;
      cancelProgrammaticBottomScroll();
      pendingAnchorRef.current = null;
      isLoadingOlderLockRef.current = false;
      isLoadingNewerLockRef.current = false;
      shouldScrollToBottomRef.current = !highlightedAnchor;
      const initialNearBottom = !highlightedAnchor;
      isNearBottomRef.current = initialNearBottom;
      setIsNearBottom(initialNearBottom);
      setUnseenBottomCount(0);
      prevTailSnapshotRef.current = {
        sessionId: nextSessionId,
        count: 0,
        lastKey: null,
      };
      if (!highlightedAnchor) {
        setActiveHighlightKey(null);
      }
    }
  }, [session?.session_id, highlightedAnchor, cancelProgrammaticBottomScroll]);

  useEffect(() => {
    if (!highlightedAnchor) {
      scrolledAnchorNonceRef.current = null;
      setActiveHighlightKey(null);
      return;
    }
    cancelProgrammaticBottomScroll();
    shouldScrollToBottomRef.current = false;
  }, [highlightedAnchor, cancelProgrammaticBottomScroll]);

  useEffect(() => {
    return () => {
      cancelProgrammaticBottomScroll();
      if (highlightTimerRef.current !== null) {
        window.clearTimeout(highlightTimerRef.current);
      }
      anchorRetryTimersRef.current.forEach((id) => window.clearTimeout(id));
      anchorRetryTimersRef.current = [];
    };
  }, [cancelProgrammaticBottomScroll]);

  // 初次进入会话吸底、锚点定位居中、向上翻页 Scroll Anchoring 及无感新消息追加滚动联动
  useLayoutEffect(() => {
    const currentSessionId = session?.session_id ?? null;
    const count = messages.length;
    const lastKey = count > 0 ? getViewerMessageKey(messages[count - 1]) : null;
    const prevSnapshot = prevTailSnapshotRef.current;

    const syncSnapshot = () => {
      prevTailSnapshotRef.current = {
        sessionId: currentSessionId,
        count,
        lastKey,
      };
    };

    const scrollEl = scrollRef.current;
    if (!scrollEl || count === 0) {
      syncSnapshot();
      return;
    }

    const anchor = pendingAnchorRef.current;
    if (anchor) {
      const currentFirstKey = getViewerMessageKey(messages[0]);
      if (currentFirstKey !== anchor.previousFirstKey) {
        cancelProgrammaticBottomScroll();
        const anchorIndex = messages.findIndex(
          (msg) => getViewerMessageKey(msg) === anchor.key,
        );
        if (anchorIndex >= 0) {
          const offsetTuple = virtualizer.getOffsetForIndex(
            anchorIndex,
            "start",
          );
          if (offsetTuple) {
            const targetTop = Math.max(
              0,
              offsetTuple[0] - anchor.offsetFromViewportTop,
            );
            scrollEl.scrollTop = targetTop;
            virtualizer.scrollToOffset(targetTop, {
              align: "start",
              behavior: "instant",
            });
          }
        }
        pendingAnchorRef.current = null;
        syncSnapshot();
        return;
      }
    }

    if (
      highlightedAnchor &&
      !isLoadingInitial &&
      scrolledAnchorNonceRef.current !== highlightedAnchor.nonce
    ) {
      cancelProgrammaticBottomScroll();
      scrolledAnchorNonceRef.current = highlightedAnchor.nonce;
      shouldScrollToBottomRef.current = false;
      isNearBottomRef.current = false;
      setIsNearBottom(false);
      userScrolledAfterAnchorRef.current = false;
      anchorSuppressLoadOlderUntilRef.current = performance.now() + 800;
      anchorRetryTimersRef.current.forEach((id) => window.clearTimeout(id));
      anchorRetryTimersRef.current = [];

      let targetIndex = messages.findIndex(
        (msg) =>
          msg.timestamp === highlightedAnchor.timestamp &&
          msg.local_id === highlightedAnchor.localId &&
          (!highlightedAnchor.shard || msg.shard === highlightedAnchor.shard),
      );
      if (targetIndex < 0) {
        let bestDiff = Number.POSITIVE_INFINITY;
        messages.forEach((msg, idx) => {
          const diff = Math.abs(msg.timestamp - highlightedAnchor.timestamp);
          if (diff < bestDiff) {
            bestDiff = diff;
            targetIndex = idx;
          }
        });
      }

      if (targetIndex >= 0) {
        const targetMsg = messages[targetIndex];
        const targetKey = targetMsg ? getViewerMessageKey(targetMsg) : null;
        const alignTargetInViewport = () => {
          const container = scrollRef.current;
          if (
            !container ||
            messages.length <= targetIndex ||
            userScrolledAfterAnchorRef.current
          ) {
            return;
          }
          const targetEl = container.querySelector<HTMLElement>(
            `[data-index="${targetIndex}"]`,
          );
          if (targetEl) {
            const cRect = container.getBoundingClientRect();
            const tRect = targetEl.getBoundingClientRect();
            const isVisible =
              tRect.bottom > cRect.top + 16 && tRect.top < cRect.bottom - 16;
            if (isVisible) {
              return;
            }
          }
          virtualizer.scrollToIndex(targetIndex, {
            align: "center",
            behavior: "instant",
          });
        };

        virtualizer.scrollToIndex(targetIndex, {
          align: "center",
          behavior: "instant",
        });
        requestAnimationFrame(alignTargetInViewport);
        for (const delayMs of [60, 180, 380]) {
          const timerId = window.setTimeout(alignTargetInViewport, delayMs);
          anchorRetryTimersRef.current.push(timerId);
        }

        if (targetKey) {
          setActiveHighlightKey(targetKey);
          if (highlightTimerRef.current !== null) {
            window.clearTimeout(highlightTimerRef.current);
          }
          highlightTimerRef.current = window.setTimeout(() => {
            setActiveHighlightKey((current) =>
              current === targetKey ? null : current,
            );
          }, 3000);
        }
      }
      syncSnapshot();
      return;
    }

    if (shouldScrollToBottomRef.current && !isLoadingInitial) {
      cancelProgrammaticBottomScroll();
      shouldScrollToBottomRef.current = false;
      const lastIndex = count - 1;
      virtualizer.scrollToIndex(lastIndex, {
        align: "end",
        behavior: "instant",
      });
      isNearBottomRef.current = true;
      setIsNearBottom(true);
      setUnseenBottomCount(0);
      requestAnimationFrame(() => {
        if (scrollRef.current && messages.length > 0) {
          virtualizer.scrollToIndex(messages.length - 1, {
            align: "end",
            behavior: "instant",
          });
          isNearBottomRef.current = true;
          setIsNearBottom(true);
        }
      });
      syncSnapshot();
      return;
    }

    // 尾部追加实时新消息：处于底部且无更新页时自动平滑滚底，向上翻看历史时保持视口不动并累计新消息数
    if (
      !isLoadingInitial &&
      prevSnapshot.sessionId === currentSessionId &&
      prevSnapshot.count > 0 &&
      count > prevSnapshot.count &&
      prevSnapshot.lastKey !== null &&
      lastKey !== null &&
      lastKey !== prevSnapshot.lastKey &&
      !hasNewer
    ) {
      const prevIdx = messages.findIndex(
        (m) => getViewerMessageKey(m) === prevSnapshot.lastKey,
      );
      const addedCount =
        prevIdx >= 0 ? Math.max(1, count - 1 - prevIdx) : count - prevSnapshot.count;

      if (isNearBottomRef.current) {
        startProgrammaticBottomScroll(currentSessionId);
      } else {
        setUnseenBottomCount((prev) => prev + addedCount);
      }
    }

    syncSnapshot();
  }, [
    messages,
    isLoadingInitial,
    highlightedAnchor,
    hasNewer,
    session?.session_id,
    virtualizer,
    cancelProgrammaticBottomScroll,
    startProgrammaticBottomScroll,
  ]);

  useLayoutEffect(() => {
    const justActivated = !wasActiveRef.current && isActive;
    wasActiveRef.current = isActive;
    if (!justActivated) {
      return;
    }
    const currentSessionId = session?.session_id ?? null;
    if (!currentSessionId || messagesCountRef.current === 0) {
      return;
    }
    const pendingHighlight =
      highlightedAnchor &&
      scrolledAnchorNonceRef.current !== highlightedAnchor.nonce;
    if (pendingHighlight) {
      return;
    }

    anchorSuppressLoadOlderUntilRef.current = performance.now() + 250;
    const saved = savedScrollRef.current;
    const shouldStayBottom = isNearBottomRef.current && !hasNewer;

    const restore = () => {
      const el = scrollRef.current;
      if (!el || el.clientHeight === 0 || activeSessionIdRef.current !== currentSessionId) {
        return;
      }
      virtualizer.measure();
      if (shouldStayBottom && messagesCountRef.current > 0) {
        virtualizer.scrollToIndex(messagesCountRef.current - 1, {
          align: "end",
          behavior: "instant",
        });
      } else if (saved.sessionId === currentSessionId) {
        el.scrollTop = saved.top;
      }
    };

    restore();
    const rafId = window.requestAnimationFrame(restore);
    return () => window.cancelAnimationFrame(rafId);
  }, [hasNewer, highlightedAnchor, isActive, session?.session_id, virtualizer]);

  const triggerLoadOlder = useCallback(async () => {
    if (
      !session ||
      !hasMore ||
      isLoadingInitial ||
      isLoadingOlder ||
      isLoadingOlderLockRef.current
    ) {
      return;
    }
    const scrollEl = scrollRef.current;
    if (!scrollEl || messages.length === 0) {
      return;
    }

    const virtualItems = virtualizer.getVirtualItems();
    const topItem =
      virtualItems.find((item) => item.end > scrollEl.scrollTop) ??
      virtualItems[0];

    if (topItem && messages[topItem.index]) {
      pendingAnchorRef.current = {
        key: getViewerMessageKey(messages[topItem.index]),
        offsetFromViewportTop: topItem.start - scrollEl.scrollTop,
        previousFirstKey: getViewerMessageKey(messages[0]),
      };
    }

    isLoadingOlderLockRef.current = true;
    try {
      const prepended = await onLoadOlder();
      if (!prepended) {
        pendingAnchorRef.current = null;
      }
    } finally {
      isLoadingOlderLockRef.current = false;
    }
  }, [
    session,
    hasMore,
    isLoadingInitial,
    isLoadingOlder,
    messages,
    virtualizer,
    onLoadOlder,
  ]);

  const triggerLoadNewer = useCallback(async () => {
    if (
      !session ||
      !hasNewer ||
      !onLoadNewer ||
      isLoadingInitial ||
      isLoadingNewer ||
      isLoadingNewerLockRef.current
    ) {
      return;
    }
    isLoadingNewerLockRef.current = true;
    try {
      await onLoadNewer();
    } finally {
      isLoadingNewerLockRef.current = false;
    }
  }, [session, hasNewer, onLoadNewer, isLoadingInitial, isLoadingNewer]);

  const handleScroll = useCallback(() => {
    const scrollEl = scrollRef.current;
    if (!scrollEl || !isActive || scrollEl.clientHeight === 0) {
      return;
    }
    savedScrollRef.current = {
      sessionId: activeSessionIdRef.current,
      top: scrollEl.scrollTop,
    };

    const distanceFromBottom =
      scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight;
    const activeProgrammatic = programmaticBottomRef.current;
    if (
      activeProgrammatic &&
      activeProgrammatic.sessionId === activeSessionIdRef.current
    ) {
      const maxTop = Math.max(0, scrollEl.scrollHeight - scrollEl.clientHeight);
      const scrolledUpByUser =
        scrollEl.scrollTop < activeProgrammatic.lastScrollTop - 6 &&
        scrollEl.scrollTop < maxTop - 2;
      if (!scrolledUpByUser) {
        isNearBottomRef.current = true;
        setIsNearBottom(true);
        if (!hasNewer) {
          setUnseenBottomCount(0);
        }
        return;
      }
      cancelProgrammaticBottomScroll();
    }

    const nearBottom = distanceFromBottom < 180;
    isNearBottomRef.current = nearBottom;
    setIsNearBottom(nearBottom);
    if (nearBottom && !hasNewer) {
      setUnseenBottomCount(0);
    }

    if (
      scrollEl.scrollTop <= 120 &&
      performance.now() >= anchorSuppressLoadOlderUntilRef.current
    ) {
      void triggerLoadOlder();
    }
    if (hasNewer && distanceFromBottom <= 120) {
      void triggerLoadNewer();
    }
  }, [
    cancelProgrammaticBottomScroll,
    triggerLoadOlder,
    triggerLoadNewer,
    hasNewer,
    isActive,
  ]);

  const handleScrollToBottom = () => {
    if (messages.length === 0) {
      return;
    }
    startProgrammaticBottomScroll(activeSessionIdRef.current);
  };

  const wxamBadge = accountContext
    ? getViewerWxamBadgeMeta(accountContext)
    : null;

  const activeVoiceMessage = useMemo(() => {
    if (!voiceState.activeKey) {
      return null;
    }
    return (
      messages.find(
        (m) =>
          m.content.type === "voice" &&
          getViewerMessageKey(m) === voiceState.activeKey,
      ) ?? null
    );
  }, [messages, voiceState.activeKey]);

  const nextVoiceMessage = useMemo(() => {
    if (!voiceState.activeKey) {
      return null;
    }
    return findNextVoiceMessage(messages, voiceState.activeKey);
  }, [messages, voiceState.activeKey]);

  const activeVoiceDuration = useMemo(() => {
    if (!activeVoiceMessage || activeVoiceMessage.content.type !== "voice") {
      return 0;
    }
    if (voiceState.durationSec > 0) {
      return voiceState.durationSec;
    }
    const ms = activeVoiceMessage.content.length_ms;
    return typeof ms === "number" && ms > 0 ? ms / 1000 : 0;
  }, [activeVoiceMessage, voiceState.durationSec]);

  if (!session) {
    return (
      <section
        aria-label="未打开会话"
        className="flex flex-1 flex-col items-center justify-center bg-background p-8 select-none"
      >
        <svg
          viewBox="0 0 96 96"
          className="h-24 w-24 text-foreground opacity-[0.09] dark:opacity-[0.12]"
          aria-hidden="true"
        >
          {/* 前层 ChatFolio 气泡页（含右上书签角标） */}
          <path
            d="M20 16 H47 V32.5 L53 28 L59 32.5 V16 H62 A8 8 0 0 1 70 24 V52 A8 8 0 0 1 62 60 H35 L23.5 70.8 C22.3 71.9 20.5 71 20.5 69.4 V60 H20 A8 8 0 0 1 12 52 V24 A8 8 0 0 1 20 16 Z"
            fill="currentColor"
          />
          {/* 中层叠页露边（不重叠的右下 L 形圆角描边） */}
          <path
            d="M76 28 V58 A8 8 0 0 1 68 66 H38"
            fill="none"
            stroke="currentColor"
            strokeWidth="4"
            strokeLinecap="round"
            strokeLinejoin="round"
            strokeOpacity="0.72"
          />
          {/* 底层叠页露边（不重叠的右下 L 形圆角描边） */}
          <path
            d="M82 35 V64 A8 8 0 0 1 74 72 H45"
            fill="none"
            stroke="currentColor"
            strokeWidth="4"
            strokeLinecap="round"
            strokeLinejoin="round"
            strokeOpacity="0.45"
          />
        </svg>
      </section>
    );
  }

  return (
    <section
      aria-label="聊天消息流"
      className="relative flex min-w-0 flex-1 flex-col min-h-0 bg-background"
    >
      {/* 会话顶栏 */}
      <header className="flex shrink-0 items-center justify-between gap-3 border-b bg-card/40 px-4 py-2.5">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <h2 className="truncate text-sm font-semibold">
              {formatSessionDisplayTitle(session)}
            </h2>
            {session.is_group && (
              <Badge variant="secondary" className="gap-1 text-[10px]">
                <Users className="h-3 w-3" />
                <span>群聊</span>
              </Badge>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {accountContext && wxamBadge && (
            <Badge
              variant={wxamBadge.variant}
              className="hidden text-[10px] lg:inline-flex"
            >
              {wxamBadge.label}
            </Badge>
          )}
          <Button
            variant="ghost"
            size="sm"
            disabled={isLoadingInitial}
            onClick={() => {
              shouldScrollToBottomRef.current = true;
              isNearBottomRef.current = true;
              setUnseenBottomCount(0);
              onClearAnchorNewMessages?.();
              onRefreshSession();
            }}
            className="h-7 px-2 text-xs"
            title="重新加载当前会话最新消息"
          >
            <RefreshCw
              className={cn(
                "h-3.5 w-3.5",
                isLoadingInitial && "animate-spin",
              )}
            />
          </Button>
        </div>
      </header>

      {/* 吸顶语音播放控制条 */}
      {activeVoiceMessage && (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b bg-primary/5 px-4 py-1.5 text-xs">
          <div className="flex min-w-0 items-center gap-2">
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-6 w-6 shrink-0"
              disabled={voiceState.loadingKey === voiceState.activeKey}
              onClick={() => onToggleVoice(activeVoiceMessage)}
              title={voiceState.isPlaying ? "暂停语音" : "继续播放语音"}
              aria-label={voiceState.isPlaying ? "暂停语音" : "继续播放语音"}
            >
              {voiceState.loadingKey === voiceState.activeKey ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : voiceState.isPlaying ? (
                <Pause className="h-3.5 w-3.5" />
              ) : (
                <Play className="h-3.5 w-3.5" />
              )}
            </Button>
            <Volume2
              className={cn(
                "h-3.5 w-3.5 shrink-0 text-primary",
                voiceState.isPlaying && "animate-pulse",
              )}
            />
            <span className="max-w-32 truncate font-medium">
              {activeVoiceMessage.sender_name || activeVoiceMessage.sender_id}
            </span>
          </div>

          <div className="flex min-w-[160px] flex-1 items-center gap-2">
            <input
              type="range"
              min={0}
              max={activeVoiceDuration > 0 ? activeVoiceDuration : 1}
              step={0.05}
              value={
                activeVoiceDuration > 0
                  ? Math.min(voiceState.currentTimeSec, activeVoiceDuration)
                  : 0
              }
              disabled={
                activeVoiceDuration <= 0 ||
                voiceState.loadingKey === voiceState.activeKey
              }
              aria-label="吸顶语音进度控制"
              onChange={(e) =>
                onSeekVoice(activeVoiceMessage, Number(e.target.value))
              }
              className="h-1.5 w-full cursor-pointer accent-primary disabled:opacity-45"
            />
            <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
              {formatVoiceTimeSec(voiceState.currentTimeSec)} /{" "}
              {formatVoiceTimeSec(activeVoiceDuration)}
            </span>
          </div>

          <div className="flex shrink-0 items-center gap-1 text-[11px]">
            <button
              type="button"
              onClick={() =>
                onChangeVoiceRate(getNextPlaybackRate(voiceState.playbackRate))
              }
              className={cn(
                "inline-flex cursor-pointer items-center gap-1 rounded border px-1.5 py-0.5 font-mono transition hover:bg-accent",
                voiceState.playbackRate !== 1 &&
                  "border-primary/60 bg-primary/15 text-primary font-semibold",
              )}
              title="切换语音播放倍速"
            >
              <Gauge className="h-3 w-3" />
              <span>{voiceState.playbackRate}x</span>
            </button>

            <button
              type="button"
              onClick={onToggleVoiceAutoPlay}
              className={cn(
                "inline-flex cursor-pointer items-center gap-1 rounded border px-1.5 py-0.5 transition hover:bg-accent",
                voiceState.autoPlayNext
                  ? "border-primary/60 bg-primary/15 text-primary font-medium"
                  : "text-muted-foreground",
              )}
              title="切换自动连播下一条语音"
            >
              <ListMusic className="h-3 w-3" />
              <span>连播</span>
            </button>

            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-6 w-6"
              disabled={!nextVoiceMessage}
              onClick={onPlayNextVoice}
              title="播放下一条语音"
              aria-label="播放下一条语音"
            >
              <SkipForward className="h-3.5 w-3.5" />
            </Button>

            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-6 w-6"
              disabled={voiceState.savingKey === voiceState.activeKey}
              onClick={() => onSaveVoiceWav(activeVoiceMessage)}
              title="另存当前语音 WAV"
              aria-label="另存当前语音 WAV"
            >
              {voiceState.savingKey === voiceState.activeKey ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Download className="h-3.5 w-3.5" />
              )}
            </Button>

            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="h-6 w-6"
              onClick={onStopVoice}
              title="停止语音播放"
              aria-label="停止语音播放"
            >
              <X className="h-3.5 w-3.5" />
            </Button>
          </div>
        </div>
      )}

      {/* 锚点未精确命中提示条 */}
      {anchorNotFoundNotice && (
        <div className="shrink-0 border-b border-amber-500/30 bg-amber-500/10 px-4 py-1.5 text-[11px] text-amber-800 dark:text-amber-200">
          未精确匹配到原记录，已为您展示最接近该时间点的聊天上下文。
        </div>
      )}

      {/* 虚拟消息流主体 */}
      <div
        ref={scrollRef}
        onScroll={handleScroll}
        onWheel={(e) => {
          userScrolledAfterAnchorRef.current = true;
          if (e.deltaY < 0) {
            cancelProgrammaticBottomScroll();
          }
        }}
        onPointerDown={(e) => {
          userScrolledAfterAnchorRef.current = true;
          if (e.target === e.currentTarget) {
            cancelProgrammaticBottomScroll();
          }
        }}
        onKeyDown={(e) => {
          if (
            e.key === "ArrowUp" ||
            e.key === "PageUp" ||
            e.key === "Home"
          ) {
            userScrolledAfterAnchorRef.current = true;
            cancelProgrammaticBottomScroll();
          }
        }}
        className="font-chat-stream flex-1 overflow-x-hidden overflow-y-auto min-h-0"
      >
        {/* 顶部历史状态条 */}
        <div className="flex items-center justify-center py-2.5 text-xs text-muted-foreground">
          {isLoadingOlder ? (
            <span className="inline-flex items-center gap-1.5">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>正在加载更早历史消息...</span>
            </span>
          ) : hasMore ? (
            <button
              type="button"
              onClick={() => void triggerLoadOlder()}
              className="cursor-pointer rounded-md px-2.5 py-1 text-[11px] hover:bg-accent hover:text-foreground"
            >
              向上滚动或点击加载更早消息
            </button>
          ) : messages.length > 0 ? (
            <span className="text-[11px] opacity-75">已加载全部历史消息</span>
          ) : null}
        </div>

        {loadError && (
          <div className="mx-4 mb-3 rounded-lg border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
            <div className="font-medium">
              [{loadError.code}] {loadError.message}
            </div>
            {loadError.hint && (
              <div className="mt-0.5 opacity-90">{loadError.hint}</div>
            )}
          </div>
        )}

        {isLoadingInitial && messages.length === 0 ? (
          <div className="flex h-64 items-center justify-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            <span>正在按时间线游标读取消息...</span>
          </div>
        ) : messages.length === 0 ? (
          <div className="flex h-64 items-center justify-center text-xs text-muted-foreground">
            当前会话暂无可显示的消息记录。
          </div>
        ) : (
          <div
            style={{
              height: `${virtualizer.getTotalSize()}px`,
              width: "100%",
              position: "relative",
            }}
          >
            {virtualizer.getVirtualItems().map((virtualItem) => {
              const msg = messages[virtualItem.index];
              if (!msg) {
                return null;
              }
              const msgKey = getViewerMessageKey(msg);
              const isHighlighted = msgKey === activeHighlightKey;
              return (
                <div
                  key={virtualItem.key}
                  data-index={virtualItem.index}
                  ref={virtualizer.measureElement}
                  className={cn(
                    "transition-colors duration-500",
                    isHighlighted &&
                      "bg-amber-500/15 ring-2 ring-inset ring-amber-500/60 dark:bg-amber-400/15 dark:ring-amber-400/60",
                  )}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    transform: `translateY(${virtualItem.start}px)`,
                  }}
                >
                  <MessageBubble
                    message={msg}
                    isGroupSession={session.is_group}
                    isLiveArrived={Boolean(liveArrivedKeys?.has(msgKey))}
                    mediaLoader={mediaLoader}
                    avatarPool={avatarPool}
                    missingAvatars={missingAvatars}
                    accountGeneration={accountGeneration}
                    voiceState={voiceState}
                    onToggleVoice={onToggleVoice}
                    onSeekVoice={onSeekVoice}
                    onChangeVoiceRate={onChangeVoiceRate}
                    onToggleVoiceAutoPlay={onToggleVoiceAutoPlay}
                    onSaveVoiceWav={onSaveVoiceWav}
                    onOpenDetail={onOpenDetail}
                    onOpenLightboxItem={onOpenLightboxItem}
                    onPlayVideo={onPlayVideo}
                    onAccountBusy={onAccountBusy}
                  />
                </div>
              );
            })}
          </div>
        )}

        {/* 历史锚点模式底部更新消息加载条 */}
        {hasNewer && messages.length > 0 && (
          <div className="flex items-center justify-center py-3 text-xs text-muted-foreground">
            {isLoadingNewer ? (
              <span className="inline-flex items-center gap-1.5">
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                <span>正在加载更新消息...</span>
              </span>
            ) : (
              <button
                type="button"
                onClick={() => void triggerLoadNewer()}
                className="cursor-pointer rounded-md px-2.5 py-1 text-[11px] hover:bg-accent hover:text-foreground"
              >
                向下滚动或点击加载更新消息
              </button>
            )}
          </div>
        )}
      </div>

      {/* 实时新消息提示胶囊 / 历史锚点回到最新 / 非吸底回到底部 */}
      {(() => {
        const totalUnseenNew = hasNewer
          ? anchorNewMessageCount
          : unseenBottomCount;
        if (messages.length === 0) {
          return null;
        }
        if (totalUnseenNew > 0) {
          return (
            <Button
              size="sm"
              onClick={() => {
                if (hasNewer) {
                  shouldScrollToBottomRef.current = true;
                  isNearBottomRef.current = true;
                  onClearAnchorNewMessages?.();
                  onReturnToLatest?.();
                } else {
                  handleScrollToBottom();
                }
              }}
              className="absolute right-5 bottom-5 z-20 gap-1.5 rounded-full font-sans tabular-nums shadow-md"
            >
              <ArrowDown className="h-3.5 w-3.5" />
              <span>有 {totalUnseenNew} 条新消息</span>
            </Button>
          );
        }
        if (hasNewer) {
          return (
            <Button
              size="sm"
              onClick={() => {
                shouldScrollToBottomRef.current = true;
                isNearBottomRef.current = true;
                onClearAnchorNewMessages?.();
                onReturnToLatest?.();
              }}
              className="absolute right-5 bottom-5 z-20 gap-1.5 rounded-full font-sans shadow-md"
            >
              <ArrowDown className="h-3.5 w-3.5" />
              <span>回到最新消息</span>
            </Button>
          );
        }
        if (!isNearBottom) {
          return (
            <Button
              size="sm"
              variant="secondary"
              onClick={handleScrollToBottom}
              className="absolute right-5 bottom-5 z-20 gap-1.5 rounded-full border font-sans shadow-md"
            >
              <ArrowDown className="h-3.5 w-3.5" />
              <span>回到底部</span>
            </Button>
          );
        }
        return null;
      })()}
    </section>
  );
}
