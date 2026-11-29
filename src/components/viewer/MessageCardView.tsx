import {
  AlertTriangle,
  AppWindow,
  ArrowLeftRight,
  ExternalLink,
  FileText,
  Film,
  Gift,
  HelpCircle,
  Loader2,
  MapPin,
  Phone,
  Smile,
} from "lucide-react";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import {
  formatByteSize,
  formatDurationSec,
} from "@/components/viewer/viewerUtils";
import {
  type AppError,
  type AttachmentMetaDto,
  getAttachmentMetadata,
  parseAppError,
  type ViewerInfoCardCategory,
  type ViewerInfoCardDto,
  type ViewerMessageContentDto,
} from "@/lib/tauri";
import { cn } from "@/lib/utils";

export interface MessageCardViewProps {
  content: Extract<
    ViewerMessageContentDto,
    {
      type:
        | "video"
        | "file"
        | "link"
        | "emoji"
        | "red_packet"
        | "transfer"
        | "call"
        | "location"
        | "mini_program";
    }
  >;
  isSelf: boolean;
  fallbackReason?: string;
  onAccountBusy?: (err: AppError) => void;
}

const CATEGORY_META: Record<
  ViewerInfoCardCategory,
  {
    label: string;
    icon: typeof Gift;
    accentClass: string;
  }
> = {
  red_packet: {
    label: "微信红包",
    icon: Gift,
    accentClass: "border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300",
  },
  transfer: {
    label: "转账",
    icon: ArrowLeftRight,
    accentClass: "border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300",
  },
  call: {
    label: "音视频通话",
    icon: Phone,
    accentClass: "border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300",
  },
  location: {
    label: "位置分享",
    icon: MapPin,
    accentClass: "border-sky-500/35 bg-sky-500/10 text-sky-700 dark:text-sky-300",
  },
  mini_program: {
    label: "小程序",
    icon: AppWindow,
    accentClass: "border-indigo-500/35 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300",
  },
  link: {
    label: "链接摘要",
    icon: ExternalLink,
    accentClass: "border-blue-500/30 bg-blue-500/10 text-blue-700 dark:text-blue-300",
  },
  file: {
    label: "文件",
    icon: FileText,
    accentClass: "border-slate-500/30 bg-slate-500/10 text-slate-700 dark:text-slate-300",
  },
  emoji: {
    label: "本地表情",
    icon: Smile,
    accentClass: "border-amber-500/30 bg-amber-500/10 text-amber-700 dark:text-amber-300",
  },
  unknown: {
    label: "只读卡片",
    icon: HelpCircle,
    accentClass: "border-border bg-muted text-muted-foreground",
  },
};

function InfoCardBody({
  card,
  fallbackReason,
}: {
  card: ViewerInfoCardDto;
  fallbackReason?: string;
}) {
  const meta = CATEGORY_META[card.category] ?? CATEGORY_META.unknown;
  const Icon = meta.icon;

  return (
    <div className="w-64 sm:w-72 rounded-lg border bg-card text-card-foreground shadow-xs overflow-hidden">
      <div className={cn("flex items-center gap-2 border-b px-3 py-2 text-xs font-medium", meta.accentClass)}>
        <Icon className="h-3.5 w-3.5 shrink-0" />
        <span>{meta.label}</span>
        <span className="ml-auto text-[10px] opacity-80">只读</span>
      </div>
      <div className="space-y-1.5 p-3">
        <div className="text-sm font-medium leading-snug break-words">
          {card.title || meta.label}
        </div>
        {card.subtitle && (
          <div className="text-xs text-muted-foreground break-words">
            {card.subtitle}
          </div>
        )}
        {fallbackReason && (
          <div className="flex items-start gap-1.5 rounded-md border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-[11px] leading-snug text-amber-800 dark:text-amber-200 break-words">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
            <span>{fallbackReason}</span>
          </div>
        )}
        {card.details.length > 0 && (
          <div className="mt-2 space-y-1 border-t pt-2 text-[11px]">
            {card.details.map(([label, value], idx) => (
              <div
                key={`${label}-${idx}`}
                className="flex items-start justify-between gap-2"
              >
                <span className="shrink-0 text-muted-foreground">{label}</span>
                <span className="text-right font-mono break-all text-foreground/90">
                  {value}
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

function AttachmentProbeSection({
  md5,
  onAccountBusy,
}: {
  md5: string | null;
  onAccountBusy?: (err: AppError) => void;
}) {
  const [loading, setLoading] = useState(false);
  const [meta, setMeta] = useState<AttachmentMetaDto | null | undefined>(
    undefined,
  );
  const [errorText, setErrorText] = useState<string | null>(null);

  if (!md5) {
    return null;
  }

  const handleProbe = async () => {
    setLoading(true);
    setErrorText(null);
    try {
      const result = await getAttachmentMetadata(md5);
      setMeta(result);
    } catch (err) {
      const parsed = parseAppError(err);
      if (parsed.code === "ACCOUNT_BUSY") {
        onAccountBusy?.(parsed);
      }
      setErrorText(parsed.message);
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="mt-2 border-t pt-2 text-[11px]">
      {meta === undefined ? (
        <button
          type="button"
          disabled={loading}
          onClick={() => void handleProbe()}
          className="inline-flex cursor-pointer items-center gap-1 text-primary hover:underline disabled:opacity-50"
        >
          {loading && <Loader2 className="h-3 w-3 animate-spin" />}
          <span>{loading ? "正在查询 hardlink.db..." : "检查本地附件状态"}</span>
        </button>
      ) : meta === null ? (
        <span className="text-muted-foreground">
          hardlink.db 中无此 MD5 索引记录
        </span>
      ) : (
        <div className="space-y-1">
          <div className="flex items-center gap-1.5">
            <Badge variant={meta.exists_locally ? "success" : "warning"}>
              {meta.exists_locally ? "本地磁盘存在" : "本地文件缺失"}
            </Badge>
            {meta.file_size !== null && (
              <span className="font-mono text-muted-foreground">
                {formatByteSize(meta.file_size)}
              </span>
            )}
          </div>
          <div
            className="truncate font-mono text-[10px] text-muted-foreground"
            title={meta.relative_path}
          >
            {meta.relative_path}
          </div>
        </div>
      )}
      {errorText && (
        <div className="mt-1 text-destructive">{errorText}</div>
      )}
    </div>
  );
}

export function MessageCardView({
  content,
  fallbackReason,
  onAccountBusy,
}: MessageCardViewProps) {
  switch (content.type) {
    case "link": {
      return (
        <div className="w-68 sm:w-80 rounded-lg border bg-card p-3 text-card-foreground shadow-xs space-y-1.5">
          <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
            <span className="inline-flex items-center gap-1 font-medium">
              <ExternalLink className="h-3 w-3" />
              <span>{content.source_name || content.card.subtitle || "只读外链摘要"}</span>
            </span>
            <Badge variant="outline" className="text-[10px]">
              不自动外连
            </Badge>
          </div>
          <div className="text-sm font-medium leading-snug break-words">
            {content.title || content.card.title || "链接消息"}
          </div>
          {content.description && (
            <p className="text-xs text-muted-foreground line-clamp-3 break-words">
              {content.description}
            </p>
          )}
          {content.url && (
            <div className="rounded bg-muted/70 px-2 py-1 font-mono text-[10px] text-muted-foreground break-all select-all">
              {content.url}
            </div>
          )}
        </div>
      );
    }

    case "file": {
      const extLabel = content.ext
        ? content.ext.toUpperCase()
        : content.file_name.includes(".")
          ? content.file_name.split(".").pop()?.toUpperCase() ?? "FILE"
          : "FILE";
      return (
        <div className="w-64 sm:w-72 rounded-lg border bg-card p-3 text-card-foreground shadow-xs">
          <div className="flex items-start gap-2.5">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md border bg-muted font-mono text-[10px] font-semibold text-muted-foreground">
              {extLabel.slice(0, 5)}
            </div>
            <div className="min-w-0 flex-1 space-y-1">
              <div
                className="text-sm font-medium leading-snug break-all"
                title={content.file_name}
              >
                {content.file_name || "未命名文件"}
              </div>
              <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                <span>{formatByteSize(content.size_bytes)}</span>
                {content.md5 && (
                  <span className="font-mono">MD5 {content.md5.slice(0, 8)}</span>
                )}
              </div>
            </div>
          </div>
          <AttachmentProbeSection
            md5={content.md5}
            onAccountBusy={onAccountBusy}
          />
        </div>
      );
    }

    case "video": {
      return (
        <div className="w-64 sm:w-72 rounded-lg border bg-card p-3 text-card-foreground shadow-xs">
          <div className="flex items-start gap-2.5">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md border bg-muted text-muted-foreground">
              <Film className="h-5 w-5" />
            </div>
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex items-center justify-between gap-2">
                <span className="text-sm font-medium">视频消息（只读）</span>
                <Badge variant="secondary" className="font-mono text-[10px]">
                  {formatDurationSec(content.play_length_sec)}
                </Badge>
              </div>
              <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
                <span>体积：{formatByteSize(content.length)}</span>
                {content.md5 && (
                  <span className="font-mono">MD5 {content.md5.slice(0, 8)}</span>
                )}
              </div>
            </div>
          </div>
          <AttachmentProbeSection
            md5={content.md5}
            onAccountBusy={onAccountBusy}
          />
        </div>
      );
    }

    case "emoji": {
      const normalizedReason = fallbackReason?.trim();
      return (
        <InfoCardBody
          card={content.card}
          fallbackReason={normalizedReason || undefined}
        />
      );
    }

    case "red_packet":
    case "transfer":
    case "call":
    case "location":
    case "mini_program": {
      return <InfoCardBody card={content.card} />;
    }
  }
}
