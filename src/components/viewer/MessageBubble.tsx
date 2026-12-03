import {
  AlertTriangle,
  HelpCircle,
  ImageOff,
  Info,
  Layers,
  Loader2,
  Quote as QuoteIcon,
  RotateCw,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { MessageCardView } from "@/components/viewer/MessageCardView";
import type { DetailModalMode } from "@/components/viewer/MessageDetailModal";
import { getDeterministicAvatarTone } from "@/components/viewer/SystemAvatarIcon";
import { VoiceMessageBubble } from "@/components/viewer/VoiceMessageBubble";
import {
  collectForwardedPreviewItems,
  formatMessageTime,
  getAvatarInitials,
  getMessageLightboxId,
  useLazyAvatar,
  type LightboxMediaItem,
  type ViewerMediaLoader,
  type VoicePlaybackRate,
  type VoicePlaybackState,
} from "@/components/viewer/viewerUtils";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import {
  type AppError,
  type BlobUrlPool,
  parseAppError,
  type ResolvedMediaDto,
  type ViewerMessageDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface MessageBubbleProps {
  message: ViewerMessageDto;
  isGroupSession: boolean;
  isLiveArrived?: boolean;
  mediaLoader: ViewerMediaLoader;
  avatarPool: BlobUrlPool;
  missingAvatars: Set<string>;
  accountGeneration: number;
  voiceState: VoicePlaybackState;
  onToggleVoice: (message: ViewerMessageDto) => void;
  onSeekVoice: (message: ViewerMessageDto, timeSec: number) => void;
  onChangeVoiceRate: (rate: VoicePlaybackRate) => void;
  onToggleVoiceAutoPlay: () => void;
  onSaveVoiceWav: (message: ViewerMessageDto) => void;
  onOpenDetail: (message: ViewerMessageDto, mode: DetailModalMode) => void;
  onOpenLightboxItem?: (itemId: string) => void;
  onPlayVideo?: (message: ViewerMessageDto) => void;
  onAccountBusy?: (err: AppError) => void;
}

function assertNever(value: never): never {
  throw new Error(`Unhandled ViewerMessageContentDto type: ${JSON.stringify(value)}`);
}

function ForwardedInlineThumb({
  item,
  mediaLoader,
  onClick,
  onAccountBusy,
}: {
  item: LightboxMediaItem;
  mediaLoader: ViewerMediaLoader;
  onClick: () => void;
  onAccountBusy?: (err: AppError) => void;
}) {
  const [url, setUrl] = useState<string | null>(null);
  const [poolKey, setPoolKey] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    void mediaLoader
      .loadImageUrl({
        md5: item.md5,
        localFileStem: item.localFileStem,
        thumbMd5: item.thumbMd5,
        recordDataId: item.recordDataId,
        timestamp: item.timestamp,
        sessionId: item.sessionId,
        kind: item.kind,
        variant: "thumb",
        isStale: () => cancelled,
      })
      .then((res) => {
        if (!cancelled && res) {
          setUrl(res.url);
          setPoolKey(res.poolKey);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          const parsed = parseAppError(err);
          if (parsed.code === "ACCOUNT_BUSY") {
            onAccountBusy?.(parsed);
          }
        }
      });
    return () => {
      cancelled = true;
    };
  }, [item, mediaLoader, onAccountBusy]);

  useEffect(() => {
    if (!poolKey || !url) {
      return;
    }
    mediaLoader.retainImage(poolKey);
    return () => mediaLoader.releaseImage(poolKey);
  }, [poolKey, url, mediaLoader]);

  if (!url) {
    return null;
  }

  return (
    <button
      type="button"
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      title="点击查看大图"
      className="h-12 w-12 overflow-hidden rounded border bg-muted/40 transition hover:border-primary/60"
    >
      <img src={url} alt={item.title} className="h-full w-full object-cover" />
    </button>
  );
}

function LazyImageOrEmojiBody({
  message,
  isLiveArrived = false,
  mediaLoader,
  onOpenDetail,
  onOpenLightboxItem,
  onAccountBusy,
}: {
  message: ViewerMessageDto;
  isLiveArrived?: boolean;
  mediaLoader: ViewerMediaLoader;
  onOpenDetail: (message: ViewerMessageDto, mode: DetailModalMode) => void;
  onOpenLightboxItem?: (itemId: string) => void;
  onAccountBusy?: (err: AppError) => void;
}) {
  const content = message.content;
  const isImageOrEmoji = content.type === "image" || content.type === "emoji";

  const containerRef = useRef<HTMLDivElement | null>(null);
  const [inView, setInView] = useState(false);
  const [loading, setLoading] = useState(false);
  const [autoRetrying, setAutoRetrying] = useState(false);
  const [retrySeq, setRetrySeq] = useState(0);
  const [imageUrl, setImageUrl] = useState<string | null>(null);
  const [poolKey, setPoolKey] = useState<string | null>(null);
  const [resolved, setResolved] = useState<ResolvedMediaDto | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [imageLoadFailed, setImageLoadFailed] = useState(false);

  const autoRetriedRef = useRef(false);
  const forceRefreshNextRef = useRef(false);

  const md5 = isImageOrEmoji ? content.md5 : null;
  const localFileStem =
    content.type === "image" ? (content.local_file_stem ?? null) : null;
  const hasMediaKey = isImageOrEmoji && Boolean(md5 || localFileStem);
  const kind: "image" | "emoji" = content.type === "emoji" ? "emoji" : "image";

  useEffect(() => {
    setInView(false);
    setLoading(false);
    setAutoRetrying(false);
    setRetrySeq(0);
    setImageUrl(null);
    setPoolKey(null);
    setResolved(null);
    setErrorMsg(null);
    setImageLoadFailed(false);
    autoRetriedRef.current = false;
    forceRefreshNextRef.current = false;
  }, [message.shard, message.local_id, message.server_id, md5, localFileStem]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el || !hasMediaKey) {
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
      { rootMargin: "160px" },
    );
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, [hasMediaKey, message.shard, message.local_id, message.server_id]);

  useEffect(() => {
    if (!isImageOrEmoji || !inView || !hasMediaKey) {
      return;
    }
    if (content.type === "emoji" && !content.local_cache_key && !md5) {
      return;
    }
    let cancelled = false;
    let retryTimer: number | null = null;
    const useForceRefresh = forceRefreshNextRef.current;
    forceRefreshNextRef.current = false;

    setLoading(true);
    setAutoRetrying(false);
    setErrorMsg(null);

    const scheduleAutoRetryOnce = () => {
      if (!isLiveArrived || autoRetriedRef.current || cancelled) {
        return false;
      }
      autoRetriedRef.current = true;
      setAutoRetrying(true);
      retryTimer = window.setTimeout(() => {
        if (!cancelled) {
          forceRefreshNextRef.current = true;
          setAutoRetrying(false);
          setRetrySeq((seq) => seq + 1);
        }
      }, 700);
      return true;
    };

    void mediaLoader
      .loadImageUrl({
        md5,
        localFileStem,
        timestamp: message.timestamp,
        sessionId: message.session_id,
        kind,
        variant: "thumb",
        forceRefresh: useForceRefresh,
        isStale: () => cancelled,
      })
      .then((res) => {
        if (cancelled || !res) {
          return;
        }
        setResolved(res.resolved);
        setPoolKey(res.poolKey);
        setImageLoadFailed(false);
        setImageUrl(res.url);

        if (
          !res.url &&
          (res.resolved.status === "not_found" || !res.resolved.cache_key)
        ) {
          scheduleAutoRetryOnce();
        }
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          onAccountBusy?.(parsed);
        }
        if (parsed.code === "MEDIA_NOT_FOUND" && scheduleAutoRetryOnce()) {
          return;
        }
        setErrorMsg(`[${parsed.code}] ${parsed.message}`);
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
      if (retryTimer !== null) {
        window.clearTimeout(retryTimer);
      }
    };
  }, [
    isImageOrEmoji,
    inView,
    hasMediaKey,
    md5,
    localFileStem,
    kind,
    content,
    message.timestamp,
    message.session_id,
    mediaLoader,
    onAccountBusy,
    isLiveArrived,
    retrySeq,
  ]);

  const handleManualRetry = () => {
    if (loading || autoRetrying || !hasMediaKey) {
      return;
    }
    forceRefreshNextRef.current = true;
    setImageLoadFailed(false);
    setErrorMsg(null);
    setRetrySeq((seq) => seq + 1);
  };

  useEffect(() => {
    if (!poolKey || !imageUrl) {
      return;
    }
    mediaLoader.retainImage(poolKey);
    return () => {
      mediaLoader.releaseImage(poolKey);
    };
  }, [poolKey, imageUrl, mediaLoader]);

  if (!isImageOrEmoji) {
    return null;
  }

  if (content.type === "emoji") {
    const hasDecodedImage = Boolean(imageUrl) && !imageLoadFailed;
    const isFallbackThumbnail =
      hasDecodedImage && resolved?.status === "fallback_thumbnail";
    const emojiMissing =
      !loading &&
      !autoRetrying &&
      (!hasMediaKey ||
        !md5 ||
        resolved?.status === "not_found" ||
        (resolved !== null && !imageUrl) ||
        Boolean(errorMsg) ||
        imageLoadFailed);

    if (emojiMissing) {
      const fallbackReason = imageLoadFailed
        ? "表情加载失败"
        : errorMsg ||
          resolved?.fallback_reason ||
          (!hasMediaKey ? "缺少表情索引" : undefined);
      return (
        <div ref={containerRef} className="space-y-1">
          <MessageCardView
            content={content}
            isSelf={message.is_self}
            fallbackReason={fallbackReason}
            onAccountBusy={onAccountBusy}
          />
          {hasMediaKey && md5 && (
            <button
              type="button"
              onClick={handleManualRetry}
              className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-primary hover:bg-accent"
            >
              <RotateCw className="h-3 w-3" />
              <span>重试加载表情</span>
            </button>
          )}
        </div>
      );
    }

    const fallbackTooltip =
      resolved?.fallback_reason || "原图无法解码，已降级展示本地缩略图";
    const openEmojiLightbox = () => {
      if (onOpenLightboxItem) {
        onOpenLightboxItem(getMessageLightboxId(message));
      } else {
        onOpenDetail(message, "image");
      }
    };

    return (
      <div ref={containerRef} className="space-y-1">
        <button
          type="button"
          onClick={openEmojiLightbox}
          disabled={!hasDecodedImage || !imageUrl}
          className="relative flex h-28 w-28 cursor-pointer items-center justify-center overflow-hidden rounded-lg border bg-card/80 p-2 transition hover:border-primary/50 disabled:cursor-default"
          title={
            isFallbackThumbnail
              ? fallbackTooltip
              : hasDecodedImage
                ? "查看大图 / 动图"
                : undefined
          }
        >
          {hasDecodedImage && imageUrl ? (
            <>
              <img
                src={imageUrl}
                alt={content.caption || content.card.title || "本地表情"}
                className="max-h-24 max-w-24 object-contain"
                onError={() => setImageLoadFailed(true)}
              />
              {isFallbackThumbnail && (
                <span
                  className="absolute bottom-1 left-1 inline-flex items-center gap-0.5 rounded bg-amber-600/90 px-1 py-0.5 text-[9px] font-medium leading-none text-white shadow-xs"
                  title={fallbackTooltip}
                >
                  <AlertTriangle className="h-2.5 w-2.5 shrink-0" />
                  <span>缩略图降级</span>
                </span>
              )}
            </>
          ) : (
            <div className="flex flex-col items-center gap-1 text-[11px] text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" />
              <span>{autoRetrying ? "等待落盘" : "加载表情"}</span>
            </div>
          )}
        </button>
        {content.caption && (
          <div className="max-w-28 truncate text-center text-[11px] text-muted-foreground">
            {content.caption}
          </div>
        )}
      </div>
    );
  }

  const openMainImage = () => {
    if (onOpenLightboxItem) {
      onOpenLightboxItem(getMessageLightboxId(message));
    } else {
      onOpenDetail(message, "image");
    }
  };

  const showImageRetryButton =
    hasMediaKey &&
    !loading &&
    !autoRetrying &&
    (!imageUrl || imageLoadFailed || Boolean(errorMsg));

  return (
    <div ref={containerRef} className="space-y-1">
      <button
        type="button"
        onClick={openMainImage}
        className="group relative flex min-h-[136px] w-56 cursor-pointer items-center justify-center overflow-hidden rounded-lg border bg-card/90 text-left shadow-xs transition hover:border-primary/50 sm:w-64"
        title="查看大图"
      >
        {!hasMediaKey ? (
          <div className="flex flex-col items-center gap-1.5 p-4 text-center text-xs text-muted-foreground">
            <ImageOff className="h-5 w-5 opacity-70" />
            <span>图片缺少本地索引</span>
          </div>
        ) : loading || autoRetrying ? (
          <div className="flex flex-col items-center gap-1.5 p-4 text-xs text-muted-foreground">
            <Loader2 className="h-5 w-5 animate-spin" />
            <span>{autoRetrying ? "等待媒体落盘重试..." : "加载图片..."}</span>
          </div>
        ) : imageUrl && !imageLoadFailed ? (
          <>
            <img
              src={imageUrl}
              alt={message.text || "聊天图片"}
              className="max-h-60 w-full object-contain bg-muted/30"
              onError={() => setImageLoadFailed(true)}
            />
            {resolved?.status === "fallback_thumbnail" && (
              <span className="absolute bottom-1.5 left-1.5 inline-flex items-center gap-1 rounded bg-amber-600/90 px-1.5 py-0.5 text-[10px] font-medium text-white shadow-xs">
                <AlertTriangle className="h-3 w-3" />
                <span>缩略图</span>
              </span>
            )}
          </>
        ) : (
          <div className="flex flex-col items-center gap-1.5 p-4 text-center text-xs text-muted-foreground">
            <ImageOff className="h-5 w-5 opacity-70" />
            <span className="line-clamp-3">
              {imageLoadFailed
                ? "图片加载失败"
                : errorMsg ||
                  resolved?.fallback_reason ||
                  "图片未找到（仅读取本地缓存）"}
            </span>
          </div>
        )}
      </button>
      {showImageRetryButton && (
        <div>
          <button
            type="button"
            onClick={handleManualRetry}
            className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-primary hover:bg-accent"
          >
            <RotateCw className="h-3 w-3" />
            <span>点击重试</span>
          </button>
        </div>
      )}
    </div>
  );
}

export function MessageBubble({
  message,
  isGroupSession,
  isLiveArrived = false,
  mediaLoader,
  avatarPool,
  missingAvatars,
  accountGeneration,
  voiceState,
  onToggleVoice,
  onSeekVoice,
  onChangeVoiceRate,
  onToggleVoiceAutoPlay,
  onSaveVoiceWav,
  onOpenDetail,
  onOpenLightboxItem,
  onPlayVideo,
  onAccountBusy,
}: MessageBubbleProps) {
  const { targetRef: avatarRef, avatarUrl } = useLazyAvatar({
    username: message.sender_id,
    enabled: message.content.type !== "system" && Boolean(message.sender_id),
    avatarPool,
    missingAvatars,
    mediaLoader,
    accountGeneration,
    onAccountBusy,
  });
  const [avatarLoadFailed, setAvatarLoadFailed] = useState(false);

  useEffect(() => {
    setAvatarLoadFailed(false);
  }, [avatarUrl, message.sender_id]);

  if (message.content.type === "system") {
    return (
      <div className="flex justify-center px-4 py-2">
        <span className="max-w-[85%] rounded-full bg-muted px-3 py-1 text-center text-[11px] text-muted-foreground">
          {message.content.text || message.text}
        </span>
      </div>
    );
  }

  const renderContent = () => {
    const c = message.content;
    switch (c.type) {
      case "text":
        return (
          <div
            className={cn(
              "max-w-[min(72ch,100%)] rounded-2xl px-4 py-2.5 text-[15px] leading-relaxed whitespace-pre-wrap break-words shadow-xs",
              message.is_self
                ? "[background-color:var(--bubble-self)] [color:var(--bubble-self-foreground)] border [border-color:var(--bubble-self-border)] rounded-tr-xs"
                : "border bg-card text-card-foreground rounded-tl-xs",
            )}
          >
            {renderWechatTextWithEmoticons(c.text || message.text)}
          </div>
        );

      case "quote":
        return (
          <div
            className={cn(
              "max-w-[min(72ch,100%)] rounded-2xl px-4 py-3 text-[15px] shadow-xs space-y-2",
              message.is_self
                ? "[background-color:var(--bubble-self)] [color:var(--bubble-self-foreground)] border [border-color:var(--bubble-self-border)] rounded-tr-xs"
                : "border bg-card text-card-foreground rounded-tl-xs",
            )}
          >
            <div
              className={cn(
                "rounded-md border-l-2 px-2.5 py-1.5 text-xs space-y-0.5",
                message.is_self
                  ? "border-primary/45 bg-black/[0.04] dark:bg-white/[0.06] text-foreground/80"
                  : "border-primary/40 bg-muted/70 text-muted-foreground",
              )}
            >
              <div className="flex items-center gap-1 font-medium">
                <QuoteIcon className="h-3 w-3 shrink-0" />
                <span>{c.quoted_sender || "引用消息"}</span>
              </div>
              <div className="line-clamp-3 break-words">
                {c.quoted_content
                  ? renderWechatTextWithEmoticons(c.quoted_content)
                  : "(原消息摘要为空)"}
              </div>
            </div>
            <div className="whitespace-pre-wrap break-words leading-relaxed">
              {renderWechatTextWithEmoticons(c.text)}
            </div>
          </div>
        );

      case "image":
      case "emoji":
        return (
          <LazyImageOrEmojiBody
            message={message}
            isLiveArrived={isLiveArrived}
            mediaLoader={mediaLoader}
            onOpenDetail={onOpenDetail}
            onOpenLightboxItem={onOpenLightboxItem}
            onAccountBusy={onAccountBusy}
          />
        );

      case "voice": {
        return (
          <VoiceMessageBubble
            message={message}
            voiceState={voiceState}
            onToggleVoice={onToggleVoice}
            onSeekVoice={onSeekVoice}
            onChangeVoiceRate={onChangeVoiceRate}
            onToggleVoiceAutoPlay={onToggleVoiceAutoPlay}
            onSaveVoiceWav={onSaveVoiceWav}
          />
        );
      }

      case "merged_forward": {
        const previewEntries = collectForwardedPreviewItems(message, c.items).slice(0, 3);
        return (
          <div
            role="button"
            tabIndex={0}
            onClick={() => onOpenDetail(message, "merged_forward")}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onOpenDetail(message, "merged_forward");
              }
            }}
            className="w-full max-w-[300px] cursor-pointer rounded-xl border bg-card p-3 text-left text-card-foreground shadow-xs transition hover:border-primary/50"
          >
            <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-border/60">
              <span className="flex items-center gap-1.5 text-xs font-semibold truncate">
                <Layers className="h-3.5 w-3.5 shrink-0 text-primary" />
                <span className="truncate">
                  {renderWechatTextWithEmoticons(c.title || "聊天记录")}
                </span>
              </span>
              {c.truncated_by_depth && (
                <Badge variant="warning" className="shrink-0 text-[10px]">
                  深度截断
                </Badge>
              )}
            </div>
            <div className="mt-2 space-y-1 text-xs text-muted-foreground">
              {c.items.slice(0, 3).map((item, idx) => (
                <div key={idx} className="truncate">
                  <span className="font-medium text-foreground/80">
                    {item.sender_name}:{" "}
                  </span>
                  <span>{renderWechatTextWithEmoticons(item.summary)}</span>
                </div>
              ))}
              {c.items.length === 0 && <div>（空聊天记录）</div>}
            </div>
            {previewEntries.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1.5">
                {previewEntries.map(({ lightboxItem }) => (
                  <ForwardedInlineThumb
                    key={lightboxItem.id}
                    item={lightboxItem}
                    mediaLoader={mediaLoader}
                    onClick={() => {
                      if (onOpenLightboxItem) {
                        onOpenLightboxItem(lightboxItem.id);
                      } else {
                        onOpenDetail(message, "merged_forward");
                      }
                    }}
                    onAccountBusy={onAccountBusy}
                  />
                ))}
              </div>
            )}
            <div className="mt-2 border-t border-border/60 pt-1.5 text-[11px] text-primary">
              共 {c.items.length} 条记录
            </div>
          </div>
        );
      }

      case "video":
      case "file":
      case "link":
      case "red_packet":
      case "transfer":
      case "call":
      case "location":
      case "mini_program":
        return (
          <MessageCardView
            content={c}
            isSelf={message.is_self}
            timestamp={message.timestamp}
            onPlayVideo={
              c.type === "video" && onPlayVideo
                ? () => onPlayVideo(message)
                : undefined
            }
            onAccountBusy={onAccountBusy}
          />
        );

      case "unknown":
        return (
          <div className="w-full max-w-[300px] rounded-xl border border-dashed bg-muted/50 px-3 py-2 text-xs text-muted-foreground space-y-1">
            <div className="flex items-center gap-1.5 font-medium text-foreground/80">
              <HelpCircle className="h-3.5 w-3.5 shrink-0" />
              <span>暂不支持的消息</span>
              <span className="font-mono text-[10px] text-muted-foreground">
                type={c.raw_type}
              </span>
            </div>
            <div className="break-words">
              {renderWechatTextWithEmoticons(
                c.summary || message.text || "(无摘要)",
              )}
            </div>
          </div>
        );

      case "system":
        return null;

      default:
        return assertNever(c);
    }
  };

  const senderTone = getDeterministicAvatarTone(message.sender_id);

  return (
    <div
      className={cn(
        "group flex items-start gap-3 px-4 py-2.5",
        message.is_self ? "flex-row-reverse" : "flex-row",
      )}
    >
      {/* 发送者头像 */}
      <div
        ref={avatarRef}
        className={cn(
          "flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-lg border text-xs font-semibold",
          avatarUrl && !avatarLoadFailed
            ? "bg-muted text-muted-foreground"
            : cn("border-transparent", senderTone.bgClass, senderTone.textClass),
        )}
        title={message.sender_id}
      >
        {avatarUrl && !avatarLoadFailed ? (
          <img
            src={avatarUrl}
            alt={message.sender_name || message.sender_id}
            className="h-full w-full object-cover"
            onError={() => setAvatarLoadFailed(true)}
          />
        ) : (
          <span>
            {getAvatarInitials(message.sender_name || message.sender_id)}
          </span>
        )}
      </div>

      {/* 消息体列 */}
      <div
        className={cn(
          "flex min-w-0 flex-1 max-w-[min(86%,680px)] flex-col gap-1.5",
          message.is_self ? "items-end" : "items-start",
        )}
      >
        <div
          className={cn(
            "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground",
            message.is_self && "flex-row-reverse",
          )}
        >
          {(isGroupSession || !message.is_self) && (
            <span className="max-w-[12rem] truncate whitespace-nowrap font-medium text-foreground/85">
              {message.sender_name || message.sender_id}
            </span>
          )}
          <span className="whitespace-nowrap font-mono text-[11px]">
            {formatMessageTime(message.timestamp)}
          </span>
          <button
            type="button"
            onClick={() => onOpenDetail(message, "meta")}
            className="cursor-pointer opacity-0 transition group-hover:opacity-100 focus:opacity-100 hover:text-foreground"
            title="查看消息技术元数据"
            aria-label="查看消息技术元数据"
          >
            <Info className="h-3.5 w-3.5" />
          </button>
        </div>

        {renderContent()}
      </div>
    </div>
  );
}
