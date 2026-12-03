import {
  AlertTriangle,
  ChevronLeft,
  ChevronRight,
  Download,
  ImageOff,
  Loader2,
  RotateCcw,
  RotateCw,
  X,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  buildMediaSaveFileName,
  formatByteSize,
  getViewerWxamBadgeMeta,
  type LightboxMediaItem,
  type ViewerMediaLoader,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  parseAppError,
  type ResolvedMediaDto,
  saveCachedMediaAs,
  type ViewerAccountContextDto,
} from "@/lib/tauri";

export interface ImageLightboxProps {
  accountContext?: ViewerAccountContextDto | null;
  items: LightboxMediaItem[];
  activeId: string | null;
  mediaLoader: ViewerMediaLoader;
  onSelectId: (id: string) => void;
  onClose: () => void;
  onAccountBusy?: (err: AppError) => void;
}

const MIN_ZOOM = 0.25;
const MAX_ZOOM = 5.0;
const ZOOM_STEP = 0.25;

export function ImageLightbox({
  accountContext = null,
  items,
  activeId,
  mediaLoader,
  onSelectId,
  onClose,
  onAccountBusy,
}: ImageLightboxProps) {
  const activeIndex = useMemo(() => {
    if (!activeId) {
      return -1;
    }
    return items.findIndex((item) => item.id === activeId);
  }, [items, activeId]);

  const currentItem = activeIndex >= 0 ? items[activeIndex] : null;
  const currentItemId = currentItem?.id ?? null;
  const currentItemRef = useRef<LightboxMediaItem | null>(currentItem);
  currentItemRef.current = currentItem;

  const [loading, setLoading] = useState(false);
  const [imageUrl, setImageUrl] = useState<string | null>(null);
  const [poolKey, setPoolKey] = useState<string | null>(null);
  const [resolvedInfo, setResolvedInfo] = useState<ResolvedMediaDto | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [imageLoadFailed, setImageLoadFailed] = useState(false);

  const [scale, setScale] = useState(1);
  const [rotation, setRotation] = useState(0);
  const [offset, setOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [isDragging, setIsDragging] = useState(false);
  const dragStartRef = useRef<{
    clientX: number;
    clientY: number;
    origX: number;
    origY: number;
  } | null>(null);

  const [saving, setSaving] = useState(false);
  const [saveNotice, setSaveNotice] = useState<{
    kind: "success" | "info" | "error";
    text: string;
  } | null>(null);

  const resetTransform = useCallback(() => {
    setScale(1);
    setRotation(0);
    setOffset({ x: 0, y: 0 });
  }, []);

  const handleZoomBy = useCallback((delta: number) => {
    setScale((prev) => {
      const next = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Number((prev + delta).toFixed(2))));
      if (next <= 1) {
        setOffset({ x: 0, y: 0 });
      }
      return next;
    });
  }, []);

  const handleRotate = useCallback((deltaDeg: number) => {
    setRotation((prev) => (prev + deltaDeg + 360) % 360);
  }, []);

  const handleGoPrev = useCallback(() => {
    if (activeIndex > 0) {
      onSelectId(items[activeIndex - 1].id);
    }
  }, [activeIndex, items, onSelectId]);

  const handleGoNext = useCallback(() => {
    if (activeIndex >= 0 && activeIndex + 1 < items.length) {
      onSelectId(items[activeIndex + 1].id);
    }
  }, [activeIndex, items, onSelectId]);

  useEffect(() => {
    const itemSnapshot = currentItemRef.current;
    if (!currentItemId || !itemSnapshot) {
      return;
    }
    resetTransform();
    setSaveNotice(null);
    setImageLoadFailed(false);
    setErrorMsg(null);
    setImageUrl(null);
    setPoolKey(null);
    setResolvedInfo(null);
    setLoading(true);

    let cancelled = false;
    void mediaLoader
      .loadImageUrl({
        md5: itemSnapshot.md5,
        localFileStem: itemSnapshot.localFileStem,
        thumbMd5: itemSnapshot.thumbMd5,
        recordDataId: itemSnapshot.recordDataId,
        timestamp: itemSnapshot.timestamp,
        sessionId: itemSnapshot.sessionId,
        kind: itemSnapshot.kind,
        variant: "original",
        isStale: () => cancelled,
      })
      .then((res) => {
        if (cancelled) {
          return;
        }
        if (res) {
          setImageUrl(res.url);
          setPoolKey(res.poolKey);
          setResolvedInfo(res.resolved);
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
          setErrorMsg(parsed.message);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [currentItemId, mediaLoader, onAccountBusy, resetTransform]);

  useEffect(() => {
    if (!poolKey || !imageUrl) {
      return;
    }
    mediaLoader.retainImage(poolKey);
    return () => {
      mediaLoader.releaseImage(poolKey);
    };
  }, [poolKey, imageUrl, mediaLoader]);

  useEffect(() => {
    if (!currentItem) {
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        handleGoPrev();
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        handleGoNext();
      } else if (e.key === "+" || e.key === "=") {
        e.preventDefault();
        handleZoomBy(ZOOM_STEP);
      } else if (e.key === "-") {
        e.preventDefault();
        handleZoomBy(-ZOOM_STEP);
      } else if (e.key === "0") {
        e.preventDefault();
        resetTransform();
      } else if (e.key === "r" || e.key === "R") {
        e.preventDefault();
        handleRotate(90);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    currentItem,
    handleGoNext,
    handleGoPrev,
    handleRotate,
    handleZoomBy,
    onClose,
    resetTransform,
  ]);

  if (!currentItem) {
    return null;
  }

  const wxamBadge = accountContext ? getViewerWxamBadgeMeta(accountContext) : null;
  const isAnimated =
    resolvedInfo?.mime_type === "image/gif" ||
    resolvedInfo?.mime_type === "image/webp" ||
    currentItem.suggestedExt === "gif";
  const cacheKey = resolvedInfo?.cache_key ?? null;

  const handleSaveAs = async () => {
    if (!currentItem || !cacheKey || saving) {
      return;
    }
    setSaving(true);
    setSaveNotice(null);
    try {
      const suggested = buildMediaSaveFileName(
        currentItem,
        cacheKey,
        resolvedInfo?.mime_type,
      );
      const result = await saveCachedMediaAs({
        account_id: accountContext?.account_id ?? null,
        cache_key: cacheKey,
        suggested_file_name: suggested,
      });
      if (result.cancelled) {
        setSaveNotice({ kind: "info", text: "已取消另存为" });
      } else if (result.saved) {
        setSaveNotice({
          kind: "success",
          text: `已保存（${formatByteSize(result.byte_len)}）：${result.saved_path ?? suggested}`,
        });
      }
    } catch (err: unknown) {
      const parsed = parseAppError(err);
      setSaveNotice({ kind: "error", text: parsed.message });
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={currentItem.title}
      className="fixed inset-0 z-[60] flex flex-col bg-black/88 text-white backdrop-blur-xs select-none"
      onClick={onClose}
    >
      {/* 顶栏工具条 */}
      <div
        className="flex shrink-0 items-center justify-between gap-3 border-b border-white/10 bg-black/40 px-4 py-2.5"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate text-sm font-medium">{currentItem.title}</span>
          <Badge variant="secondary" className="bg-white/15 font-mono text-[11px] text-white">
            {activeIndex + 1} / {items.length}
          </Badge>
          {isAnimated && (
            <Badge className="bg-emerald-500/85 text-[10px] text-white">动图</Badge>
          )}
          {resolvedInfo?.status === "fallback_thumbnail" && (
            <Badge variant="warning" className="gap-1 text-[10px]">
              <AlertTriangle className="h-3 w-3" />
              <span>缩略图降级</span>
            </Badge>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 text-white/90 hover:bg-white/15 hover:text-white"
            onClick={() => handleZoomBy(-ZOOM_STEP)}
            disabled={scale <= MIN_ZOOM}
            title="缩小 (-)"
            aria-label="缩小"
          >
            <ZoomOut className="h-4 w-4" />
          </Button>
          <span className="w-12 text-center font-mono text-xs text-white/85">
            {Math.round(scale * 100)}%
          </span>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 text-white/90 hover:bg-white/15 hover:text-white"
            onClick={() => handleZoomBy(ZOOM_STEP)}
            disabled={scale >= MAX_ZOOM}
            title="放大 (+)"
            aria-label="放大"
          >
            <ZoomIn className="h-4 w-4" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 text-white/90 hover:bg-white/15 hover:text-white"
            onClick={() => handleRotate(-90)}
            title="逆时针旋转 90°"
            aria-label="逆时针旋转"
          >
            <RotateCcw className="h-4 w-4" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 text-white/90 hover:bg-white/15 hover:text-white"
            onClick={() => handleRotate(90)}
            title="顺时针旋转 90° (R)"
            aria-label="顺时针旋转"
          >
            <RotateCw className="h-4 w-4" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-8 px-2 text-xs text-white/90 hover:bg-white/15 hover:text-white"
            onClick={resetTransform}
            title="重置缩放与旋转 (0)"
          >
            1:1
          </Button>
          <Button
            type="button"
            variant="secondary"
            size="sm"
            className="ml-1 h-8 gap-1.5 bg-white/15 px-2.5 text-xs text-white hover:bg-white/25"
            disabled={!cacheKey || saving}
            onClick={() => void handleSaveAs()}
            title="安全另存为到本地受控外部路径"
          >
            {saving ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Download className="h-3.5 w-3.5" />
            )}
            <span>另存为</span>
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="ml-1 h-8 w-8 text-white/90 hover:bg-white/15 hover:text-white"
            onClick={onClose}
            aria-label="关闭大图查看器"
            title="关闭 (Esc)"
          >
            <X className="h-4 w-4" />
          </Button>
        </div>
      </div>

      {/* 主画布区域（滚轮缩放 + 拖拽平移 + 左右切图） */}
      <div
        className="relative flex flex-1 items-center justify-center overflow-hidden p-6"
        onWheel={(e) => {
          e.preventDefault();
          handleZoomBy(e.deltaY < 0 ? ZOOM_STEP : -ZOOM_STEP);
        }}
        onPointerMove={(e) => {
          const start = dragStartRef.current;
          if (!start) {
            return;
          }
          setOffset({
            x: start.origX + (e.clientX - start.clientX),
            y: start.origY + (e.clientY - start.clientY),
          });
        }}
        onPointerUp={() => {
          dragStartRef.current = null;
          setIsDragging(false);
        }}
        onPointerLeave={() => {
          dragStartRef.current = null;
          setIsDragging(false);
        }}
      >
        {activeIndex > 0 && (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="上一张"
            onClick={(e) => {
              e.stopPropagation();
              handleGoPrev();
            }}
            className="absolute left-3 top-1/2 z-10 h-11 w-11 -translate-y-1/2 rounded-full bg-black/50 text-white hover:bg-black/75 hover:text-white"
          >
            <ChevronLeft className="h-6 w-6" />
          </Button>
        )}

        {activeIndex >= 0 && activeIndex + 1 < items.length && (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="下一张"
            onClick={(e) => {
              e.stopPropagation();
              handleGoNext();
            }}
            className="absolute right-3 top-1/2 z-10 h-11 w-11 -translate-y-1/2 rounded-full bg-black/50 text-white hover:bg-black/75 hover:text-white"
          >
            <ChevronRight className="h-6 w-6" />
          </Button>
        )}

        <div
          className="flex max-h-full max-w-full items-center justify-center"
          onClick={(e) => e.stopPropagation()}
        >
          {loading ? (
            <div className="flex flex-col items-center gap-2.5 text-xs text-white/75">
              <Loader2 className="h-7 w-7 animate-spin" />
              <span>正在读取并解码原图...</span>
            </div>
          ) : imageUrl && !imageLoadFailed ? (
            <img
              src={imageUrl}
              alt={currentItem.title}
              draggable={false}
              onError={() => setImageLoadFailed(true)}
              onPointerDown={(e) => {
                if (scale <= 1) {
                  return;
                }
                e.preventDefault();
                dragStartRef.current = {
                  clientX: e.clientX,
                  clientY: e.clientY,
                  origX: offset.x,
                  origY: offset.y,
                };
                setIsDragging(true);
              }}
              style={{
                transform: `translate(${offset.x}px, ${offset.y}px) scale(${scale}) rotate(${rotation}deg)`,
                transition: isDragging ? "none" : "transform 120ms ease-out",
                cursor: scale > 1 ? (isDragging ? "grabbing" : "grab") : "default",
              }}
              className="max-h-[78vh] max-w-[88vw] rounded object-contain shadow-2xl"
            />
          ) : (
            <div className="flex max-w-md flex-col items-center gap-2 rounded-xl border border-white/15 bg-black/50 p-6 text-center text-xs text-white/80">
              <ImageOff className="h-9 w-9 opacity-65" />
              <div className="font-medium text-white">
                {imageLoadFailed ? "图片加载失败" : "无法加载该媒体文件"}
              </div>
              <div className="text-white/70">
                {errorMsg ||
                  resolvedInfo?.fallback_reason ||
                  (wxamBadge?.source === "none"
                    ? "未检测到可用 FFmpeg 组件或原图缺失，离线绝不请求远端 CDN。"
                    : "本地磁盘未找到原图与缩略图缓存（纯离线只读）。")}
              </div>
            </div>
          )}
        </div>
      </div>

      {/* 底栏信息与保存状态反馈 */}
      <div
        className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-white/10 bg-black/45 px-4 py-2 text-[11px] text-white/80"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <span>发送者：{currentItem.senderName}</span>
          {currentItem.subtitle && (
            <>
              <span>·</span>
              <span>{currentItem.subtitle}</span>
            </>
          )}
          {currentItem.caption && (
            <>
              <span>·</span>
              <span className="truncate text-white">{currentItem.caption}</span>
            </>
          )}
          {currentItem.width && currentItem.height && (
            <>
              <span>·</span>
              <span className="font-mono">
                {currentItem.width}×{currentItem.height}
              </span>
            </>
          )}
          {currentItem.byteLength !== null && (
            <>
              <span>·</span>
              <span>{formatByteSize(currentItem.byteLength)}</span>
            </>
          )}
          {currentItem.md5 && (
            <>
              <span>·</span>
              <span className="font-mono text-white/60">
                MD5 {currentItem.md5.slice(0, 12)}
              </span>
            </>
          )}
        </div>

        <div className="flex items-center gap-3">
          {saveNotice ? (
            <span
              className={
                saveNotice.kind === "error"
                  ? "text-red-300"
                  : saveNotice.kind === "success"
                    ? "text-emerald-300"
                    : "text-white/80"
              }
            >
              {saveNotice.text}
            </span>
          ) : (
            <span className="hidden text-white/55 sm:inline">
              滚轮缩放 · ←/→ 翻页 · R 旋转 · 0 重置 · Esc 关闭
            </span>
          )}
        </div>
      </div>
    </div>
  );
}
