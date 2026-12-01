import {
  AlertTriangle,
  AppWindow,
  ArrowLeftRight,
  Check,
  Copy,
  Download,
  ExternalLink,
  FileText,
  FolderSearch,
  Globe,
  HelpCircle,
  Loader2,
  MapPin,
  Phone,
  Play,
  ShieldAlert,
  Smile,
} from "lucide-react";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import {
  formatByteSize,
  formatDurationSec,
} from "@/components/viewer/viewerUtils";
import { renderWechatTextWithEmoticons } from "@/components/viewer/wechatEmoticons";
import {
  type AppError,
  type AttachmentMetaDto,
  getAttachmentMetadata,
  openViewerAttachment,
  parseAppError,
  type ResolvedAttachmentDto,
  resolveViewerAttachment,
  revealViewerAttachment,
  saveViewerAttachmentAs,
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
  timestamp?: number;
  fallbackReason?: string;
  onPlayVideo?: () => void;
  onAccountBusy?: (err: AppError) => void;
}

function findCardDetail(
  card: ViewerInfoCardDto,
  keys: string[],
): string | null {
  for (const [label, value] of card.details) {
    const lower = label.trim().toLowerCase();
    if (keys.some((k) => lower === k || lower.includes(k))) {
      const trimmed = value.trim();
      if (trimmed) {
        return trimmed;
      }
    }
  }
  return null;
}

function getTransferStatusLabel(card: ViewerInfoCardDto): string {
  const paySubType = findCardDetail(card, ["paysubtype", "子类型"]);
  if (paySubType) {
    switch (paySubType) {
      case "1":
        return "待收款 / 发起转账";
      case "3":
      case "9":
        return "已收款";
      case "4":
        return "已退还";
      case "5":
        return "已过期退回";
      case "8":
        return "好友已收款";
      default:
        break;
    }
  }
  const explicitStatus = findCardDetail(card, ["状态"]);
  if (explicitStatus) {
    return explicitStatus;
  }
  if (card.subtitle?.trim()) {
    return card.subtitle.trim();
  }
  return "微信转账";
}

function getFileExtStyle(extLabel: string): string {
  const upper = extLabel.toUpperCase();
  if (upper === "PDF") {
    return "bg-rose-500/12 text-rose-700 border-rose-500/25 dark:text-rose-300";
  }
  if (upper === "DOC" || upper === "DOCX") {
    return "bg-sky-500/12 text-sky-700 border-sky-500/25 dark:text-sky-300";
  }
  if (upper === "XLS" || upper === "XLSX" || upper === "CSV") {
    return "bg-emerald-500/12 text-emerald-700 border-emerald-500/25 dark:text-emerald-300";
  }
  if (upper === "PPT" || upper === "PPTX") {
    return "bg-orange-500/12 text-orange-700 border-orange-500/25 dark:text-orange-300";
  }
  if (upper === "ZIP" || upper === "RAR" || upper === "7Z" || upper === "TAR") {
    return "bg-amber-500/12 text-amber-700 border-amber-500/25 dark:text-amber-300";
  }
  return "bg-muted text-muted-foreground border-border";
}

function extractHostname(url: string | null | undefined): string | null {
  if (!url) {
    return null;
  }
  const match = url.match(/^https?:\/\/([^/?#]+)/i);
  return match?.[1] ?? null;
}

function AttachmentProbeSection({
  md5,
  probeLabel = "检查本地附件",
  onAccountBusy,
}: {
  md5: string | null;
  probeLabel?: string;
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
    <div className="mt-2 border-t border-border/60 pt-2 text-[11px]">
      {meta === undefined ? (
        <button
          type="button"
          disabled={loading}
          onClick={() => void handleProbe()}
          className="inline-flex cursor-pointer items-center gap-1 text-primary hover:underline disabled:opacity-50"
        >
          {loading && <Loader2 className="h-3 w-3 animate-spin" />}
          <span>{loading ? "正在查询..." : probeLabel}</span>
        </button>
      ) : meta === null ? (
        <span className="text-muted-foreground">暂无本地索引记录</span>
      ) : (
        <div className="space-y-1">
          <div className="flex items-center gap-1.5">
            <Badge variant={meta.exists_locally ? "success" : "warning"}>
              {meta.exists_locally ? "本地存在" : "文件缺失"}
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

function FileAttachmentActionsSection({
  md5,
  fileName,
  timestamp,
  onAccountBusy,
}: {
  md5: string | null;
  fileName: string;
  timestamp?: number;
  onAccountBusy?: (err: AppError) => void;
}) {
  const [probing, setProbing] = useState(false);
  const [resolved, setResolved] = useState<ResolvedAttachmentDto | null>(null);
  const [busyAction, setBusyAction] = useState<
    "reveal" | "open" | "save" | null
  >(null);
  const [notice, setNotice] = useState<{
    kind: "success" | "info" | "error";
    text: string;
  } | null>(null);

  const probeInput = {
    md5,
    file_name: fileName || null,
    timestamp: timestamp ?? null,
  };

  const ensureResolved = async (): Promise<ResolvedAttachmentDto | null> => {
    if (resolved) {
      return resolved;
    }
    setProbing(true);
    setNotice(null);
    try {
      const dto = await resolveViewerAttachment(probeInput);
      setResolved(dto);
      return dto;
    } catch (err) {
      const parsed = parseAppError(err);
      if (parsed.code === "ACCOUNT_BUSY") {
        onAccountBusy?.(parsed);
      }
      setNotice({ kind: "error", text: parsed.message });
      return null;
    } finally {
      setProbing(false);
    }
  };

  const handleAction = async (kind: "reveal" | "open" | "save") => {
    setBusyAction(kind);
    setNotice(null);
    try {
      const info = await ensureResolved();
      if (!info || !info.exists_locally) {
        setNotice({
          kind: "error",
          text: info?.open_block_reason ?? "本地未找到该文件附件（纯离线只读）。",
        });
        return;
      }

      if (kind === "reveal") {
        const res = await revealViewerAttachment(probeInput);
        setNotice({ kind: res.ok ? "success" : "error", text: res.message });
      } else if (kind === "open") {
        if (!info.can_direct_open) {
          setNotice({
            kind: "error",
            text:
              info.open_block_reason ??
              "安全拦截：禁止直接打开潜在可执行文件。",
          });
          return;
        }
        const res = await openViewerAttachment(probeInput);
        setNotice({ kind: res.ok ? "success" : "error", text: res.message });
      } else {
        const res = await saveViewerAttachmentAs({
          ...probeInput,
          suggested_file_name: info.file_name || fileName || "attachment.bin",
        });
        if (res.cancelled) {
          setNotice({ kind: "info", text: "已取消另存附件操作。" });
        } else if (res.saved) {
          setNotice({
            kind: "success",
            text: `已另存副本（${formatByteSize(res.byte_len)}）`,
          });
        }
      }
    } catch (err) {
      const parsed = parseAppError(err);
      if (parsed.code === "ACCOUNT_BUSY") {
        onAccountBusy?.(parsed);
      }
      setNotice({ kind: "error", text: parsed.message });
    } finally {
      setBusyAction(null);
    }
  };

  const isBusy = probing || busyAction !== null;

  return (
    <div className="mt-2.5 space-y-2 border-t border-border/60 pt-2 text-[11px]">
      {resolved ? (
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge variant={resolved.exists_locally ? "success" : "warning"}>
              {resolved.exists_locally ? "本地存在" : "文件缺失"}
            </Badge>
            {resolved.file_size !== null && (
              <span className="font-mono text-muted-foreground">
                {formatByteSize(resolved.file_size)}
              </span>
            )}
            {resolved.exists_locally && !resolved.can_direct_open && (
              <Badge variant="destructive" className="gap-1 px-1.5 py-0 text-[10px]">
                <ShieldAlert className="h-2.5 w-2.5" />
                <span>禁止直接打开</span>
              </Badge>
            )}
          </div>
          {resolved.relative_path && (
            <div
              className="truncate font-mono text-[10px] text-muted-foreground"
              title={resolved.relative_path}
            >
              {resolved.relative_path}
            </div>
          )}
          {resolved.open_block_reason && (
            <div className="text-[10px] leading-snug text-amber-700 dark:text-amber-300">
              {resolved.open_block_reason}
            </div>
          )}
        </div>
      ) : (
        <button
          type="button"
          disabled={isBusy}
          onClick={() => void ensureResolved()}
          className="inline-flex cursor-pointer items-center gap-1 text-primary hover:underline disabled:opacity-50"
        >
          {probing && <Loader2 className="h-3 w-3 animate-spin" />}
          <span>{probing ? "正在检查本地文件..." : "检查本地文件与安全状态"}</span>
        </button>
      )}

      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          disabled={isBusy || (resolved !== null && !resolved.exists_locally)}
          onClick={() => void handleAction("reveal")}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md border bg-background px-2 py-1 text-[10px] font-medium text-foreground transition-colors hover:bg-accent disabled:cursor-not-allowed disabled:opacity-45"
        >
          {busyAction === "reveal" ? (
            <Loader2 className="h-3 w-3 animate-spin" />
          ) : (
            <FolderSearch className="h-3 w-3" />
          )}
          <span>定位</span>
        </button>

        <button
          type="button"
          disabled={
            isBusy ||
            (resolved !== null &&
              (!resolved.exists_locally || !resolved.can_direct_open))
          }
          onClick={() => void handleAction("open")}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md border bg-background px-2 py-1 text-[10px] font-medium text-foreground transition-colors hover:bg-accent disabled:cursor-not-allowed disabled:opacity-45"
        >
          {busyAction === "open" ? (
            <Loader2 className="h-3 w-3 animate-spin" />
          ) : (
            <ExternalLink className="h-3 w-3" />
          )}
          <span>打开</span>
        </button>

        <button
          type="button"
          disabled={isBusy || (resolved !== null && !resolved.exists_locally)}
          onClick={() => void handleAction("save")}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md border bg-background px-2 py-1 text-[10px] font-medium text-foreground transition-colors hover:bg-accent disabled:cursor-not-allowed disabled:opacity-45"
        >
          {busyAction === "save" ? (
            <Loader2 className="h-3 w-3 animate-spin" />
          ) : (
            <Download className="h-3 w-3" />
          )}
          <span>另存副本</span>
        </button>
      </div>

      {notice && (
        <div
          className={cn(
            "text-[10px] leading-snug break-all",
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
    </div>
  );
}

export function MessageCardView({
  content,
  isSelf,
  timestamp,
  fallbackReason,
  onPlayVideo,
  onAccountBusy,
}: MessageCardViewProps) {
  const [copiedUrl, setCopiedUrl] = useState(false);

  switch (content.type) {
    case "red_packet": {
      const card = content.card;
      const statusText =
        findCardDetail(card, ["状态", "接收状态"]) ?? "点击详情查看记录";
      return (
        <div className="w-full min-w-0 max-w-[264px] overflow-hidden rounded-xl border border-[#D95335]/30 shadow-xs">
          <div className="flex items-center gap-3 bg-gradient-to-br from-[#EE6B43] to-[#D94B2B] px-3.5 py-3 text-white">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-[#FCE39D] text-base font-bold text-[#C84225] shadow-xs">
              開
            </div>
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="line-clamp-2 text-sm font-medium leading-snug">
                {renderWechatTextWithEmoticons(
                  card.title || "恭喜发财，大吉大利",
                )}
              </div>
              <div className="truncate text-[11px] text-white/85">
                {statusText}
              </div>
            </div>
          </div>
          <div className="bg-card px-3.5 py-1.5 text-[11px] text-muted-foreground">
            微信红包
          </div>
        </div>
      );
    }

    case "transfer": {
      const card = content.card;
      const statusLabel = getTransferStatusLabel(card);
      const note = findCardDetail(card, ["说明", "备注"]);
      return (
        <div className="w-full min-w-0 max-w-[264px] overflow-hidden rounded-xl border border-[#DF8B32]/30 shadow-xs">
          <div className="flex items-center gap-3 bg-gradient-to-br from-[#ED963E] to-[#D67822] px-3.5 py-3 text-white">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full border border-white/40 bg-white/15">
              <ArrowLeftRight className="h-4.5 w-4.5" />
            </div>
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="truncate text-base font-semibold tracking-tight tabular-nums">
                {card.title || "¥ 0.00"}
              </div>
              <div className="truncate text-[11px] text-white/90">
                {statusLabel}
              </div>
              {note && (
                <div className="truncate text-[10px] text-white/75">
                  {note}
                </div>
              )}
            </div>
          </div>
          <div className="bg-card px-3.5 py-1.5 text-[11px] text-muted-foreground">
            微信转账
          </div>
        </div>
      );
    }

    case "mini_program": {
      const card = content.card;
      const sourceLabel = card.subtitle?.trim() || "微信小程序";
      return (
        <div className="w-full min-w-0 max-w-[276px] overflow-hidden rounded-xl border bg-card text-card-foreground shadow-xs">
          <div className="space-y-2 p-3">
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <span className="flex h-4.5 w-4.5 shrink-0 items-center justify-center rounded-full bg-indigo-500/12 text-indigo-600 dark:text-indigo-300">
                <AppWindow className="h-3 w-3" />
              </span>
              <span className="truncate font-medium text-foreground/80">
                {sourceLabel}
              </span>
            </div>

            <div className="text-sm font-medium leading-snug text-foreground line-clamp-2 break-words">
              {renderWechatTextWithEmoticons(card.title || "小程序卡片")}
            </div>

            <div className="flex h-20 items-center justify-center rounded-lg border border-border/50 bg-muted/45">
              <AppWindow className="h-6 w-6 text-muted-foreground/35" />
            </div>
          </div>

          <div className="flex items-center gap-1.5 border-t border-border/60 px-3 py-1.5 text-[11px] text-muted-foreground">
            <AppWindow className="h-3 w-3 text-indigo-500/80" />
            <span>小程序</span>
          </div>
        </div>
      );
    }

    case "link": {
      const title = content.title || content.card.title || "链接分享";
      const domain =
        content.source_name?.trim() ||
        content.card.subtitle?.trim() ||
        extractHostname(content.url) ||
        "网页链接";

      const handleCopyUrl = () => {
        if (!content.url || !navigator.clipboard) {
          return;
        }
        void navigator.clipboard
          .writeText(content.url)
          .then(() => {
            setCopiedUrl(true);
            window.setTimeout(() => setCopiedUrl(false), 1500);
          })
          .catch(() => {
            setCopiedUrl(false);
          });
      };

      return (
        <div className="w-full min-w-0 max-w-[288px] overflow-hidden rounded-xl border bg-card text-card-foreground shadow-xs">
          <div className="space-y-2 p-3">
            <div className="text-sm font-medium leading-snug line-clamp-2 break-words">
              {renderWechatTextWithEmoticons(title)}
            </div>
            <div className="flex items-start gap-2.5">
              <p className="min-w-0 flex-1 text-xs leading-relaxed text-muted-foreground line-clamp-2 break-words">
                {content.description
                  ? renderWechatTextWithEmoticons(content.description)
                  : content.url || "链接摘要"}
              </p>
              <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-md border bg-muted/60 text-muted-foreground">
                <Globe className="h-5 w-5 opacity-70" />
              </div>
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 border-t border-border/60 px-3 py-1.5 text-[11px] text-muted-foreground">
            <span className="truncate">{domain}</span>
            {content.url && (
              <button
                type="button"
                onClick={handleCopyUrl}
                className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-medium text-foreground/80 transition-colors hover:bg-accent"
                title={content.url}
              >
                {copiedUrl ? (
                  <>
                    <Check className="h-3 w-3 text-emerald-600 dark:text-emerald-400" />
                    <span>已复制</span>
                  </>
                ) : (
                  <>
                    <Copy className="h-3 w-3" />
                    <span>复制链接</span>
                  </>
                )}
              </button>
            )}
          </div>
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
        <div className="w-full min-w-0 max-w-[272px] rounded-xl border bg-card p-3 text-card-foreground shadow-xs">
          <div className="flex items-start gap-3">
            <div
              className={cn(
                "flex h-11 w-10 shrink-0 flex-col items-center justify-center rounded-lg border font-mono text-[10px] font-semibold",
                getFileExtStyle(extLabel),
              )}
            >
              <FileText className="mb-0.5 h-3.5 w-3.5 opacity-80" />
              <span>{extLabel.slice(0, 4)}</span>
            </div>
            <div className="min-w-0 flex-1 space-y-1">
              <div
                className="line-clamp-2 text-sm font-medium leading-snug break-all"
                title={content.file_name}
              >
                {content.file_name || "未命名文件"}
              </div>
              <div className="text-[11px] text-muted-foreground">
                {formatByteSize(content.size_bytes)}
              </div>
            </div>
          </div>
          <FileAttachmentActionsSection
            md5={content.md5}
            fileName={content.file_name}
            timestamp={timestamp}
            onAccountBusy={onAccountBusy}
          />
        </div>
      );
    }

    case "video": {
      return (
        <div className="w-full min-w-0 max-w-[256px] overflow-hidden rounded-xl border bg-card p-2.5 text-card-foreground shadow-xs">
          <button
            type="button"
            onClick={onPlayVideo}
            disabled={!onPlayVideo}
            className="group/video relative flex aspect-16/10 w-full cursor-pointer items-center justify-center overflow-hidden rounded-lg bg-gradient-to-br from-stone-800 to-stone-950 text-white focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:cursor-default"
            title="点击播放本地视频"
          >
            <div className="flex h-10 w-10 items-center justify-center rounded-full border border-white/30 bg-black/45 backdrop-blur-[1px] transition-transform group-hover/video:scale-105">
              <Play className="ml-0.5 h-4.5 w-4.5 fill-white text-white" />
            </div>
            <span className="absolute right-2 bottom-2 rounded bg-black/65 px-1.5 py-0.5 font-mono text-[10px] text-white/95">
              {formatDurationSec(content.play_length_sec)}
            </span>
            {content.length !== null && content.length > 0 && (
              <span className="absolute left-2 bottom-2 rounded bg-black/55 px-1.5 py-0.5 font-mono text-[10px] text-white/85">
                {formatByteSize(content.length)}
              </span>
            )}
          </button>
          <div className="mt-2 flex items-center justify-between gap-2 text-[11px]">
            <button
              type="button"
              onClick={onPlayVideo}
              disabled={!onPlayVideo}
              className="inline-flex cursor-pointer items-center gap-1 font-medium text-primary hover:underline disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Play className="h-3 w-3" />
              <span>播放本地视频</span>
            </button>
          </div>
          <AttachmentProbeSection
            md5={content.md5}
            probeLabel="检查本地视频"
            onAccountBusy={onAccountBusy}
          />
        </div>
      );
    }

    case "location": {
      const card = content.card;
      return (
        <div className="w-full min-w-0 max-w-[272px] overflow-hidden rounded-xl border bg-card text-card-foreground shadow-xs">
          <div className="relative flex h-24 w-full items-center justify-center overflow-hidden border-b border-border/60 bg-muted/60">
            <svg
              aria-hidden="true"
              className="absolute inset-0 h-full w-full text-border/80"
              viewBox="0 0 240 96"
              fill="none"
            >
              <path
                d="M0 24H240M0 48H240M0 72H240M48 0V96M96 0V96M144 0V96M192 0V96"
                stroke="currentColor"
                strokeWidth="1"
              />
              <path
                d="M-10 74L115 34L250 62"
                stroke="currentColor"
                strokeWidth="3"
                opacity="0.55"
              />
            </svg>
            <div className="relative flex h-8 w-8 items-center justify-center rounded-full bg-primary text-primary-foreground shadow-sm">
              <MapPin className="h-4 w-4" />
            </div>
          </div>
          <div className="space-y-0.5 p-2.5">
            <div className="truncate text-sm font-medium">
              {card.title || "位置分享"}
            </div>
            {card.subtitle && (
              <div className="truncate text-xs text-muted-foreground">
                {card.subtitle}
              </div>
            )}
          </div>
        </div>
      );
    }

    case "call": {
      const card = content.card;
      const detailText = card.subtitle?.trim() || "";
      return (
        <div
          className={cn(
            "inline-flex max-w-full flex-wrap items-center gap-x-2 gap-y-0.5 rounded-xl px-3.5 py-2 text-sm shadow-xs",
            isSelf
              ? "[background-color:var(--bubble-self)] [color:var(--bubble-self-foreground)] border [border-color:var(--bubble-self-border)] rounded-tr-xs"
              : "border bg-card text-card-foreground rounded-tl-xs",
          )}
        >
          <Phone className="h-4 w-4 shrink-0 opacity-80" />
          <span className="whitespace-nowrap font-medium">
            {card.title || "音视频通话"}
          </span>
          {detailText && (
            <span className="whitespace-nowrap text-xs opacity-75">
              {detailText}
            </span>
          )}
        </div>
      );
    }

    case "emoji": {
      const normalizedReason = fallbackReason?.trim();
      const card = content.card;
      return (
        <div className="w-full min-w-0 max-w-[256px] rounded-xl border bg-card p-3 text-card-foreground shadow-xs space-y-2">
          <div className="flex items-center gap-2">
            <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-amber-500/12 text-amber-700 dark:text-amber-300">
              <Smile className="h-4 w-4" />
            </div>
            <div className="min-w-0 flex-1">
              <div className="truncate text-xs font-medium">
                {card.title || "未缓存表情"}
              </div>
              {card.subtitle && (
                <div className="truncate text-[11px] text-muted-foreground">
                  {card.subtitle}
                </div>
              )}
            </div>
          </div>
          {normalizedReason && (
            <div className="flex items-start gap-1.5 rounded-md border border-amber-500/35 bg-amber-500/10 px-2 py-1.5 text-[11px] leading-snug text-amber-800 dark:text-amber-200 break-words">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
              <span>{normalizedReason}</span>
            </div>
          )}
        </div>
      );
    }

    default: {
      return (
        <div className="inline-flex items-center gap-1.5 rounded-xl border bg-card px-3 py-2 text-xs text-muted-foreground shadow-xs">
          <HelpCircle className="h-3.5 w-3.5 shrink-0" />
          <span>不支持的卡片消息</span>
        </div>
      );
    }
  }
}
