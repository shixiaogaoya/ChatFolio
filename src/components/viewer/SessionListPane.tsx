import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowLeft,
  ChevronRight,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  getDeterministicAvatarTone,
  resolveSystemAvatarKind,
  SystemAvatarIcon,
  type SystemAvatarKind,
} from "@/components/viewer/SystemAvatarIcon";
import {
  formatSessionDisplayTitle,
  formatSessionTime,
  getAvatarInitials,
  useLazyAvatar,
  type ViewerMediaLoader,
} from "@/components/viewer/viewerUtils";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import type {
  AppError,
  BlobUrlPool,
  ViewerSessionDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface SessionListPaneProps {
  isActive?: boolean;
  sessions: ViewerSessionDto[];
  selectedSessionId: string | null;
  unreadSessionIds?: Set<string>;
  searchQuery: string;
  isLoading: boolean;
  mediaLoader: ViewerMediaLoader;
  avatarPool: BlobUrlPool;
  missingAvatars: Set<string>;
  accountGeneration: number;
  onSearchChange: (query: string) => void;
  onSelectSession: (sessionId: string) => void;
  onRefreshSessions: () => void;
  onAccountBusy?: (err: AppError) => void;
}

function SessionRow({
  session,
  selected,
  hasUnread,
  mediaLoader,
  avatarPool,
  missingAvatars,
  accountGeneration,
  onSelect,
  onAccountBusy,
}: {
  session: ViewerSessionDto;
  selected: boolean;
  hasUnread?: boolean;
  mediaLoader: ViewerMediaLoader;
  avatarPool: BlobUrlPool;
  missingAvatars: Set<string>;
  accountGeneration: number;
  onSelect: () => void;
  onAccountBusy?: (err: AppError) => void;
}) {
  const { targetRef, avatarUrl } = useLazyAvatar({
    username: session.session_id,
    enabled: session.has_avatar,
    avatarPool,
    missingAvatars,
    mediaLoader,
    accountGeneration,
    onAccountBusy,
  });
  const [avatarLoadFailed, setAvatarLoadFailed] = useState(false);

  useEffect(() => {
    setAvatarLoadFailed(false);
  }, [avatarUrl, session.session_id]);

  const displayTitle = formatSessionDisplayTitle(session);
  const systemKind = resolveSystemAvatarKind(session.session_id);
  const tone = getDeterministicAvatarTone(session.session_id);

  return (
    <button
      type="button"
      onClick={onSelect}
      aria-pressed={selected}
      title={selected ? "再次点击关闭当前会话" : undefined}
      className={cn(
        "flex h-full w-full cursor-pointer items-center gap-3 border-b border-border/50 px-3 py-2.5 text-left transition-colors",
        selected
          ? "bg-accent text-accent-foreground"
          : "hover:bg-accent/50 text-foreground",
      )}
    >
      <div className="relative shrink-0">
        <div
          ref={targetRef}
          className={cn(
            "flex h-10 w-10 items-center justify-center overflow-hidden rounded-lg border text-xs font-semibold",
            avatarUrl && !avatarLoadFailed
              ? "bg-muted"
              : systemKind
                ? "border-transparent bg-transparent"
                : session.is_group
                  ? "border-border/70 bg-transparent"
                  : cn("border-transparent", tone.bgClass, tone.textClass),
          )}
        >
          {avatarUrl && !avatarLoadFailed ? (
            <img
              src={avatarUrl}
              alt={displayTitle}
              className="h-full w-full object-cover"
              onError={() => setAvatarLoadFailed(true)}
            />
          ) : systemKind ? (
            <SystemAvatarIcon kind={systemKind} className="h-full w-full" />
          ) : session.is_group ? (
            <SystemAvatarIcon kind="group_fallback" className="h-full w-full" />
          ) : (
            <span>{getAvatarInitials(displayTitle)}</span>
          )}
        </div>
        {hasUnread && !selected && (
          <span
            aria-label="有新同步消息"
            title="有新同步消息"
            className="absolute -top-0.5 -right-0.5 h-2.5 w-2.5 rounded-full bg-primary ring-2 ring-background"
          />
        )}
      </div>

      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-[15px] font-medium">{displayTitle}</span>
            {session.is_group && (
              <Badge
                variant="secondary"
                className="shrink-0 px-1.5 py-0 text-[10px]"
              >
                群聊
              </Badge>
            )}
          </div>
          <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
            {formatSessionTime(session.last_timestamp)}
          </span>
        </div>

        <div className="truncate text-[13px] text-muted-foreground min-h-[1.15rem]">
          {session.last_message_preview
            ? renderWechatTextWithEmoticons(session.last_message_preview)
            : ""}
        </div>
      </div>
    </button>
  );
}

type FolderKind = "folded" | "service" | "subscription";

const FOLDER_META: Record<
  FolderKind,
  {
    key: string;
    title: string;
    avatarKind: SystemAvatarKind;
  }
> = {
  folded: {
    key: "__fold_group__",
    title: "折叠的聊天",
    avatarKind: "folded_group",
  },
  service: {
    key: "__service_group__",
    title: "服务号",
    avatarKind: "service_group",
  },
  subscription: {
    key: "__subscription_group__",
    title: "订阅号消息",
    avatarKind: "subscription_group",
  },
};

type SessionListEntry =
  | {
      kind: "session";
      key: string;
      session: ViewerSessionDto;
    }
  | {
      kind: "folder_group";
      key: string;
      folder: FolderKind;
      title: string;
      avatarKind: SystemAvatarKind;
      count: number;
      latestTitle: string;
      latestPreview: string | null;
      lastTimestamp: number;
    };

function buildFolderGroupEntry(
  folder: FolderKind,
  items: ViewerSessionDto[],
): Extract<SessionListEntry, { kind: "folder_group" }> {
  const meta = FOLDER_META[folder];
  const latest = items.reduce((best, cur) =>
    cur.last_timestamp > best.last_timestamp ? cur : best,
  );
  return {
    kind: "folder_group",
    key: meta.key,
    folder,
    title: meta.title,
    avatarKind: meta.avatarKind,
    count: items.length,
    latestTitle: formatSessionDisplayTitle(latest),
    latestPreview: latest.last_message_preview,
    lastTimestamp: latest.last_timestamp,
  };
}

function FolderGroupRow({
  entry,
  hasUnread,
  onOpenFolder,
}: {
  entry: Extract<SessionListEntry, { kind: "folder_group" }>;
  hasUnread?: boolean;
  onOpenFolder: (folder: FolderKind) => void;
}) {
  const previewText = entry.latestPreview
    ? `${entry.latestTitle}: ${entry.latestPreview}`
    : entry.latestTitle;

  return (
    <button
      type="button"
      onClick={() => onOpenFolder(entry.folder)}
      className="flex h-full w-full cursor-pointer items-center gap-3 border-b border-border/50 px-3 py-2.5 text-left text-foreground transition-colors hover:bg-accent/50"
    >
      <div className="relative shrink-0">
        <SystemAvatarIcon
          kind={entry.avatarKind}
          className="h-10 w-10 overflow-hidden rounded-lg"
        />
        {hasUnread && (
          <span
            aria-label="分组内有新同步消息"
            title="分组内有新同步消息"
            className="absolute -top-0.5 -right-0.5 h-2.5 w-2.5 rounded-full bg-primary ring-2 ring-background"
          />
        )}
      </div>

      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-[15px] font-medium">{entry.title}</span>
            <Badge
              variant="secondary"
              className="shrink-0 px-1.5 py-0 font-mono text-[10px]"
            >
              {entry.count}
            </Badge>
          </div>
          <div className="flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground">
            <span className="font-mono">
              {formatSessionTime(entry.lastTimestamp)}
            </span>
            <ChevronRight className="h-3.5 w-3.5" />
          </div>
        </div>

        <div className="truncate text-[13px] text-muted-foreground">
          {renderWechatTextWithEmoticons(previewText)}
        </div>
      </div>
    </button>
  );
}

export function SessionListPane({
  isActive = true,
  sessions,
  selectedSessionId,
  unreadSessionIds,
  searchQuery,
  isLoading,
  mediaLoader,
  avatarPool,
  missingAvatars,
  accountGeneration,
  onSearchChange,
  onSelectSession,
  onRefreshSessions,
  onAccountBusy,
}: SessionListPaneProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const savedScrollTopRef = useRef(0);
  const wasActiveRef = useRef(isActive);
  const [activeFolder, setActiveFolder] = useState<FolderKind | null>(null);

  const { foldedSessions, serviceSessions, subscriptionSessions, topSessions } =
    useMemo(() => {
      const folded: ViewerSessionDto[] = [];
      const service: ViewerSessionDto[] = [];
      const subscription: ViewerSessionDto[] = [];
      const rawTop: ViewerSessionDto[] = [];

      for (const item of sessions) {
        if (item.is_folded || item.session_kind === "folded_group") {
          folded.push(item);
        } else if (item.session_kind === "service_account") {
          service.push(item);
        } else if (item.session_kind === "subscription_account") {
          subscription.push(item);
        } else {
          rawTop.push(item);
        }
      }

      const filteredTop =
        subscription.length > 0
          ? rawTop.filter(
              (item) =>
                item.session_id.trim().toLowerCase() !== "brandsessionholder",
            )
          : rawTop;

      return {
        foldedSessions: folded,
        serviceSessions: service,
        subscriptionSessions: subscription,
        topSessions: filteredTop,
      };
    }, [sessions]);

  const activeFolderSessions = useMemo(() => {
    if (activeFolder === "folded") return foldedSessions;
    if (activeFolder === "service") return serviceSessions;
    if (activeFolder === "subscription") return subscriptionSessions;
    return [];
  }, [activeFolder, foldedSessions, serviceSessions, subscriptionSessions]);

  useEffect(() => {
    if (activeFolder && activeFolderSessions.length === 0) {
      setActiveFolder(null);
    }
  }, [activeFolder, activeFolderSessions.length]);

  const trimmedQuery = searchQuery.trim().toLowerCase();

  const displayEntries = useMemo<SessionListEntry[]>(() => {
    if (trimmedQuery) {
      return sessions
        .filter((item) => {
          const displayTitle = formatSessionDisplayTitle(item);
          return (
            displayTitle.toLowerCase().includes(trimmedQuery) ||
            item.title.toLowerCase().includes(trimmedQuery) ||
            item.session_id.toLowerCase().includes(trimmedQuery) ||
            (item.last_message_preview?.toLowerCase().includes(trimmedQuery) ??
              false)
          );
        })
        .map((session) => ({
          kind: "session",
          key: session.session_id,
          session,
        }));
    }

    if (activeFolder) {
      return activeFolderSessions.map((session) => ({
        kind: "session",
        key: session.session_id,
        session,
      }));
    }

    const folderEntries: Extract<SessionListEntry, { kind: "folder_group" }>[] =
      [];
    if (foldedSessions.length > 0) {
      folderEntries.push(buildFolderGroupEntry("folded", foldedSessions));
    }
    if (serviceSessions.length > 0) {
      folderEntries.push(buildFolderGroupEntry("service", serviceSessions));
    }
    if (subscriptionSessions.length > 0) {
      folderEntries.push(
        buildFolderGroupEntry("subscription", subscriptionSessions),
      );
    }

    if (folderEntries.length === 0) {
      return topSessions.map((session) => ({
        kind: "session",
        key: session.session_id,
        session,
      }));
    }

    folderEntries.sort((a, b) => b.lastTimestamp - a.lastTimestamp);

    const out: SessionListEntry[] = [];
    let folderIdx = 0;
    for (const session of topSessions) {
      while (
        folderIdx < folderEntries.length &&
        folderEntries[folderIdx].lastTimestamp >= session.last_timestamp
      ) {
        out.push(folderEntries[folderIdx]);
        folderIdx += 1;
      }
      out.push({
        kind: "session",
        key: session.session_id,
        session,
      });
    }
    while (folderIdx < folderEntries.length) {
      out.push(folderEntries[folderIdx]);
      folderIdx += 1;
    }
    return out;
  }, [
    sessions,
    topSessions,
    foldedSessions,
    serviceSessions,
    subscriptionSessions,
    activeFolder,
    activeFolderSessions,
    trimmedQuery,
  ]);

  const virtualizer = useVirtualizer({
    count: displayEntries.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 76,
    getItemKey: (index) => displayEntries[index]?.key ?? index,
    overscan: 8,
  });

  useLayoutEffect(() => {
    const justActivated = !wasActiveRef.current && isActive;
    wasActiveRef.current = isActive;
    if (!justActivated) {
      return;
    }
    const targetTop = savedScrollTopRef.current;
    virtualizer.measure();
    if (scrollRef.current) {
      scrollRef.current.scrollTop = targetTop;
    }
    const rafId = window.requestAnimationFrame(() => {
      virtualizer.measure();
      if (scrollRef.current) {
        scrollRef.current.scrollTop = targetTop;
      }
    });
    return () => window.cancelAnimationFrame(rafId);
  }, [isActive, virtualizer]);

  const headerCount = trimmedQuery
    ? `${displayEntries.length} / ${sessions.length}`
    : activeFolder
      ? `${activeFolderSessions.length}`
      : `${sessions.length}`;

  return (
    <section
      aria-label="会话列表"
      className="flex w-56 shrink-0 flex-col border-r bg-card/35 sm:w-64 lg:w-80 min-h-0"
    >
      <div className="shrink-0 space-y-2 border-b p-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {activeFolder && !trimmedQuery ? (
              <button
                type="button"
                onClick={() => setActiveFolder(null)}
                className="inline-flex cursor-pointer items-center gap-1.5 text-xs font-semibold text-foreground hover:text-primary"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                <span>
                  {FOLDER_META[activeFolder].title} (
                  {activeFolderSessions.length})
                </span>
              </button>
            ) : (
              <>
                <span className="text-xs font-semibold text-foreground">
                  会话
                </span>
                <Badge variant="outline" className="font-mono text-[10px]">
                  {headerCount}
                </Badge>
              </>
            )}
          </div>
          <Button
            variant="ghost"
            size="sm"
            disabled={isLoading}
            onClick={onRefreshSessions}
            className="h-7 px-2 text-xs"
            title="刷新会话列表"
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", isLoading && "animate-spin")}
            />
          </Button>
        </div>

        <div className="relative">
          <Search className="pointer-events-none absolute top-2.5 left-2.5 h-3.5 w-3.5 text-muted-foreground" />
          <Input
            value={searchQuery}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="搜索会话"
            className="h-8 pl-8 pr-7 text-xs"
          />
          {searchQuery && (
            <button
              type="button"
              onClick={() => onSearchChange("")}
              className="absolute top-2 right-2 cursor-pointer text-muted-foreground hover:text-foreground"
              aria-label="清空搜索关键字"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      <div
        ref={scrollRef}
        onScroll={() => {
          const el = scrollRef.current;
          if (isActive && el && el.clientHeight > 0) {
            savedScrollTopRef.current = el.scrollTop;
          }
        }}
        className="flex-1 overflow-y-auto min-h-0"
      >
        {displayEntries.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center p-6 text-center text-xs text-muted-foreground">
            {isLoading ? (
              <span>正在读取会话...</span>
            ) : sessions.length === 0 ? (
              <span>暂无会话记录。</span>
            ) : (
              <span>没有匹配「{searchQuery}」的会话。</span>
            )}
          </div>
        ) : (
          <div
            style={{
              height: `${virtualizer.getTotalSize()}px`,
              width: "100%",
              position: "relative",
            }}
          >
            {virtualizer.getVirtualItems().map((virtualRow) => {
              const entry = displayEntries[virtualRow.index];
              if (!entry) {
                return null;
              }
              return (
                <div
                  key={virtualRow.key}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: `${virtualRow.size}px`,
                    transform: `translateY(${virtualRow.start}px)`,
                  }}
                >
                  {entry.kind === "folder_group" ? (
                    <FolderGroupRow
                      entry={entry}
                      hasUnread={Boolean(
                        unreadSessionIds &&
                          (entry.folder === "folded"
                            ? foldedSessions
                            : entry.folder === "service"
                              ? serviceSessions
                              : subscriptionSessions
                          ).some(
                            (item) =>
                              item.session_id !== selectedSessionId &&
                              unreadSessionIds.has(item.session_id),
                          ),
                      )}
                      onOpenFolder={(folder) => setActiveFolder(folder)}
                    />
                  ) : (
                    <SessionRow
                      session={entry.session}
                      selected={entry.session.session_id === selectedSessionId}
                      hasUnread={Boolean(
                        unreadSessionIds?.has(entry.session.session_id),
                      )}
                      mediaLoader={mediaLoader}
                      avatarPool={avatarPool}
                      missingAvatars={missingAvatars}
                      accountGeneration={accountGeneration}
                      onSelect={() => onSelectSession(entry.session.session_id)}
                      onAccountBusy={onAccountBusy}
                    />
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
}
