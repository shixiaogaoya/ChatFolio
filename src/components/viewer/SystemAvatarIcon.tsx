import { FolderClosed, Users } from "lucide-react";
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
            "flex items-center justify-center bg-[#5D84BD] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            {/* 后层错位折叠对话卡片 */}
            <rect
              x="12"
              y="9"
              width="19"
              height="14"
              rx="3"
              fill="#FFFFFF"
              fillOpacity="0.48"
            />
            {/* 前层主折叠对话气泡 */}
            <path
              d="M9 15a3 3 0 0 1 3-3h15a3 3 0 0 1 3 3v9a3 3 0 0 1-3 3H16.2l-3.6 3.1c-.45.38-1.15.06-1.15-.53V27H12a3 3 0 0 1-3-3v-9Z"
              fill="#FFFFFF"
            />
            <rect
              x="13.5"
              y="16.5"
              width="11.5"
              height="2"
              rx="1"
              fill="#5D84BD"
            />
            <rect
              x="13.5"
              y="20.5"
              width="7.5"
              height="2"
              rx="1"
              fill="#5D84BD"
            />
          </svg>
        </div>
      );
    case "service_group":
    case "brandservicesessionholder":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#1FA0FF] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            {/* 微信服务号标志：居中对称双交叠圆角菱形 */}
            <path
              d="M15.3 12.2c.65-.65 1.7-.65 2.35 0l5.95 5.95c.65.65.65 1.7 0 2.35l-5.95 5.95c-.65.65-1.7.65-2.35 0l-5.95-5.95c-.65-.65-.65-1.7 0-2.35l5.95-5.95Z"
              fill="#FFFFFF"
            />
            <path
              d="M22.35 12.2c.65-.65 1.7-.65 2.35 0l5.95 5.95c.65.65.65 1.7 0 2.35l-5.95 5.95c-.65.65-1.7.65-2.35 0l-5.95-5.95c-.65-.65-.65-1.7 0-2.35l5.95-5.95Z"
              fill="#FFFFFF"
            />
          </svg>
        </div>
      );
    case "subscription_group":
    case "brandsessionholder":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#2782D7] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            {/* 微信公众号/订阅号标志：对称双翼书页 */}
            <path
              d="M10.5 13.8c0-.7.74-1.15 1.36-.84l6.52 3.26c.42.21.69.64.69 1.11v9.8c0 .7-.73 1.15-1.36.84l-6.52-3.26a1.25 1.25 0 0 1-.69-1.11v-9.8Zm19 0c0-.7-.74-1.15-1.36-.84l-6.52 3.26a1.25 1.25 0 0 0-.69 1.11v9.8c0 .7.73 1.15 1.36.84l6.52-3.26c.42-.21.69-.64.69-1.11v-9.8Z"
              fill="#FFFFFF"
            />
          </svg>
        </div>
      );
    case "filehelper":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#07C160] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            {/* 微信文件传输助手：白色文件夹剪影 + 镂空右向传输箭头 */}
            <path
              d="M9.5 13.5A2.5 2.5 0 0 1 12 11h5.1c.66 0 1.29.26 1.76.73l1.36 1.37c.18.18.43.28.69.28H28a2.5 2.5 0 0 1 2.5 2.5v10.62A2.5 2.5 0 0 1 28 29H12a2.5 2.5 0 0 1-2.5-2.5v-13Z"
              fill="#FFFFFF"
            />
            <path
              d="M15.2 21.25h7.15l-2.3-2.25a.95.95 0 0 1 1.33-1.36l3.95 3.88a.95.95 0 0 1 0 1.36l-3.95 3.88a.95.95 0 1 1-1.33-1.36l2.3-2.25H15.2a.95.95 0 1 1 0-1.9Z"
              fill="#07C160"
            />
          </svg>
        </div>
      );
    case "notifymessage":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#FA9D3B] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            <path
              d="M20 9.5a1.5 1.5 0 0 1 1.5 1.5v.65a6.5 6.5 0 0 1 5 6.32v4.33l1.56 2.15a1 1 0 0 1-.81 1.59H12.75a1 1 0 0 1-.81-1.59l1.56-2.15v-4.33a6.5 6.5 0 0 1 5-6.32V11A1.5 1.5 0 0 1 20 9.5Zm-2.75 18.2h5.5a2.75 2.75 0 0 1-5.5 0Z"
              fill="#FFFFFF"
            />
          </svg>
        </div>
      );
    case "weixin":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#07C160] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            <path
              d="M16.8 11c-4.42 0-8 2.98-8 6.65 0 2.09 1.15 3.96 2.95 5.18l-.74 2.25 2.6-1.32c.98.29 2.06.45 3.19.45.28 0 .56-.01.83-.04a5.4 5.4 0 0 1-.27-1.67c0-3.23 3.05-5.85 6.82-5.85.3 0 .59.02.88.05-.65-3.25-4.1-5.7-8.26-5.7Zm-2.85 4.4a.95.95 0 1 1 0 1.9.95.95 0 0 1 0-1.9Zm5.5 0a.95.95 0 1 1 0 1.9.95.95 0 0 1 0-1.9Z"
              fill="#FFFFFF"
            />
            <path
              d="M24.4 17.9c-3.54 0-6.4 2.4-6.4 5.36 0 2.96 2.86 5.36 6.4 5.36.75 0 1.48-.11 2.15-.31l2.06 1.05-.58-1.78c1.68-1.01 2.77-2.57 2.77-4.32 0-2.96-2.86-5.36-6.4-5.36Zm-2.1 3.7a.8.8 0 1 1 0 1.6.8.8 0 0 1 0-1.6Zm4.2 0a.8.8 0 1 1 0 1.6.8.8 0 0 1 0-1.6Z"
              fill="#FFFFFF"
            />
          </svg>
        </div>
      );
    case "wa_app_kefu_message":
    case "opencustomerservicemsg":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#25A69A] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            <path
              d="M20 10.5a8.5 8.5 0 0 0-8.5 8.5v4.5A2.5 2.5 0 0 0 14 26h1.5v-6.5H13.5V19a6.5 6.5 0 1 1 13 0v.5h-2V26H26a2.5 2.5 0 0 0 2.5-2.5V19a8.5 8.5 0 0 0-8.5-8.5Zm-1 17.5a1.5 1.5 0 0 0 1.5 1.5h3a1 1 0 1 0 0-2h-3A1.5 1.5 0 0 0 19 28Z"
              fill="#FFFFFF"
            />
          </svg>
        </div>
      );
    case "newsapp":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#2B7CE9] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            <rect
              x="10.5"
              y="11"
              width="19"
              height="18"
              rx="2.5"
              fill="#FFFFFF"
            />
            <rect x="13.5" y="14.5" width="7" height="5" rx="1" fill="#2B7CE9" />
            <rect x="22" y="15" width="4.5" height="1.8" rx="0.9" fill="#2B7CE9" />
            <rect x="22" y="18" width="4.5" height="1.8" rx="0.9" fill="#2B7CE9" />
            <rect x="13.5" y="21.5" width="13" height="1.8" rx="0.9" fill="#2B7CE9" />
            <rect x="13.5" y="24.8" width="9" height="1.8" rx="0.9" fill="#2B7CE9" />
          </svg>
        </div>
      );
    case "mphelper":
      return (
        <div
          className={cn(
            "flex items-center justify-center bg-[#07C160] text-white",
            className,
          )}
        >
          <svg
            viewBox="0 0 40 40"
            className={cn("h-full w-full", iconClassName)}
            aria-hidden="true"
          >
            <path
              d="M20 9.8 11.5 13v6.5c0 5.32 3.62 9.93 8.5 11.3 4.88-1.37 8.5-5.98 8.5-11.3V13L20 9.8Z"
              fill="#FFFFFF"
            />
            <path
              d="m16.4 20.1 2.4 2.4 4.85-4.95"
              fill="none"
              stroke="#07C160"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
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
