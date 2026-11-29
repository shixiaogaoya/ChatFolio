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
  getViewerWxamBadgeMeta,
  type ViewerMediaLoader,
} from "@/components/viewer/viewerUtils";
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
  onClose: () => void;
  onAccountBusy?: (err: AppError) => void;
}

function ForwardedTreeNode({
  item,
  depth = 0,
}: {
  item: ViewerForwardedItemDto;
  depth?: number;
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
        <div className="flex items-center gap-2 font-medium">
          <span>{item.sender_name || "未知发送者"}</span>
          <Badge variant="outline" className="font-mono text-[10px]">
            {item.kind}
          </Badge>
          <span className="font-mono text-[10px] text-muted-foreground">
            type={item.data_type}
          </span>
        </div>
        {item.timestamp_label && (
          <span className="font-mono text-[11px] text-muted-foreground">
            {item.timestamp_label}
          </span>
        )}
      </div>
      <div className="text-xs leading-relaxed text-foreground/90 whitespace-pre-wrap break-words">
        {item.summary || "(空摘要)"}
      </div>
      {item.children.length > 0 && (
        <div className="pt-1 space-y-1">
          {item.children.map((child, idx) => (
            <ForwardedTreeNode
              key={`${depth}-${idx}-${child.sender_name}-${child.timestamp_label}`}
              item={child}
              depth={depth + 1}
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
  onClose,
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
    if (!message) {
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
  }, [message, onClose]);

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
      ? "本地图片原图预览"
      : mode === "merged_forward" && message.content.type === "merged_forward"
        ? message.content.title || "合并转发详情"
        : "消息技术元数据";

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
                        原图不可直接解码，已诚实降级（FallbackThumbnail）
                      </div>
                      <div>
                        {resolvedInfo.fallback_reason ||
                          (wxamBadge?.source === "none"
                            ? "未找到原图或未检测到可用 ffmpeg（内置 sidecar / 自定义路径），WxAM 仅展示本地缩略图或占位信息。"
                            : "未找到原图或 WxAM 原图解码失败，仅展示本地缩略图或占位信息。")}
                      </div>
                    </div>
                  </div>
                )}

                <div className="flex min-h-[260px] items-center justify-center rounded-lg border bg-muted/40 p-3">
                  {imageLoading ? (
                    <div className="flex flex-col items-center gap-2 text-xs text-muted-foreground">
                      <Loader2 className="h-6 w-6 animate-spin" />
                      <span>正在本地解码原图（variant=original）...</span>
                    </div>
                  ) : imageUrl && !imageLoadFailed ? (
                    <img
                      src={imageUrl}
                      alt={message.text || "本地图片预览"}
                      className="max-h-[55vh] max-w-full rounded object-contain"
                      onError={() => setImageLoadFailed(true)}
                    />
                  ) : (
                    <div className="flex flex-col items-center gap-2 text-center text-xs text-muted-foreground">
                      <ImageOff className="h-8 w-8 opacity-60" />
                      <div>
                        {imageLoadFailed
                          ? "本地图片渲染失败（Blob URL 已失效或图片数据损坏）。"
                          : imageError ||
                            resolvedInfo?.fallback_reason ||
                            "本地无可用原图与缩略图缓存（绝不联网下载）。"}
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
                        item={item}
                      />
                    ))}
                  </div>
                )}
              </div>
            )}

          {/* 技术元数据（所有模式均可查看） */}
          <div className="rounded-lg border bg-background/60 p-3.5 space-y-2">
            <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
              <ChevronRight className="h-3.5 w-3.5 text-muted-foreground" />
              <span>消息底层元数据（只读脱敏 DTO）</span>
            </div>
            <div className="grid gap-2 text-xs sm:grid-cols-2">
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">分片 (shard)</span>
                <span className="font-mono">{message.shard}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">局部主键 (local_id)</span>
                <span className="font-mono">{message.local_id}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">服务端 ID (server_id)</span>
                <span className="font-mono">{message.server_id}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">原始类型码 (raw_type)</span>
                <span className="font-mono">
                  {message.raw_type} (full: {message.full_local_type})
                </span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">Zstd 压缩</span>
                <span className="font-mono">
                  {message.was_zstd_compressed ? "是" : "否"} (flag=
                  {message.compress_flag})
                </span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5">
                <span className="text-muted-foreground">消息种类 (content.type)</span>
                <span className="font-mono">{message.content.type}</span>
              </div>
              <div className="flex justify-between gap-2 rounded bg-muted/50 px-2.5 py-1.5 sm:col-span-2">
                <span className="shrink-0 text-muted-foreground">
                  发送方 ID
                </span>
                <span className="truncate font-mono">{message.sender_id}</span>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
