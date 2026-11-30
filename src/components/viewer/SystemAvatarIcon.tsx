import {
  Archive,
  Building2,
  FolderClosed,
  Headset,
  Megaphone,
  Newspaper,
  Send,
  ShieldCheck,
  Sparkles,
  Users,
} from "lucide-react";
import { cn } from "@/lib/utils";

export interface AvatarTone {
  bgClass: string;
  textClass: string;
}

const AVATAR_TONES: AvatarTone[] = [
  {
    bgClass: "bg-amber-100/90 dark:bg-amber-900/40",
    textClass: "text-amber-800 dark:text-amber-200",
  },
  {
    bgClass: "bg-orange-100/85 dark:bg-orange-900/40",
    textClass: "text-orange-800 dark:text-orange-200",
  },
  {
    bgClass: "bg-emerald-100/85 dark:bg-emerald-900/40",
    textClass: "text-emerald-800 dark:text-emerald-200",
  },
  {
    bgClass: "bg-sky-100/85 dark:bg-sky-900/40",
    textClass: "text-sky-800 dark:text-sky-200",
  },
  {
    bgClass: "bg-stone-200/80 dark:bg-stone-800/70",
    textClass: "text-stone-700 dark:text-stone-200",
  },
  {
    bgClass: "bg-rose-100/80 dark:bg-rose-900/35",
    textClass: "text-rose-800 dark:text-rose-200",
  },
];

/** 根据字符串生成稳定温和的头像兜底色 */
export function getDeterministicAvatarTone(seed: string): AvatarTone {
  let hash = 0;
  for (let i = 0; i < seed.length; i += 1) {
    hash = (hash * 31 + seed.charCodeAt(i)) | 0;
  }
  const index = Math.abs(hash) % AVATAR_TONES.length;
  return AVATAR_TONES[index] ?? AVATAR_TONES[0];
}

export type SystemAvatarKind =
  | "folded_group"
  | "service_group"
  | "subscription_group"
  | "notifymessage"
  | "brandsessionholder"
  | "brandservicesessionholder"
  | "filehelper"
  | "weixin"
  | "wa_app_kefu_message"
  | "opencustomerservicemsg"
  | "newsapp"
  | "mphelper"
  | "group_fallback"
  | "system_fallback";

export function resolveSystemAvatarKind(sessionId: string): SystemAvatarKind | null {
  const lower = sessionId.trim().toLowerCase();
  if (lower === "notifymessage") return "notifymessage";
  if (lower === "brandsessionholder") return "brandsessionholder";
  if (lower === "brandservicesessionholder") return "brandservicesessionholder";
  if (lower === "filehelper") return "filehelper";
  if (lower === "weixin") return "weixin";
  if (lower === "wa_app_kefu_message") return "wa_app_kefu_message";
  if (lower === "opencustomerservicemsg") return "opencustomerservicemsg";
  if (lower === "newsapp") return "newsapp";
  if (lower === "mphelper") return "mphelper";
  if (lower === "@placeholder_foldgroup") return "folded_group";
  if (
    lower === "fmessage" ||
    lower === "qmessage" ||
    lower === "qqmail" ||
    lower === "floatbottle" ||
    lower === "medianote" ||
    lower === "tmessage" ||
    lower === "weixingame"
  ) {
    return "system_fallback";
  }
  return null;
}

export function SystemAvatarIcon({
  kind,
  className,
  iconClassName,
}: {
  kind: SystemAvatarKind;
  className?: string;
  iconClassName?: string;
}) {
  switch (kind) {
    case "folded_group":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-amber-500/15 text-amber-700 dark:bg-amber-400/20 dark:text-amber-300",
            className,
          )}
        >
          <Archive className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "service_group":
    case "brandservicesessionholder":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-sky-500/15 text-sky-700 dark:bg-sky-400/20 dark:text-sky-300",
            className,
          )}
        >
          <Building2 className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "subscription_group":
    case "brandsessionholder":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-indigo-500/15 text-indigo-700 dark:bg-indigo-400/20 dark:text-indigo-300",
            className,
          )}
        >
          <Newspaper className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "notifymessage":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-orange-500/15 text-orange-700 dark:bg-orange-400/20 dark:text-orange-300",
            className,
          )}
        >
          <Megaphone className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "filehelper":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-emerald-500/15 text-emerald-700 dark:bg-emerald-400/20 dark:text-emerald-300",
            className,
          )}
        >
          <Send className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "weixin":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-emerald-600/15 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300",
            className,
          )}
        >
          <Sparkles className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "wa_app_kefu_message":
    case "opencustomerservicemsg":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-teal-500/15 text-teal-700 dark:bg-teal-400/20 dark:text-teal-300",
            className,
          )}
        >
          <Headset className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "newsapp":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-rose-500/15 text-rose-700 dark:bg-rose-400/20 dark:text-rose-300",
            className,
          )}
        >
          <Newspaper className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "mphelper":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-emerald-500/15 text-emerald-700 dark:bg-emerald-400/20 dark:text-emerald-300",
            className,
          )}
        >
          <ShieldCheck className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "group_fallback":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-primary/12 text-primary",
            className,
          )}
        >
          <Users className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
    case "system_fallback":
    default:
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-muted text-muted-foreground",
            className,
          )}
        >
          <FolderClosed className={cn("h-4 w-4", iconClassName)} />
        </div>
      );
  }
}
