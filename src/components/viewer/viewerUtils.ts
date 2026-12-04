import { useEffect, useRef, useState } from "react";
import {
  type AppError,
  type BlobUrlPool,
  type FfmpegSource,
  parseAppError,
  type ResolvedMediaDto,
  resolveViewerFfmpegSource,
  type ViewerAccountContextDto,
  type ViewerForwardedItemDto,
  type ViewerMessageDto,
  type ViewerSessionDto,
} from "@/lib/tauri";

export function getViewerWxamBadgeMeta(
  accountContext:
    | Pick<ViewerAccountContextDto, "ffmpeg_source" | "has_ffmpeg_configured">
    | null
    | undefined,
): {
  source: FfmpegSource;
  variant: "secondary";
  label: string;
} | null {
  const source = resolveViewerFfmpegSource(accountContext);
  if (
    source === "sidecar" ||
    source === "custom" ||
    source === "system_path"
  ) {
    return null;
  }
  return {
    source: "none",
    variant: "secondary",
    label: "部分动图仅显示缩略图",
  };
}

export function getViewerMessageKey(msg: ViewerMessageDto): string {
  return `${msg.shard}:${msg.local_id}:${msg.server_id}`;
}

export function formatSessionTime(unixSec: number): string {
  if (!Number.isFinite(unixSec) || unixSec <= 0) {
    return "";
  }
  const date = new Date(unixSec * 1000);
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();

  if (sameDay) {
    return date.toLocaleTimeString("zh-CN", {
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
  }
  if (date.getFullYear() === now.getFullYear()) {
    return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
  }
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

export function formatMessageTime(unixSec: number): string {
  if (!Number.isFinite(unixSec) || unixSec <= 0) {
    return "未知时间";
  }
  const date = new Date(unixSec * 1000);
  const yyyy = date.getFullYear();
  const mm = String(date.getMonth() + 1).padStart(2, "0");
  const dd = String(date.getDate()).padStart(2, "0");
  const hh = String(date.getHours()).padStart(2, "0");
  const min = String(date.getMinutes()).padStart(2, "0");
  const sec = String(date.getSeconds()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd} ${hh}:${min}:${sec}`;
}

export function formatByteSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "未知大小";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatDurationMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms <= 0) {
    return '1"';
  }
  const sec = ms / 1000;
  if (sec < 10) {
    return `${sec.toFixed(1)}"`;
  }
  return `${Math.round(sec)}"`;
}

export function formatDurationSec(sec: number | null | undefined): string {
  if (sec === null || sec === undefined || !Number.isFinite(sec) || sec < 0) {
    return "未知时长";
  }
  const total = Math.round(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function getAvatarInitials(name: string): string {
  const trimmed = name.trim();
  if (!trimmed) {
    return "?";
  }
  const firstChar = Array.from(trimmed)[0];
  return firstChar ? firstChar.toUpperCase() : "?";
}

const BUILTIN_SYSTEM_SESSION_TITLES: Readonly<Record<string, string>> = {
  brandsessionholder: "订阅号消息",
  brandservicesessionholder: "服务号",
  notifymessage: "服务通知",
  filehelper: "文件传输助手",
  weixin: "微信团队",
  wa_app_kefu_message: "小程序客服",
  opencustomerservicemsg: "客服消息",
  weixingame: "微信游戏",
  newsapp: "腾讯新闻",
  mphelper: "公众平台安全助手",
  fmessage: "朋友推荐消息",
  qmessage: "QQ离线消息",
  qqmail: "QQ邮箱提醒",
  floatbottle: "漂流瓶",
  medianote: "语音记事本",
  tmessage: "系统消息",
};

export function isSystemSessionId(sessionId: string): boolean {
  const lower = sessionId.trim().toLowerCase();
  return (
    Object.prototype.hasOwnProperty.call(BUILTIN_SYSTEM_SESSION_TITLES, lower) ||
    lower === "@placeholder_foldgroup"
  );
}

export function formatSessionDisplayTitle(
  session: Pick<ViewerSessionDto, "session_id" | "title">,
): string {
  const trimmedTitle = session.title.trim();
  if (trimmedTitle && trimmedTitle !== session.session_id) {
    return session.title;
  }
  const mapped =
    BUILTIN_SYSTEM_SESSION_TITLES[session.session_id.toLowerCase()];
  if (mapped) {
    return mapped;
  }
  return session.title || session.session_id;
}

export const VOICE_PLAYBACK_RATES = [1, 1.25, 1.5, 2] as const;
export type VoicePlaybackRate = (typeof VOICE_PLAYBACK_RATES)[number];

export interface VoicePlaybackState {
  activeKey: string | null;
  activeCacheKey: string | null;
  loadingKey: string | null;
  isPlaying: boolean;
  currentTimeSec: number;
  durationSec: number;
  playbackRate: VoicePlaybackRate;
  autoPlayNext: boolean;
  savingKey: string | null;
  saveNotice: {
    key: string;
    kind: "success" | "info" | "error";
    text: string;
  } | null;
  errorKey: string | null;
  errorMessage: string | null;
}

export function formatVoiceTimeSec(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) {
    return "0:00";
  }
  const rounded = Math.floor(sec);
  const mins = Math.floor(rounded / 60);
  const remSecs = rounded % 60;
  return `${mins}:${remSecs.toString().padStart(2, "0")}`;
}

export function getNextPlaybackRate(
  rate: VoicePlaybackRate,
): VoicePlaybackRate {
  const idx = VOICE_PLAYBACK_RATES.indexOf(rate);
  if (idx < 0) {
    return 1;
  }
  return VOICE_PLAYBACK_RATES[(idx + 1) % VOICE_PLAYBACK_RATES.length];
}

export function findNextVoiceMessage(
  messages: ViewerMessageDto[],
  currentKey: string,
): ViewerMessageDto | null {
  const startIdx = messages.findIndex(
    (item) => getViewerMessageKey(item) === currentKey,
  );
  if (startIdx < 0) {
    return null;
  }
  for (let idx = startIdx + 1; idx < messages.length; idx += 1) {
    if (messages[idx]?.content.type === "voice") {
      return messages[idx];
    }
  }
  return null;
}

export function buildVoiceSaveFileName(
  message: ViewerMessageDto,
  cacheKey: string,
): string {
  const d =
    Number.isFinite(message.timestamp) && message.timestamp > 0
      ? new Date(message.timestamp * 1000)
      : null;
  const pad = (n: number) => n.toString().padStart(2, "0");
  const stamp = d
    ? `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}_${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`
    : cacheKey.slice(0, 8);
  const safeLocalId =
    Number.isFinite(message.local_id) && message.local_id > 0
      ? String(Math.trunc(message.local_id))
      : cacheKey.slice(0, 6);
  return `voice_${stamp}_${safeLocalId}.wav`;
}

export interface ViewerMediaLoader {
  loadImageUrl: (params: {
    md5: string | null;
    localFileStem?: string | null;
    thumbMd5?: string | null;
    recordDataId?: string | null;
    timestamp?: number | null;
    sessionId: string;
    kind: "image" | "emoji";
    variant: "thumb" | "original";
    forceRefresh?: boolean;
    isStale?: () => boolean;
  }) => Promise<{
    url: string | null;
    resolved: ResolvedMediaDto;
    poolKey: string;
  } | null>;
  loadAvatarUrl: (params: {
    username: string;
    isStale?: () => boolean;
  }) => Promise<string | null>;
  retainImage: (poolKey: string) => void;
  releaseImage: (poolKey: string) => void;
}

export interface LightboxMediaItem {
  id: string;
  kind: "image" | "emoji";
  sessionId: string;
  md5: string | null;
  localFileStem: string | null;
  thumbMd5: string | null;
  recordDataId: string | null;
  timestamp: number;
  senderName: string;
  title: string;
  subtitle: string | null;
  caption: string | null;
  width: number | null;
  height: number | null;
  byteLength: number | null;
  suggestedExt: string | null;
}

export function getForwardedSubMediaId(
  msg: ViewerMessageDto,
  pathIndices: number[],
): string {
  return `${getViewerMessageKey(msg)}:fwd:${pathIndices.join("-")}`;
}

export function getMessageLightboxId(msg: ViewerMessageDto): string {
  return `${getViewerMessageKey(msg)}:main`;
}

export function collectForwardedPreviewItems(
  msg: ViewerMessageDto,
  items: ViewerForwardedItemDto[],
  prefix: number[] = [],
  out: { item: ViewerForwardedItemDto; lightboxItem: LightboxMediaItem }[] = [],
): { item: ViewerForwardedItemDto; lightboxItem: LightboxMediaItem }[] {
  items.forEach((item, index) => {
    const currentPath = [...prefix, index];
    const hasLocator = Boolean(item.media_md5 || item.thumb_md5 || item.data_id);
    if ((item.kind === "image" || item.kind === "emoji") && hasLocator) {
      out.push({
        item,
        lightboxItem: {
          id: getForwardedSubMediaId(msg, currentPath),
          kind: item.kind === "emoji" ? "emoji" : "image",
          sessionId: msg.session_id,
          md5: item.media_md5 ?? null,
          localFileStem: null,
          thumbMd5: item.thumb_md5 ?? null,
          recordDataId: item.data_id ?? null,
          timestamp: msg.timestamp,
          senderName: item.sender_name || msg.sender_name || msg.sender_id,
          title: item.kind === "emoji" ? "合并转发 · 表情" : "合并转发 · 图片",
          subtitle: item.timestamp_label || formatMessageTime(msg.timestamp),
          caption: item.summary || null,
          width: null,
          height: null,
          byteLength: item.file_size ?? null,
          suggestedExt: item.media_ext ?? null,
        },
      });
    }
    if (item.children.length > 0) {
      collectForwardedPreviewItems(msg, item.children, currentPath, out);
    }
  });
  return out;
}

export function collectSessionLightboxItems(
  messages: ViewerMessageDto[],
): LightboxMediaItem[] {
  const out: LightboxMediaItem[] = [];
  for (const msg of messages) {
    const c = msg.content;
    if (c.type === "image") {
      if (c.md5 || c.local_file_stem) {
        out.push({
          id: getMessageLightboxId(msg),
          kind: "image",
          sessionId: msg.session_id,
          md5: c.md5,
          localFileStem: c.local_file_stem ?? null,
          thumbMd5: null,
          recordDataId: null,
          timestamp: msg.timestamp,
          senderName: msg.sender_name || msg.sender_id,
          title: "图片原图预览",
          subtitle: formatMessageTime(msg.timestamp),
          caption: null,
          width: null,
          height: null,
          byteLength: c.length,
          suggestedExt: null,
        });
      }
    } else if (c.type === "emoji") {
      if (c.md5 || c.local_cache_key) {
        out.push({
          id: getMessageLightboxId(msg),
          kind: "emoji",
          sessionId: msg.session_id,
          md5: c.md5,
          localFileStem: c.local_cache_key ?? null,
          thumbMd5: null,
          recordDataId: null,
          timestamp: msg.timestamp,
          senderName: msg.sender_name || msg.sender_id,
          title: c.caption || c.card.title || "表情预览",
          subtitle: c.product_id ? `表情包 ${c.product_id}` : formatMessageTime(msg.timestamp),
          caption: c.caption ?? null,
          width: c.width,
          height: c.height,
          byteLength: null,
          suggestedExt: null,
        });
      }
    } else if (c.type === "merged_forward") {
      for (const entry of collectForwardedPreviewItems(msg, c.items)) {
        out.push(entry.lightboxItem);
      }
    }
  }
  return out;
}

export function buildMediaSaveFileName(
  item: LightboxMediaItem,
  cacheKey: string,
  mimeType: string | null | undefined,
): string {
  const extFromCache = cacheKey.split(".").pop()?.toLowerCase();
  const extFromMime = mimeType?.split("/").pop()?.replace("jpeg", "jpg").toLowerCase();
  const ext = extFromCache || extFromMime || item.suggestedExt || "png";
  const prefix = item.kind === "emoji" ? "chatfolio_emoji" : "chatfolio_image";
  const shortId = (item.md5 || item.localFileStem || item.recordDataId || "media")
    .replace(/[^a-zA-Z0-9_-]/g, "")
    .slice(0, 12);
  return `${prefix}_${shortId || "item"}.${ext}`;
}

/**
 * 结合微信 `SessionTable.unread_count` 真实已读态对账前端会话未读红点：
 * - 若微信中 `unread_count <= 0`（已查看/已读）或当前在 ChatFolio 中打开，一律清除红点；
 * - 实时同步期间仅对 `unread_count > 0` 且发生更新或新增的会话打上未读标记。
 */
export function reconcileUnreadSessionIds(params: {
  prevUnread: Set<string>;
  prevSessions: ViewerSessionDto[];
  nextSessions: ViewerSessionDto[];
  activeSessionId: string | null;
  isLiveUpdate: boolean;
  allowNewSessionMark?: boolean;
}): Set<string> {
  const {
    prevUnread,
    prevSessions,
    nextSessions,
    activeSessionId,
    isLiveUpdate,
    allowNewSessionMark = false,
  } = params;
  const nextMap = new Map(nextSessions.map((item) => [item.session_id, item]));
  const prevMap = new Map(prevSessions.map((item) => [item.session_id, item]));

  const next = new Set<string>();
  for (const id of prevUnread) {
    if (id === activeSessionId) {
      continue;
    }
    const latest = nextMap.get(id);
    if (!latest || (latest.unread_count ?? 0) <= 0) {
      continue;
    }
    next.add(id);
  }

  if (isLiveUpdate) {
    for (const item of nextSessions) {
      if (item.session_id === activeSessionId) {
        continue;
      }
      const nextUnread = item.unread_count ?? 0;
      if (nextUnread <= 0) {
        continue;
      }
      const old = prevMap.get(item.session_id);
      const changed = !old
        ? allowNewSessionMark
        : item.last_timestamp > old.last_timestamp ||
          item.last_message_preview !== old.last_message_preview ||
          nextUnread > (old.unread_count ?? 0);
      if (changed) {
        next.add(item.session_id);
      }
    }
  }

  if (next.size === prevUnread.size) {
    let identical = true;
    for (const id of next) {
      if (!prevUnread.has(id)) {
        identical = false;
        break;
      }
    }
    if (identical) {
      return prevUnread;
    }
  }
  return next;
}

/**
 * 可视区懒加载联系人本地头像 Hook（配合 IntersectionObserver + 共享去重加载 + 引用计数 + 缺失缓存）。
 */
export function useLazyAvatar(params: {
  username: string | null | undefined;
  enabled: boolean;
  avatarPool: BlobUrlPool;
  missingAvatars: Set<string>;
  mediaLoader: ViewerMediaLoader;
  accountGeneration: number;
  onAccountBusy?: (err: AppError) => void;
}) {
  const {
    username,
    enabled,
    avatarPool,
    missingAvatars,
    mediaLoader,
    accountGeneration,
    onAccountBusy,
  } = params;

  const targetRef = useRef<HTMLDivElement | null>(null);
  const [inView, setInView] = useState(false);
  const [avatarUrl, setAvatarUrl] = useState<string | null>(() => {
    if (!username || !enabled) {
      return null;
    }
    return avatarPool.get(username) ?? null;
  });

  useEffect(() => {
    if (!username || !enabled) {
      setAvatarUrl(null);
      return;
    }
    const cached = avatarPool.get(username);
    setAvatarUrl(cached ?? null);
  }, [username, enabled, avatarPool, accountGeneration]);

  useEffect(() => {
    if (!username || !avatarUrl) {
      return;
    }
    avatarPool.retain(username);
    return () => {
      avatarPool.release(username);
    };
  }, [username, avatarUrl, avatarPool]);

  useEffect(() => {
    const el = targetRef.current;
    if (!el || !enabled || !username) {
      return;
    }
    if (avatarPool.get(username) || missingAvatars.has(username)) {
      return;
    }
    if (typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setInView(true);
          observer.disconnect();
        }
      },
      { rootMargin: "120px" },
    );
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, [username, enabled, avatarPool, missingAvatars, accountGeneration]);

  useEffect(() => {
    if (!inView || !enabled || !username) {
      return;
    }
    const existing = avatarPool.get(username);
    if (existing) {
      setAvatarUrl(existing);
      return;
    }
    if (missingAvatars.has(username)) {
      return;
    }

    let cancelled = false;
    void mediaLoader
      .loadAvatarUrl({ username })
      .then((url) => {
        if (cancelled) {
          return;
        }
        if (url) {
          setAvatarUrl(url);
        }
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          onAccountBusy?.(parsed);
        } else {
          missingAvatars.add(username);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [
    inView,
    enabled,
    username,
    avatarPool,
    missingAvatars,
    mediaLoader,
    accountGeneration,
    onAccountBusy,
  ]);

  return { targetRef, avatarUrl };
}
