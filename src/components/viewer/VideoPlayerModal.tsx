import {
  AlertTriangle,
  Film,
  Loader2,
  VideoOff,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  formatByteSize,
  formatDurationSec,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  parseAppError,
  readCachedMedia,
  type ResolvedVideoDto,
  resolveViewerVideo,
  type ViewerMessageDto,
} from "@/lib/tauri";

export interface VideoPlayerModalProps {
  message: ViewerMessageDto | null;
  onClose: () => void;
  onAccountBusy?: (err: AppError) => void;
}

export function VideoPlayerModal({
  message,
  onClose,
  onAccountBusy,
}: VideoPlayerModalProps) {
  const [loading, setLoading] = useState(false);
  const [resolved, setResolved] = useState<ResolvedVideoDto | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [videoPlaybackError, setVideoPlaybackError] = useState<string | null>(
    null,
  );
  const [thumbBlobUrl, setThumbBlobUrl] = useState<string | null>(null);

  const videoContent =
    message && message.content.type === "video" ? message.content : null;
  const videoMd5 = videoContent?.md5 ?? null;
  const videoTimestamp = message?.timestamp ?? null;

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && message) {
        event.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [message, onClose]);

  useEffect(() => {
    if (!message || !videoContent) {
      setLoading(false);
      setResolved(null);
      setErrorMsg(null);
      setVideoPlaybackError(null);
      setThumbBlobUrl((prev) => {
        if (prev) {
          URL.revokeObjectURL(prev);
        }
        return null;
      });
      return;
    }

    let cancelled = false;
    let createdBlobUrl: string | null = null;

    setLoading(true);
    setResolved(null);
    setErrorMsg(null);
    setVideoPlaybackError(null);
    setThumbBlobUrl((prev) => {
      if (prev) {
        URL.revokeObjectURL(prev);
      }
      return null;
    });

    if (!videoMd5) {
      setLoading(false);
      setResolved({
        status: "not_found",
        stream_url: null,
        mime_type: null,
        file_size: null,
        thumb_cache_key: null,
        thumb_mime_type: null,
        reason: "该视频消息缺少 MD5 索引，无法定位本地源文件或缩略图。",
      });
      return;
    }

    void resolveViewerVideo({
      md5: videoMd5,
      timestamp: videoTimestamp,
    })
      .then(async (dto) => {
        if (cancelled) {
          return;
        }
        setResolved(dto);
        if (dto.status === "fallback_thumbnail" && dto.thumb_cache_key) {
          try {
            const bytes = await readCachedMedia(dto.thumb_cache_key);
            if (cancelled) {
              return;
            }
            const blob = new Blob([bytes], {
              type: dto.thumb_mime_type ?? "image/jpeg",
            });
            createdBlobUrl = URL.createObjectURL(blob);
            setThumbBlobUrl(createdBlobUrl);
          } catch {
            // 忽略缩略图读取失败，保留原因文案展示
          }
        }
      })
      .catch((err) => {
        if (cancelled) {
          return;
        }
        const parsed = parseAppError(err);
        if (parsed.code === "ACCOUNT_BUSY") {
          onAccountBusy?.(parsed);
        }
        setErrorMsg(`${parsed.message}${parsed.hint ? `（${parsed.hint}）` : ""}`);
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
      if (createdBlobUrl) {
        URL.revokeObjectURL(createdBlobUrl);
      }
    };
  }, [message, videoContent, videoMd5, videoTimestamp, onAccountBusy]);

  if (!message || !videoContent) {
    return null;
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-label="本地视频播放预览"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="flex max-h-[90vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border bg-card text-card-foreground shadow-xl">
        <div className="flex items-center justify-between gap-3 border-b px-4 py-3">
          <div className="flex min-w-0 items-center gap-2">
            <Film className="h-4 w-4 shrink-0 text-primary" />
            <span className="truncate text-sm font-medium">
              本地视频播放预览
            </span>
            <Badge variant="outline" className="font-mono text-[10px]">
              {formatDurationSec(videoContent.play_length_sec)}
            </Badge>
            {(resolved?.file_size ?? videoContent.length) !== null && (
              <Badge variant="secondary" className="font-mono text-[10px]">
                {formatByteSize(resolved?.file_size ?? videoContent.length)}
              </Badge>
            )}
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="关闭视频播放弹窗"
            onClick={onClose}
          >
            <X className="h-4 w-4" />
          </Button>
        </div>

        <div className="flex flex-1 flex-col items-center justify-center overflow-auto bg-black/90 p-4">
          {loading ? (
            <div className="flex flex-col items-center gap-2 py-12 text-xs text-white/75">
              <Loader2 className="h-6 w-6 animate-spin" />
              <span>正在校验并挂载本地视频流...</span>
            </div>
          ) : errorMsg ? (
            <div className="flex max-w-md items-start gap-2.5 rounded-lg border border-destructive/40 bg-destructive/15 px-4 py-3 text-xs text-red-100">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-red-300" />
              <span>{errorMsg}</span>
            </div>
          ) : resolved?.status === "stream_ready" && resolved.stream_url ? (
            <div className="w-full space-y-2">
              <video
                key={resolved.stream_url}
                src={resolved.stream_url}
                controls
                autoPlay
                preload="metadata"
                className="max-h-[68vh] w-full rounded-lg bg-black outline-none"
                onError={() =>
                  setVideoPlaybackError(
                    "内置视频组件无法解码该容器或编码格式（常见于 H.265/MKV/AVI），建议使用导出或系统播放器查看。",
                  )
                }
              />
              {videoPlaybackError && (
                <div className="flex items-start gap-2 rounded-md border border-amber-500/40 bg-amber-500/15 px-3 py-2 text-xs text-amber-100">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-300" />
                  <span>{videoPlaybackError}</span>
                </div>
              )}
            </div>
          ) : resolved?.status === "fallback_thumbnail" ? (
            <div className="flex flex-col items-center gap-3 py-4">
              {thumbBlobUrl ? (
                <img
                  src={thumbBlobUrl}
                  alt="视频本地缩略图"
                  className="max-h-[55vh] rounded-lg border border-white/15 object-contain"
                />
              ) : (
                <div className="flex h-40 w-64 items-center justify-center rounded-lg border border-white/15 bg-white/5 text-white/60">
                  <VideoOff className="h-8 w-8" />
                </div>
              )}
              {resolved.reason && (
                <div className="max-w-lg rounded-md border border-amber-500/40 bg-amber-500/15 px-3 py-2 text-xs text-amber-100">
                  {resolved.reason}
                </div>
              )}
            </div>
          ) : (
            <div className="flex flex-col items-center gap-2 py-12 text-center text-xs text-white/75">
              <VideoOff className="h-8 w-8 text-white/50" />
              <p className="max-w-md">
                {resolved?.reason ??
                  "本地未找到该视频源文件与缩略图（纯离线只读，不请求远端视频）。"}
              </p>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
