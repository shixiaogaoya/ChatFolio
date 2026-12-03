import {
  ChevronDown,
  ChevronUp,
  Download,
  FileText,
  Gauge,
  ListMusic,
  Loader2,
  Pause,
  Play,
  Volume2,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import {
  formatDurationMs,
  formatVoiceTimeSec,
  getNextPlaybackRate,
  getViewerMessageKey,
  type VoicePlaybackRate,
  type VoicePlaybackState,
} from "@/components/viewer/viewerUtils";
import type { ViewerMessageDto } from "@/lib/tauri";
import { cn } from "@/lib/utils";

const TRANSCRIPT_PREVIEW_LIMIT = 160;

export interface VoiceMessageBubbleProps {
  message: ViewerMessageDto;
  voiceState: VoicePlaybackState;
  onToggleVoice: (message: ViewerMessageDto) => void;
  onSeekVoice: (message: ViewerMessageDto, timeSec: number) => void;
  onChangeVoiceRate: (rate: VoicePlaybackRate) => void;
  onToggleVoiceAutoPlay: () => void;
  onSaveVoiceWav: (message: ViewerMessageDto) => void;
}

export function VoiceMessageBubble({
  message,
  voiceState,
  onToggleVoice,
  onSeekVoice,
  onChangeVoiceRate,
  onToggleVoiceAutoPlay,
  onSaveVoiceWav,
}: VoiceMessageBubbleProps) {
  const [isSeeking, setIsSeeking] = useState(false);
  const [draftSec, setDraftSec] = useState(0);
  const [transcriptExpanded, setTranscriptExpanded] = useState(false);

  const msgKey = getViewerMessageKey(message);
  const isCurrent = voiceState.activeKey === msgKey;

  useEffect(() => {
    if (!isCurrent) {
      setIsSeeking(false);
      setDraftSec(0);
    }
  }, [isCurrent]);

  if (message.content.type !== "voice") {
    return null;
  }

  const content = message.content;
  const isLoading = voiceState.loadingKey === msgKey;
  const isPlaying = isCurrent && voiceState.isPlaying;
  const isSaving = voiceState.savingKey === msgKey;
  const hasError = voiceState.errorKey === msgKey;
  const notice =
    voiceState.saveNotice?.key === msgKey ? voiceState.saveNotice : null;

  const nominalSec =
    typeof content.length_ms === "number" && content.length_ms > 0
      ? content.length_ms / 1000
      : 0;
  const effectiveDuration =
    isCurrent && voiceState.durationSec > 0 ? voiceState.durationSec : nominalSec;

  const currentSec = isCurrent
    ? isSeeking
      ? draftSec
      : Math.min(voiceState.currentTimeSec, effectiveDuration || voiceState.currentTimeSec)
    : 0;
  const canSeek = isCurrent && effectiveDuration > 0 && !isLoading;
  const durationBadgeWidth =
    Math.max(1, Math.round(nominalSec || 1)) >= 15
      ? "w-72"
      : Math.max(1, Math.round(nominalSec || 1)) >= 6
        ? "w-64"
        : "w-56";

  const transcript = content.transcript?.trim() ?? "";
  const isLongTranscript = transcript.length > TRANSCRIPT_PREVIEW_LIMIT;
  const displayedTranscript =
    isLongTranscript && !transcriptExpanded
      ? `${transcript.slice(0, TRANSCRIPT_PREVIEW_LIMIT)}...`
      : transcript;

  const commitSeek = (nextSec: number) => {
    setIsSeeking(false);
    onSeekVoice(message, nextSec);
  };

  return (
    <div className={cn("space-y-1.5", message.is_self && "flex flex-col items-end")}>
      <div
        className={cn(
          "max-w-full rounded-2xl border px-3 py-2 text-xs shadow-xs transition",
          durationBadgeWidth,
          isCurrent
            ? "border-primary/70 bg-primary/10 text-foreground"
            : message.is_self
              ? "[background-color:var(--bubble-self)] [color:var(--bubble-self-foreground)] [border-color:var(--bubble-self-border)] rounded-tr-xs"
              : "bg-card text-card-foreground rounded-tl-xs",
        )}
      >
        {/* 主播放行 */}
        <div className="flex items-center justify-between gap-2">
          <button
            type="button"
            disabled={isLoading}
            onClick={() => onToggleVoice(message)}
            className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left disabled:cursor-wait"
            title={isPlaying ? "暂停播放" : "点击本地解码并播放"}
          >
            <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-background/70 text-foreground shadow-2xs">
              {isLoading ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : isPlaying ? (
                <Pause className="h-3.5 w-3.5" />
              ) : (
                <Play className="h-3.5 w-3.5 translate-x-[0.5px]" />
              )}
            </span>
            <Volume2
              className={cn("h-3.5 w-3.5 shrink-0", isPlaying && "animate-pulse text-primary")}
            />
            <span className="truncate font-medium">
              {isLoading ? "转码中..." : isPlaying ? "播放中" : isCurrent ? "已暂停" : "语音"}
            </span>
          </button>

          <span className="shrink-0 font-mono text-[11px] font-medium">
            {isCurrent && effectiveDuration > 0
              ? `${formatVoiceTimeSec(currentSec)} / ${formatVoiceTimeSec(effectiveDuration)}`
              : formatDurationMs(content.length_ms)}
          </span>
        </div>

        {/* 进度拖动条 */}
        <div className="mt-1.5 flex items-center gap-2">
          <input
            type="range"
            min={0}
            max={effectiveDuration > 0 ? effectiveDuration : 1}
            step={0.05}
            value={canSeek ? currentSec : 0}
            disabled={!canSeek}
            aria-label="语音播放进度"
            onPointerDown={() => {
              if (canSeek) {
                setIsSeeking(true);
                setDraftSec(currentSec);
              }
            }}
            onChange={(e) => {
              const nextVal = Number(e.target.value);
              setDraftSec(nextVal);
              if (!isSeeking && canSeek) {
                onSeekVoice(message, nextVal);
              }
            }}
            onPointerUp={(e) => {
              if (canSeek) {
                commitSeek(Number(e.currentTarget.value));
              } else {
                setIsSeeking(false);
              }
            }}
            onPointerCancel={() => {
              setIsSeeking(false);
            }}
            onBlur={() => {
              setIsSeeking(false);
            }}
            onKeyUp={(e) => {
              if (
                canSeek &&
                ["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)
              ) {
                commitSeek(Number(e.currentTarget.value));
              }
            }}
            className="h-1.5 w-full cursor-pointer accent-primary disabled:cursor-default disabled:opacity-45"
          />
        </div>

        {/* 倍速、连播与单条另存 WAV 控制行 */}
        <div className="mt-1.5 flex flex-wrap items-center justify-between gap-1 text-[10px]">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() =>
                onChangeVoiceRate(getNextPlaybackRate(voiceState.playbackRate))
              }
              className={cn(
                "inline-flex cursor-pointer items-center gap-0.5 rounded border px-1.5 py-0.5 font-mono transition hover:bg-accent",
                voiceState.playbackRate !== 1 &&
                  "border-primary/60 bg-primary/15 text-primary font-semibold",
              )}
              title="切换语音播放倍速（1x / 1.25x / 1.5x / 2x）"
            >
              <Gauge className="h-2.5 w-2.5" />
              <span>{voiceState.playbackRate}x</span>
            </button>

            <button
              type="button"
              onClick={onToggleVoiceAutoPlay}
              className={cn(
                "inline-flex cursor-pointer items-center gap-0.5 rounded border px-1.5 py-0.5 transition hover:bg-accent",
                voiceState.autoPlayNext
                  ? "border-primary/60 bg-primary/15 text-primary font-medium"
                  : "text-muted-foreground",
              )}
              title="切换播完自动连播下一条语音"
            >
              <ListMusic className="h-2.5 w-2.5" />
              <span>连播</span>
            </button>
          </div>

          <button
            type="button"
            disabled={isSaving}
            onClick={() => onSaveVoiceWav(message)}
            className="inline-flex cursor-pointer items-center gap-1 rounded border px-1.5 py-0.5 transition hover:bg-accent disabled:cursor-wait disabled:opacity-60"
            title="将此条语音解码并另存为 WAV 文件"
          >
            {isSaving ? (
              <Loader2 className="h-2.5 w-2.5 animate-spin" />
            ) : (
              <Download className="h-2.5 w-2.5" />
            )}
            <span>另存 WAV</span>
          </button>
        </div>
      </div>

      {/* 微信 4.x 本地语音转文字卡片 */}
      {transcript && (
        <div
          className={cn(
            "max-w-[340px] rounded-xl border bg-muted/65 px-3 py-2 text-xs text-foreground shadow-2xs",
            message.is_self && "text-left",
          )}
        >
          <div className="mb-1 flex items-center justify-between gap-2">
            <Badge variant="outline" className="gap-1 text-[10px] font-normal">
              <FileText className="h-2.5 w-2.5" />
              <span>语音转文字</span>
            </Badge>
            {isLongTranscript && (
              <button
                type="button"
                onClick={() => setTranscriptExpanded((prev) => !prev)}
                className="inline-flex cursor-pointer items-center gap-0.5 text-[10px] text-primary hover:underline"
              >
                <span>{transcriptExpanded ? "收起" : "展开全文"}</span>
                {transcriptExpanded ? (
                  <ChevronUp className="h-3 w-3" />
                ) : (
                  <ChevronDown className="h-3 w-3" />
                )}
              </button>
            )}
          </div>
          <div className="whitespace-pre-wrap break-words leading-relaxed select-text">
            {displayedTranscript}
          </div>
        </div>
      )}

      {notice && (
        <div
          className={cn(
            "max-w-72 text-[11px]",
            notice.kind === "error"
              ? "text-destructive"
              : notice.kind === "success"
                ? "text-emerald-700 dark:text-emerald-300"
                : "text-muted-foreground",
          )}
        >
          {notice.text}
        </div>
      )}

      {hasError && voiceState.errorMessage && (
        <div className="flex max-w-72 flex-wrap items-center gap-2 text-[11px] text-destructive">
          <span>{voiceState.errorMessage}</span>
          <button
            type="button"
            disabled={isLoading}
            onClick={() => onToggleVoice(message)}
            className="inline-flex cursor-pointer items-center rounded border border-destructive/35 px-1.5 py-0.5 text-[10px] font-medium text-destructive transition-colors hover:bg-destructive/10 disabled:opacity-50"
          >
            点击重试
          </button>
        </div>
      )}
    </div>
  );
}
