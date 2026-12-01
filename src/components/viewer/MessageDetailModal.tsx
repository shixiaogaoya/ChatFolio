import {
  AlertTriangle,
  ChevronRight,
  ImageOff,
  Layers,
  Loader2,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  formatByteSize,
  formatMessageTime,
  getForwardedSubMediaId,
  getViewerWxamBadgeMeta,
  type ViewerMediaLoader,
} from "@/components/viewer/viewerUtils";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import {
  type AppError,
  parseAppError,
  type ResolvedMediaDto,
  type ViewerAccountContextDto,
  type ViewerForwardedItemDto,
  type ViewerMessageDto,
} from "@/lib/tauri";

export type DetailModalMode = "image" | "merged_forward" | "meta";

export interface MessageDetailModalProps {
  accountContext?: ViewerAccountContextDto | null;
  message: ViewerMessageDto | null;
  mode: DetailModalMode;
  mediaLoader: ViewerMediaLoader;
  disableEscape?: boolean;
  onClose: () => void;
  onOpenLightboxItem?: (itemId: string) => void;
  onAccountBusy?: (err: AppError) => void;
}

function ForwardedSubMediaPreview({
  message,
  item,
  pathIndices,
  mediaLoader,
  onOpenLightboxItem,
  onAccountBusy,
}: {
  message: ViewerMessageDto;
  item: ViewerForwardedItemDto;
  pathIndices: number[];
  mediaLoader: ViewerMediaLoader;
  onOpenLightboxItem?: (itemId: string) => void;
  onAccountBusy?: (err: AppError) => void;
}) {
  const hasLocator = Boolean(item.media_md5 || item.thumb_md5 || item.data_id);
  const isMedia = item.kind === "image" || item.kind === "emoji";
  const [url, setUrl] = useState<string | null>(null);
  const [poolKey, setPoolKey] = useState<string | null>(null);

  useEffect(() => {
    if (!isMedia || !hasLocator) {
      return;
    }
    let cancelled = false;
    void mediaLoader
      .loadImageUrl({
        md5: item.media_md5 ?? null,
        thumbMd5: item.thumb_md5 ?? null,
        recordDataId: item.data_id ?? null,
        timestamp: message.timestamp,
        sessionId: message.session_id,
        kind: item.kind === "emoji" ? "emoji" : "image",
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
  }, [hasLocator, isMedia, item, mediaLoader, message, onAccountBusy]);

  useEffect(() => {
    if (!poolKey || !url) {
      return;
    }
    mediaLoader.retainImage(poolKey);
    return () => mediaLoader.releaseImage(poolKey);
  }, [poolKey, url, mediaLoader]);

  if (!isMedia || !hasLocator) {
    return null;
  }

  const lightboxId = getForwardedSubMediaId(message, pathIndices);

  return (
    <div className="flex flex-wrap items-center gap-2 pt-1">
      {url ? (
        <button
          type="button"
          onClick={() => onOpenLightboxItem?.(lightboxId)}
          className="group overflow-hidden rounded-md border bg-muted/40 p-1 transition hover:border-primary/60"
          title="点击在灯箱中查看原图"
        >
          <img
            src={url}
            alt={item.summary || "子媒体预览"}
            className="max-h-28 max-w-44 rounded object-contain"
          />
        </button>
      ) : (
        <span className="rounded border border-dashed px-2 py-1 font-mono text-[10px] text-muted-foreground">
          {item.media_md5
            ? `MD5 ${item.media_md5.slice(0, 10)}`
            : item.data_id
              ? `ID ${item.data_id}`
              : "子媒体"}
        </span>
      )}
    </div>
  );
}

function ForwardedTreeNode({
  message,
  item,
  pathIndices,
  depth = 0,
  mediaLoader,
  onOpenLightboxItem,
  onAccountBusy,
}: {
  message: ViewerMessageDto;
  item: ViewerForwardedItemDto;
  pathIndices: number[];
  depth?: number;
  mediaLoader: ViewerMediaLoader;
  onOpenLightboxItem?: (itemId: string) => void;
  onAccountBusy?: (err: AppError) => void;
}) {
  return (
    <div
      className={
        depth > 0
          ? "mt-2 ml-3 border-l-2 border-border pl-3 space-y-1.5"
          : "rounded-md border bg-background/70 p-3 space-y-1.5"
      }
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <span className="font-medium">{item.sender_name || "未知发送者"}</span>
        {item.timestamp_label && (
          <span className="font-mono text-[11px] text-muted-foreground">
            {item.timestamp_label}
          </span>
        )}
      </div>
      <div className="text-xs leading-relaxed text-foreground/90 whitespace-pre-wrap break-words">
        {item.summary
          ? renderWechatTextWithEmoticons(item.summary)
          : "(空摘要)"}
      </div>
      <ForwardedSubMediaPreview
        message={message}
        item={item}
        pathIndices={pathIndices}
        mediaLoader={mediaLoader}
        onOpenLightboxItem={onOpenLightboxItem}
        onAccountBusy={onAccountBusy}
      />
      {item.children.length > 0 && (
        <div className="pt-1 space-y-1">
          {item.children.map((child, idx) => (
            <ForwardedTreeNode
              key={`${depth}-${idx}-${child.sender_name}-${child.timestamp_label}`}
              message={message}
              item={child}
              pathIndices={[...pathIndices, idx]}
              depth={depth + 1}
              mediaLoader={mediaLoader}
              onOpenLightboxItem={onOpenLightboxItem}
              onAccountBusy={onAccountBusy}
            />
          ))}
        </div>
      )}
    </div>
  );
}

export function MessageDetailModal({
  accountContext = null,
  message,
  mode,
  mediaLoader,
  disableEscape = false,
  onClose,
  onOpenLightboxItem,
  onAccountBusy,
}: MessageDetailModalProps) {
  const [imageLoading, setImageLoading] = useState(false);
  const [imageUrl, setImageUrl] = useState<string | null>(null);
  const [poolKey, setPoolKey] = useState<string | null>(null);
  const [resolvedInfo, setResolvedInfo] = useState<ResolvedMediaDto | null>(
    null,
  );
  const [imageError, setImageError] = useState<string | null>(null);
  const [imageLoadFailed, setImageLoadFailed] = useState(false);

  useEffect(() => {
    if (!message || disableEscape) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [message, disableEscape, onClose]);

  useEffect(() => {
    setImageUrl(null);
    setPoolKey(null);
    setResolvedInfo(null);
    setImageError(null);
    setImageLoadFailed(false);

    if (
      !message ||
      mode !== "image" ||
      (message.content.type !== "image" && message.content.type !== "emoji")
    ) {
      return;
    }

    const md5 = message.content.md5;
    const localFileStem =
      message.content.type === "image"
        ? (message.content.local_file_stem ?? null)
        : null;
    if (!md5 && !localFileStem) {
      setImageError("消息未记录媒体 MD5 或本地文件索引，无法在本地索引原图。");
      return;
    }

    let cancelled = false;
    setImageLoading(true);

    void mediaLoader
      .loadImageUrl({
        md5,
        localFileStem,
        timestamp: message.timestamp,
        sessionId: message.session_id,
        kind: message.content.type,
        variant: "original",
        isStale: () => cancelled,
      })
      .then((res) => {
        if (cancelled || !res) {
          return;
        }
        setResolvedInfo(res.resolved);
        setPoolKey(res.poolKey);
        setImageLoadFailed(false);
        setImageUrl(res.url);
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          onAccountBusy?.(parsed);
        }
        setImageError(`[${parsed.code}] ${parsed.message}`);
      })
      .finally(() => {
        if (!cancelled) {
          setImageLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [message, mode, mediaLoader, onAccountBusy]);

  useEffect(() => {
    if (!poolKey || !imageUrl) {
      return;
    }
    mediaLoader.retainImage(poolKey);
    return () => {
      mediaLoader.releaseImage(poolKey);
    };
  }, [poolKey, imageUrl, mediaLoader]);

  if (!message) {
    return null;
  }

  const wxamBadge = accountContext
    ? getViewerWxamBadgeMeta(accountContext)
    : null;

  const titleText =
    mode === "image"
      ? "原图预览"
      : mode === "merged_forward" && message.content.type === "merged_forward"
        ? message.content.title || "合并转发详情"
        : "消息详细信息";

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={titleText}
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border bg-card text-card-foreground shadow-xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* 顶栏 */}
        <div className="flex items-center justify-between gap-3 border-b px-5 py-3.5">
          <div className="min-w-0">
            <h2 className="truncate text-sm font-semibold">{titleText}</h2>
            <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
              <span>{message.sender_name || message.sender_id}</span>
              <span>·</span>
              <span className="font-mono">
                {formatMessageTime(message.timestamp)}
              </span>
            </div>
          </div>
          <Button
            variant="ghost"
            size="icon"
            aria-label="关闭详情弹窗"
            onClick={onClose}
          >
            <X className="h-4 w-4" />
          </Button>
        </div>

        {/* 主体内容 */}
        <div className="flex-1 overflow-y-auto p-5 space-y-4">
          {mode === "image" &&
            (message.content.type === "image" ||
              message.content.type === "emoji") && (
              <div className="space-y-3">
                {resolvedInfo?.status === "fallback_thumbnail" && (
                  <div className="flex items-start gap-2.5 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                    <div className="space-y-0.5">
                      <div className="font-medium">
                        原图暂无法解码，当前显示缩略图
                      </div>
                      <div>
                        {resolvedInfo.fallback_reason ||
                          (wxamBadge?.source === "none"
                            ? "未检测到可用的 FFmpeg 组件，部分动图原图暂以缩略图展示。"
                            : "未找到本地原图文件或解码失败，暂展示缩略图。")}
                      </div>
                    </div>
                  </div>
                )}

                <div className="flex min-h-[260px] items-center justify-center rounded-lg border bg-muted/40 p-3">
                  {imageLoading ? (
                    <div className="flex flex-col items-center gap-2 text-xs text-muted-foreground">
                      <Loader2 className="h-6 w-6 animate-spin" />
                      <span>正在加载原图...</span>
                    </div>
                  ) : imageUrl && !imageLoadFailed ? (
                    <img
                      src={imageUrl}
                      alt={message.text || "原图预览"}
                      className="max-h-[55vh] max-w-full rounded object-contain"
                      onError={() => setImageLoadFailed(true)}
                    />
                  ) : (
                    <div className="flex flex-col items-center gap-2 text-center text-xs text-muted-foreground">
                      <ImageOff className="h-8 w-8 opacity-60" />
                      <div>
                        {imageLoadFailed
                          ? "图片加载失败"
                          : imageError ||
                            resolvedInfo?.fallback_reason ||
                            "本地未找到可用图片缓存。"}
                      </div>
                    </div>
                  )}
                </div>

                <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                  {wxamBadge && (
                    <Badge variant={wxamBadge.variant}>{wxamBadge.label}</Badge>
                  )}
                  <Badge variant="outline" className="font-mono">
                    MD5: {message.content.md5 ?? "无"}
                  </Badge>
                  {message.content.type === "image" && (
                    <>
                      <Badge variant="outline">
                        原图大小：{formatByteSize(message.content.length)}
                      </Badge>
                      <Badge variant="outline">
                        缩略图大小：{formatByteSize(message.content.thumb_length)}
                      </Badge>
                    </>
                  )}
                  {resolvedInfo && (
                    <Badge
                      variant={
                        resolvedInfo.status === "decoded"
                          ? "success"
                          : resolvedInfo.status === "fallback_thumbnail"
                            ? "warning"
                            : "secondary"
                      }
                    >
                      {resolvedInfo.status}
                      {resolvedInfo.cache_hit ? " · 命中缓存" : ""}
                    </Badge>
                  )}
                </div>
              </div>
            )}

          {mode === "merged_forward" &&
            message.content.type === "merged_forward" && (
              <div className="space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2 text-xs text-muted-foreground">
                    <Layers className="h-4 w-4" />
                    <span>共 {message.content.items.length} 条顶层转发项</span>
                  </div>
                  {message.content.truncated_by_depth && (
                    <Badge variant="warning">
                      已触发深度安全截断（truncated_by_depth）
                    </Badge>
                  )}
                </div>

                {message.content.truncated_by_depth && (
                  <div className="flex items-start gap-2 rounded-md border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                    <span>
                      该合并转发嵌套层级超过安全上限，更深层子消息已被安全截断。
                    </span>
                  </div>
                )}

                {message.content.items.length === 0 ? (
                  <div className="rounded-md border bg-muted/40 p-4 text-center text-xs text-muted-foreground">
                    合并转发正文为空或未能解析出子条目。
                  </div>
                ) : (
                  <div className="space-y-2.5">
                    {message.content.items.map((item, idx) => (
                      <ForwardedTreeNode
                        key={`root-${idx}-${item.sender_name}`}
                        message={message}
                        item={item}
                        pathIndices={[idx]}
                        mediaLoader={mediaLoader}
                        onOpenLightboxItem={onOpenLightboxItem}
                        onAccountBusy={onAccountBusy}
                      />
                    ))}
                  </div>
                )}
              </div>
            )}

          {/* 详细信息（所有模式均可查看） */}
          <div className="rounded-lg border bg-background/60 p-3.5 space-y-2">
            <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
              <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
              <span>消息记录详情</span>
            </div>
            <div className="grid gap-2 text-xs sm:grid-cols-2">
              {message.content.type === "voice" && (
                <>
                  <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                    <span className="text-muted-foreground">语音时长</span>
                    <span className="font-mono">
                      {typeof message.content.length_ms === "number"
                        ? `${(message.content.length_ms / 1000).toFixed(1)}s`
                        : "未知"}
                    </span>
                  </div>
                  <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                    <span className="text-muted-foreground">音频格式</span>
                    <span className="font-mono">
                      {message.content.voice_format ?? "SILK v3"}
                    </span>
                  </div>
                  <div className="rounded bg-muted/50 px-2.5 py-2 sm:col-span-2 space-y-1">
                    <div className="text-muted-foreground">本地语音转文字缓存</div>
                    <div className="whitespace-pre-wrap break-words leading-relaxed text-foreground">
                      {message.content.transcript?.trim()
                        ? message.content.transcript
                        : "本地无转文字缓存"}
                    </div>
                  </div>
                </>
              )}
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">所在数据文件</span>
                <span className="font-mono">{message.shard}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">本地消息编号</span>
                <span className="font-mono">{message.local_id}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">消息服务端编号</span>
                <span className="font-mono">{message.server_id}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">原始消息类型</span>
                <span className="font-mono">
                  {message.raw_type} ({message.full_local_type})
                </span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">是否压缩存储</span>
                <span className="font-mono">
                  {message.was_zstd_compressed ? "是" : "否"}
                </span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">展示类型</span>
                <span className="font-mono">{message.content.type}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5 sm:col-span-2">
                <span className="shrink-0 text-muted-foreground">
                  发送方 ID
                </span>
                <span className="truncate font-mono">{message.sender_id}</span>
              </div>
              {"card" in message.content &&
                message.content.card.details.map(([label, val], idx) => (
                  <div
                    key={`${label}-${idx}`}
                    className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5 sm:col-span-2"
                  >
                    <span className="shrink-0 text-muted-foreground">
                      {label}
                    </span>
                    <span className="font-mono break-all text-right">
                      {val}
                    </span>
                  </div>
                ))}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
