import { useEffect, useRef, useState } from "react";
import {
  type AppError,
  type BlobUrlPool,
  type FfmpegSource,
  parseAppError,
  type ResolvedMediaDto,
  resolveViewerFfmpegSource,
  type ViewerAccountContextDto,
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
  if (source === "sidecar" || source === "custom") {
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

export interface VoicePlaybackState {
  activeKey: string | null;
  loadingKey: string | null;
  isPlaying: boolean;
  currentTimeSec: number;
  durationSec: number;
  errorKey: string | null;
  errorMessage: string | null;
}

export interface ViewerMediaLoader {
  loadImageUrl: (params: {
    md5: string | null;
    localFileStem?: string | null;
    timestamp?: number | null;
    sessionId: string;
    kind: "image" | "emoji";
    variant: "thumb" | "original";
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
