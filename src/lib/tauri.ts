import { invoke, isTauri } from "@tauri-apps/api/core";

export type ThemePreference = "system" | "light" | "dark";

export interface CoreCapability {
  module: string;
  status: string;
  detail: string;
}

export interface AppShellStatus {
  app_version: string;
  platform: string;
  default_workspace_dir: string;
  active_config_path: string;
  core_capabilities: CoreCapability[];
}

export interface GlobalConfig {
  schema_version: number;
  workspace_dir: string;
  active_account_id: string | null;
  update_check_enabled: boolean;
  proxy_url: string | null;
  theme: ThemePreference;
}

const DEMO_WORKSPACE_DIR = "C:\\MemoTrace\\workspace";
const DEMO_CONFIG_PATH = "C:\\MemoTrace\\workspace\\config.json";

const DEMO_SHELL_STATUS: AppShellStatus = {
  app_version: "0.1.0",
  platform: "browser-demo",
  default_workspace_dir: DEMO_WORKSPACE_DIR,
  active_config_path: DEMO_CONFIG_PATH,
  core_capabilities: [
    {
      module: "core-crypto",
      status: "ready",
      detail: "SQLCipher 4 并行增量解密、-wal 帧合并与原子落盘",
    },
    {
      module: "core-key",
      status: "ready",
      detail: "只读内存扫 Key（0x0410）、外部 KeyProvider 与 DPAPI 缓存",
    },
    {
      module: "core-db",
      status: "ready",
      detail: "contact / session / message_* / hardlink 只读解码与游标查询",
    },
    {
      module: "core-media",
      status: "ready",
      detail: "V1/动态 V2 图片校验解密、WxAM 拆包与内嵌 SILK v3 转 WAV",
    },
    {
      module: "core-export",
      status: "ready",
      detail: "file:// 分片 HTML、Markdown 归档与增量游标 JSON 导出",
    },
  ],
};

const DEMO_GLOBAL_CONFIG: GlobalConfig = {
  schema_version: 1,
  workspace_dir: DEMO_WORKSPACE_DIR,
  active_account_id: null,
  update_check_enabled: false,
  proxy_url: null,
  theme: "system",
};

export function isDesktopHost(): boolean {
  return isTauri();
}

export function formatIpcError(err: unknown): string {
  if (typeof err === "string") {
    return err;
  }
  if (err instanceof Error) {
    return err.message;
  }
  return "未知桌面宿主调用错误";
}

export function validateWorkspaceDirInput(rawPath: string): string | null {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return "工作目录路径不能为空。";
  }

  const normalized = trimmed.replaceAll("/", "\\");
  const isWindowsDriveAbs = /^[A-Za-z]:\\/.test(normalized);
  const isUncAbs = normalized.startsWith("\\\\") && normalized.length > 2;
  const isPosixAbs = trimmed.startsWith("/");

  if (!isWindowsDriveAbs && !isUncAbs && !isPosixAbs) {
    return "工作目录必须为绝对路径（例如 D:\\MemoTrace\\workspace）。";
  }

  const segments = normalized
    .split("\\")
    .map((segment) => segment.trim().toLowerCase())
    .filter(Boolean);

  if (segments.includes("xwechat_files") || segments.includes("db_storage")) {
    return "红线拦截：工作目录禁止设为或落入微信源数据目录（xwechat_files / db_storage）内。";
  }

  if (segments.includes("..")) {
    return "工作目录路径不能包含上级目录跳转段（..）。";
  }

  return null;
}

export function validateProxyUrlInput(rawProxy: string): string | null {
  const trimmed = rawProxy.trim();
  if (!trimmed) {
    return null;
  }
  if (
    !/^(https?|socks5h?):\/\/[^\s]+$/i.test(trimmed)
  ) {
    return "代理地址需使用 http://、https://、socks5:// 或 socks5h:// 协议前缀。";
  }
  return null;
}

export async function getAppShellStatus(): Promise<AppShellStatus> {
  if (!isTauri()) {
    return {
      ...DEMO_SHELL_STATUS,
      core_capabilities: DEMO_SHELL_STATUS.core_capabilities.map((item) => ({
        ...item,
      })),
    };
  }
  return invoke<AppShellStatus>("get_app_shell_status");
}

export async function getDefaultWorkspaceDir(): Promise<string> {
  if (!isTauri()) {
    return DEMO_WORKSPACE_DIR;
  }
  return invoke<string>("get_default_workspace_dir");
}

export async function loadGlobalConfig(): Promise<GlobalConfig> {
  if (!isTauri()) {
    return { ...DEMO_GLOBAL_CONFIG };
  }
  return invoke<GlobalConfig>("load_global_config");
}

export async function saveGlobalConfig(
  config: GlobalConfig,
): Promise<GlobalConfig> {
  if (!isTauri()) {
    throw new Error(
      "当前运行在纯浏览器只读演示模式（未连接 Tauri 桌面宿主），无法写入 config.json。",
    );
  }
  return invoke<GlobalConfig>("save_global_config", { config });
}
