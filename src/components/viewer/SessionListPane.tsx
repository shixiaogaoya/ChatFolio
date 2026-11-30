import { useVirtualizer } from "@tanstack/react-virtual";
import {
  Archive,
  ArrowLeft,
  ChevronRight,
  RefreshCw,
  Search,
  Users,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  formatSessionDisplayTitle,
  formatSessionTime,
  getAvatarInitials,
  useLazyAvatar,
  type ViewerMediaLoader,
} from "@/components/viewer/viewerUtils";
import type {
  AppError,
  BlobUrlPool,
  ViewerSessionDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface SessionListPaneProps {
  sessions: ViewerSessionDto[];
  selectedSessionId: string | null;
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
  mediaLoader,
  avatarPool,
  missingAvatars,
  accountGeneration,
  onSelect,
  onAccountBusy,
}: {
  session: ViewerSessionDto;
  selected: boolean;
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

  return (
    <button
      type="button"
      onClick={onSelect}
      className={cn(
        "flex h-full w-full cursor-pointer items-center gap-3 border-b border-border/50 px-3 py-2.5 text-left transition-colors",
        selected
          ? "bg-accent text-accent-foreground"
          : "hover:bg-accent/50 text-foreground",
      )}
    >
      <div
        ref={targetRef}
        className={cn(
          "flex h-10 w-10 shrink-0 items-center justify-center overflow-hidden rounded-lg border text-xs font-semibold",
          session.is_group
            ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/25"
            : "bg-muted text-muted-foreground",
        )}
      >
        {avatarUrl && !avatarLoadFailed ? (
          <img
            src={avatarUrl}
            alt={displayTitle}
            className="h-full w-full object-cover"
            onError={() => setAvatarLoadFailed(true)}
          />
        ) : session.is_group ? (
          <Users className="h-4 w-4" />
        ) : (
          <span>{getAvatarInitials(displayTitle)}</span>
        )}
      </div>

      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-sm font-medium">{displayTitle}</span>
            {session.is_group && (
              <Badge
                variant="secondary"
                className="shrink-0 px-1.5 py-0 text-[10px]"
              >
                群聊
              </Badge>
            )}
          </div>
          <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
            {formatSessionTime(session.last_timestamp)}
          </span>
        </div>

        <div className="truncate text-xs text-muted-foreground min-h-[1rem]">
          {session.last_message_preview || ""}
        </div>
      </div>
    </button>
  );
}

type SessionListEntry =
  | {
      kind: "session";
      key: string;
      session: ViewerSessionDto;
    }
  | {
      kind: "fold_group";
      key: "__fold_group__";
      foldedCount: number;
      latestTitle: string;
      latestPreview: string | null;
      lastTimestamp: number;
    };

function FoldGroupRow({
  entry,
  onOpenFolded,
}: {
  entry: Extract<SessionListEntry, { kind: "fold_group" }>;
  onOpenFolded: () => void;
}) {
  const previewText = entry.latestPreview
    ? `${entry.latestTitle}: ${entry.latestPreview}`
    : entry.latestTitle;

  return (
    <button
      type="button"
      onClick={onOpenFolded}
      className="flex h-full w-full cursor-pointer items-center gap-3 border-b border-border/50 px-3 py-2.5 text-left text-foreground transition-colors hover:bg-accent/50"
    >
      <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-amber-500/25 bg-amber-500/10 text-amber-700 dark:text-amber-300">
        <Archive className="h-4 w-4" />
      </div>

      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-sm font-medium">折叠的聊天</span>
            <Badge
              variant="secondary"
              className="shrink-0 px-1.5 py-0 font-mono text-[10px]"
            >
              {entry.foldedCount}
            </Badge>
          </div>
          <div className="flex shrink-0 items-center gap-1 text-[10px] text-muted-foreground">
            <span className="font-mono">
              {formatSessionTime(entry.lastTimestamp)}
            </span>
            <ChevronRight className="h-3.5 w-3.5" />
          </div>
        </div>

        <div className="truncate text-xs text-muted-foreground">
          {previewText}
        </div>
      </div>
    </button>
  );
}

export function SessionListPane({
  sessions,
  selectedSessionId,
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
  const [showFolded, setShowFolded] = useState(false);

  const foldedSessions = useMemo(
    () => sessions.filter((item) => item.is_folded),
    [sessions],
  );

  useEffect(() => {
    if (showFolded && foldedSessions.length === 0) {
      setShowFolded(false);
    }
  }, [showFolded, foldedSessions.length]);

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

    if (showFolded) {
      return foldedSessions.map((session) => ({
        kind: "session",
        key: session.session_id,
        session,
      }));
    }

    const normalSessions = sessions.filter((item) => !item.is_folded);
    if (foldedSessions.length === 0) {
      return normalSessions.map((session) => ({
        kind: "session",
        key: session.session_id,
        session,
      }));
    }

    const latestFolded = foldedSessions.reduce((best, cur) =>
      cur.last_timestamp > best.last_timestamp ? cur : best,
    );
    const foldEntry: Extract<SessionListEntry, { kind: "fold_group" }> = {
      kind: "fold_group",
      key: "__fold_group__",
      foldedCount: foldedSessions.length,
      latestTitle: formatSessionDisplayTitle(latestFolded),
      latestPreview: latestFolded.last_message_preview,
      lastTimestamp: latestFolded.last_timestamp,
    };

    const out: SessionListEntry[] = [];
    let insertedFold = false;
    for (const session of normalSessions) {
      if (!insertedFold && foldEntry.lastTimestamp >= session.last_timestamp) {
        out.push(foldEntry);
        insertedFold = true;
      }
      out.push({
        kind: "session",
        key: session.session_id,
        session,
      });
    }
    if (!insertedFold) {
      out.push(foldEntry);
    }
    return out;
  }, [sessions, foldedSessions, showFolded, trimmedQuery]);

  const virtualizer = useVirtualizer({
    count: displayEntries.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 68,
    getItemKey: (index) => displayEntries[index]?.key ?? index,
    overscan: 8,
  });

  const headerCount = trimmedQuery
    ? `${displayEntries.length} / ${sessions.length}`
    : showFolded
      ? `${foldedSessions.length}`
      : `${sessions.length}`;

  return (
    <section
      aria-label="会话列表"
      className="flex w-72 shrink-0 flex-col border-r bg-card/35 lg:w-80 min-h-0"
    >
      <div className="shrink-0 space-y-2 border-b p-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {showFolded && !trimmedQuery ? (
              <button
                type="button"
                onClick={() => setShowFolded(false)}
                className="inline-flex cursor-pointer items-center gap-1.5 text-xs font-semibold text-foreground hover:text-primary"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                <span>折叠的聊天 ({foldedSessions.length})</span>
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

      <div ref={scrollRef} className="flex-1 overflow-y-auto min-h-0">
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
                  {entry.kind === "fold_group" ? (
                    <FoldGroupRow
                      entry={entry}
                      onOpenFolded={() => setShowFolded(true)}
                    />
                  ) : (
                    <SessionRow
                      session={entry.session}
                      selected={entry.session.session_id === selectedSessionId}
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
