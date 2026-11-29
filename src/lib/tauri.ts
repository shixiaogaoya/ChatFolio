import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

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

export interface SetupErrorDto {
  code: string;
  message: string;
  hint: string;
}

export type SetupSourceKind =
  | "auto_default"
  | "auto_registry"
  | "auto_config"
  | "manual_offline"
  | "vault_only";

export interface SetupAccountItem {
  account_id: string;
  wxid: string;
  display_name: string;
  source_kind: SetupSourceKind;
  source_account_dir: string | null;
  db_storage_dir: string | null;
  has_source_db_storage: boolean;
  has_vault: boolean;
  has_decrypted_db: boolean;
  is_active: boolean;
  latest_activity_unix: number | null;
  decrypted_db_count: number;
}

export type ExternalProviderSource = "workspace" | "install_dir";

export interface ExternalProviderItem {
  id: string;
  name: string;
  version: string;
  description: string;
  source: ExternalProviderSource;
  timeout_secs: number;
  supports_per_db_keys: boolean;
  supports_v2_media_key: boolean;
}

export interface VaultSummaryDto {
  account_id: string;
  source_kind: string;
  master_fingerprint: string | null;
  per_db_key_count: number;
  has_v2_media_key: boolean;
  v2_media_fingerprint: string | null;
  verified_dbs: string[];
  anchor_db: string | null;
  saved_at_unix: number;
}

export interface DecryptEntryDto {
  relative_path: string;
  skipped: boolean;
  page_count: number;
  wal_frames_applied: number;
}

export interface DecryptRunSummaryDto {
  account_id: string;
  target_db_dir: string;
  manifest_path: string;
  total_found: number;
  decrypted: number;
  skipped: number;
  wal_dbs_merged: number;
  wal_frames_applied: number;
  entries: DecryptEntryDto[];
}

export interface ScanProgressDto {
  phase: string;
  candidates_tested: number;
  candidates_budget: number | null;
  matched_dbs: number;
  total_dbs: number;
  message: string;
}

export interface ScanAccountKeyInput {
  account_id: string;
  wxid: string;
  db_storage_dir: string;
  source_account_dir: string | null;
  is_offline: boolean;
}

export type ManualInputMode = "master_hex" | "keyset_json";
export type ManualKeyMode = "auto" | "raw_enc_key" | "passphrase";

export interface ImportManualKeyInput {
  account_id: string;
  wxid: string;
  db_storage_dir: string;
  source_account_dir: string | null;
  is_offline: boolean;
  input_mode: ManualInputMode;
  secret_payload: string;
  key_mode: ManualKeyMode;
  offline_v2_key_hex: string | null;
  offline_v2_xor_hex: string | null;
}

export interface RunExternalProviderInput {
  provider_id: string;
  confirmed: boolean;
  account_id: string;
  wxid: string;
  db_storage_dir: string;
  source_account_dir: string | null;
  is_offline: boolean;
}

export interface RunInitialDecryptInput {
  account_id: string;
  db_storage_dir: string;
  force_full: boolean;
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
  active_account_id: "wxid_synthetic_demo_01",
  update_check_enabled: false,
  proxy_url: null,
  theme: "system",
};

const DEMO_SETUP_ACCOUNTS: SetupAccountItem[] = [
  {
    account_id: "wxid_synthetic_demo_01",
    wxid: "wxid_synthetic_demo_01",
    display_name: "演示账号 01（合成样本）",
    source_kind: "auto_default",
    source_account_dir: "C:\\MemoTrace\\demo-source\\wxid_synthetic_demo_01",
    db_storage_dir:
      "C:\\MemoTrace\\demo-source\\wxid_synthetic_demo_01\\db_storage",
    has_source_db_storage: true,
    has_vault: true,
    has_decrypted_db: true,
    is_active: true,
    latest_activity_unix: 1_764_320_000,
    decrypted_db_count: 4,
  },
  {
    account_id: "wxid_synthetic_demo_02",
    wxid: "wxid_synthetic_demo_02",
    display_name: "演示账号 02（待初始化）",
    source_kind: "auto_config",
    source_account_dir: "C:\\MemoTrace\\demo-source\\wxid_synthetic_demo_02",
    db_storage_dir:
      "C:\\MemoTrace\\demo-source\\wxid_synthetic_demo_02\\db_storage",
    has_source_db_storage: true,
    has_vault: false,
    has_decrypted_db: false,
    is_active: false,
    latest_activity_unix: 1_764_210_000,
    decrypted_db_count: 0,
  },
];

const DEMO_EXTERNAL_PROVIDERS: ExternalProviderItem[] = [
  {
    id: "demo-readonly-provider",
    name: "示例外部 KeyProvider（只读演示）",
    version: "1.0.0",
    description:
      "纯浏览器演示模式下展示 providers/*/provider.json 协议元数据；实际执行需在桌面宿主内显式确认拉起。",
    source: "workspace",
    timeout_secs: 15,
    supports_per_db_keys: true,
    supports_v2_media_key: true,
  },
];

const DEMO_VAULT_SUMMARY: VaultSummaryDto = {
  account_id: "wxid_synthetic_demo_01",
  source_kind: "manual",
  master_fingerprint: "9f3c2a1b",
  per_db_key_count: 2,
  has_v2_media_key: true,
  v2_media_fingerprint: "4d8e01c7",
  verified_dbs: [
    "session.db",
    "contact.db",
    "message/message_0.db",
    "media/media_0.db",
  ],
  anchor_db: "session.db",
  saved_at_unix: 1_764_320_000,
};

function createDemoHostRequiredError(actionLabel: string): SetupErrorDto {
  return {
    code: "DESKTOP_HOST_REQUIRED",
    message: `当前处于纯浏览器只读演示模式，无法执行「${actionLabel}」。`,
    hint: "请通过 `npm run tauri dev` 或打包后的 MemoTrace 桌面客户端启动，再执行本地扫 Key、DPAPI 保险库写入或只读解密。",
  };
}

function isSetupErrorObject(value: unknown): value is SetupErrorDto {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.code === "string" && typeof candidate.message === "string"
  );
}

export function isDesktopHost(): boolean {
  return isTauri();
}

export function parseSetupError(err: unknown): SetupErrorDto {
  if (isSetupErrorObject(err)) {
    return {
      code: err.code,
      message: err.message,
      hint: typeof err.hint === "string" ? err.hint : "",
    };
  }

  if (typeof err === "string") {
    const trimmed = err.trim();
    if (trimmed.startsWith("{")) {
      try {
        const parsed: unknown = JSON.parse(trimmed);
        if (isSetupErrorObject(parsed)) {
          return {
            code: parsed.code,
            message: parsed.message,
            hint: typeof parsed.hint === "string" ? parsed.hint : "",
          };
        }
      } catch {
        // 保持为普通文本错误处理
      }
    }
    return {
      code: "IPC_ERROR",
      message: trimmed || "桌面宿主返回了空错误信息。",
      hint: "请核对当前工作目录配置、微信源目录路径或重新探测账号状态。",
    };
  }

  if (err instanceof Error) {
    return parseSetupError(err.message);
  }

  return {
    code: "UNKNOWN_ERROR",
    message: "未知桌面宿主调用错误。",
    hint: "请刷新页面或重启桌面宿主后重试。",
  };
}

export function formatIpcError(err: unknown): string {
  if (isSetupErrorObject(err)) {
    return `[${err.code}] ${err.message}`;
  }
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
  if (!/^(https?|socks5h?):\/\/[^\s]+$/i.test(trimmed)) {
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

export async function discoverSetupAccounts(
  offlineDir: string | null = null,
): Promise<SetupAccountItem[]> {
  const normalizedOfflineDir = offlineDir?.trim() ? offlineDir.trim() : null;
  if (!isTauri()) {
    const base = DEMO_SETUP_ACCOUNTS.map((item) => ({ ...item }));
    if (normalizedOfflineDir) {
      base.push({
        account_id: "wxid_synthetic_offline_03",
        wxid: "wxid_synthetic_offline_03",
        display_name: "离线备份账号 03（演示探测）",
        source_kind: "manual_offline",
        source_account_dir: `${normalizedOfflineDir}\\wxid_synthetic_offline_03`,
        db_storage_dir: `${normalizedOfflineDir}\\wxid_synthetic_offline_03\\db_storage`,
        has_source_db_storage: true,
        has_vault: false,
        has_decrypted_db: false,
        is_active: false,
        latest_activity_unix: 1_764_100_000,
        decrypted_db_count: 0,
      });
    }
    return base;
  }
  return invoke<SetupAccountItem[]>("discover_setup_accounts", {
    offlineDir: normalizedOfflineDir,
  });
}

export async function listExternalProviders(): Promise<ExternalProviderItem[]> {
  if (!isTauri()) {
    return DEMO_EXTERNAL_PROVIDERS.map((item) => ({ ...item }));
  }
  return invoke<ExternalProviderItem[]>("list_external_providers");
}

export async function scanAccountKey(
  input: ScanAccountKeyInput,
): Promise<VaultSummaryDto> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("本机 0x0410 只读扫 Key");
  }
  return invoke<VaultSummaryDto>("scan_account_key", { input });
}

export async function cancelAccountKeyScan(): Promise<boolean> {
  if (!isTauri()) {
    return false;
  }
  return invoke<boolean>("cancel_account_key_scan");
}

export async function onScanProgress(
  handler: (progress: ScanProgressDto) => void,
): Promise<() => void> {
  if (!isTauri()) {
    return () => {};
  }
  return listen<ScanProgressDto>("setup:scan-progress", (event) => {
    handler(event.payload);
  });
}

export async function pickDirectory(
  title?: string,
  initialDir?: string | null,
): Promise<string | null> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("打开系统文件夹选择器");
  }
  return invoke<string | null>("pick_directory", {
    title: title ?? null,
    initialDir: initialDir?.trim() ? initialDir.trim() : null,
  });
}

export async function importManualKey(
  input: ImportManualKeyInput,
): Promise<VaultSummaryDto> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("手动导入密钥并写入 DPAPI 保险库");
  }
  return invoke<VaultSummaryDto>("import_manual_key", { input });
}

export async function runExternalKeyProvider(
  input: RunExternalProviderInput,
): Promise<VaultSummaryDto> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("执行外部 KeyProvider CLI 扩展");
  }
  return invoke<VaultSummaryDto>("run_external_key_provider", { input });
}

export async function inspectAccountVault(
  accountId: string,
  dbStorageDir: string | null = null,
): Promise<VaultSummaryDto | null> {
  if (!isTauri()) {
    if (accountId === DEMO_VAULT_SUMMARY.account_id) {
      return {
        ...DEMO_VAULT_SUMMARY,
        verified_dbs: [...DEMO_VAULT_SUMMARY.verified_dbs],
      };
    }
    return null;
  }
  return invoke<VaultSummaryDto | null>("inspect_account_vault", {
    accountId,
    dbStorageDir,
  });
}

export async function runInitialDecrypt(
  input: RunInitialDecryptInput,
): Promise<DecryptRunSummaryDto> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("首次只读并行解密初始化");
  }
  return invoke<DecryptRunSummaryDto>("run_initial_decrypt", { input });
}

export async function switchActiveAccount(
  accountId: string,
): Promise<GlobalConfig> {
  if (!isTauri()) {
    throw createDemoHostRequiredError("切换当前激活账号并写入 config.json");
  }
  return invoke<GlobalConfig>("switch_active_account", { accountId });
}
