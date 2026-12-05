import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  cancelSyntheticAiAnalysis,
  exportSyntheticAiAnalysisHtml,
  getSyntheticAiAnalysisConfig,
  getSyntheticAiModelCatalog,
  prepareSyntheticAiAnalysisPreview,
  refreshSyntheticAiModelCatalog,
  runSyntheticAiAnalysis,
  saveSyntheticAiAnalysisConfig,
  testSyntheticAiConnection,
} from "@/lib/syntheticAiAnalysisDemo";
import {
  buildSyntheticAnnualReport,
  runSyntheticAnnualReportExport,
} from "@/lib/syntheticAnnualReportDemo";
import { buildSyntheticChatStats } from "@/lib/syntheticStatsDemo";
import {
  cancelSyntheticExport,
  listSyntheticExportableAccounts,
  listSyntheticExportAccountSessions,
  onSyntheticExportProgress,
  previewSyntheticAiCorpus,
  runSyntheticAiCorpusExport,
  runSyntheticHtmlExport,
  runSyntheticJsonExport,
  runSyntheticMarkdownExport,
  runSyntheticOfficeExport,
} from "@/lib/syntheticExportDemo";
import {
  cancelSyntheticFtsIndex,
  getSyntheticFtsStatus,
  getSyntheticSessionMessagesAround,
  onSyntheticFtsIndexProgress,
  searchSyntheticFtsMessages,
  syncSyntheticFtsIndex,
} from "@/lib/syntheticSearchDemo";
import {
  cleanSyntheticMediaCache,
  getSyntheticLiveSyncEnabled,
  getSyntheticLiveSyncStatus,
  getSyntheticMediaCacheStats,
  getSyntheticSyncOverview,
  onSyntheticLiveStatus,
  onSyntheticLiveUpdated,
  onSyntheticSyncProgress,
  runSyntheticIncrementalSync,
  setSyntheticLiveSyncEnabled,
  simulateSyntheticLiveMessage as runSyntheticLiveMessageDemo,
  triggerSyntheticLiveSyncNow,
} from "@/lib/syntheticSyncDemo";
import {
  getSyntheticAttachmentMetadata,
  getSyntheticAvatarBytes,
  getSyntheticCachedMediaBytes,
  getSyntheticContact,
  getSyntheticSessionMessages,
  getSyntheticViewerAccountContext,
  listSyntheticViewerSessions,
  openSyntheticViewerAttachment,
  resolveSyntheticViewerAttachment,
  resolveSyntheticViewerImage,
  resolveSyntheticViewerVideo,
  resolveSyntheticViewerVoice,
  revealSyntheticViewerAttachment,
  saveSyntheticViewerAttachmentAs,
} from "@/lib/syntheticViewerDemo";

export type ThemePreference = "system" | "light" | "dark";
export type ThemePreset = "warm" | "neutral" | "sage" | "slate";
export type FontPreference = "auto" | "sans" | "serif";
export type RadiusPreference = "auto" | "none" | "sm" | "md" | "lg";
export type DensityPreference = "compact" | "default" | "comfortable";

export type SessionKind =
  | "normal"
  | "group"
  | "folded_group"
  | "service_account"
  | "subscription_account"
  | "system";

export type FfmpegSource = "custom" | "sidecar" | "system_path" | "none";

export type BuildFlavor = "full" | "lite";

export type RuntimeMode = "installed" | "portable";

export interface CoreCapability {
  module: string;
  status: string;
  detail: string;
}

export interface AppShellStatus {
  app_version: string;
  platform: string;
  build_flavor?: BuildFlavor;
  default_workspace_dir: string;
  active_config_path: string;
  core_capabilities: CoreCapability[];
  ffmpeg_source?: FfmpegSource;
  ffmpeg_available?: boolean;
  runtime_mode?: RuntimeMode;
}

export interface GlobalConfig {
  schema_version: number;
  workspace_dir: string;
  active_account_id: string | null;
  update_check_enabled: boolean;
  proxy_url: string | null;
  theme: ThemePreference;
  theme_preset?: ThemePreset;
  font_family?: FontPreference;
  ui_radius?: RadiusPreference;
  ui_density?: DensityPreference;
  ffmpeg_path?: string | null;
  live_sync_enabled?: boolean;
}

export function normalizeGlobalConfigAppearance(
  cfg: GlobalConfig,
): Required<
  Pick<
    GlobalConfig,
    "theme" | "theme_preset" | "font_family" | "ui_radius" | "ui_density"
  >
> {
  const rawPreset = cfg.theme_preset as string | undefined;
  const themePreset: ThemePreset =
    rawPreset === "neutral" || rawPreset === "sage" || rawPreset === "slate"
      ? rawPreset
      : "warm";
  return {
    theme: cfg.theme ?? "light",
    theme_preset: themePreset,
    font_family: cfg.font_family ?? "auto",
    ui_radius: cfg.ui_radius ?? "auto",
    ui_density: cfg.ui_density ?? "default",
  };
}

export interface AppError {
  code: string;
  message: string;
  hint: string;
}

export type SetupErrorDto = AppError;

export type SetupSourceKind =
  | "auto_default"
  | "auto_registry"
  | "auto_config"
  | "manual_offline"
  | "vault_only"
  | "plaintext_import";

export interface SetupAccountItem {
  account_id: string;
  wxid: string;
  display_name: string;
  nick_name?: string | null;
  alias?: string | null;
  has_avatar?: boolean;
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
  has_emoticon_key: boolean;
  emoticon_key_fingerprint: string | null;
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

export type RulePackSource =
  | "built_in"
  | "install_dir"
  | "workspace"
  | "explicit";

export interface LoadedRulePackSummaryDto {
  pack_id: string;
  description: string | null;
  source: RulePackSource;
  config_cipher_count: number;
  pe_rule_count: number;
  memory_marker_count: number;
}

export type WechatProbeStatus =
  | "ready"
  | "pe_file_probed"
  | "process_not_running"
  | "access_denied"
  | "module_not_found"
  | "unsupported_platform";

export interface WechatRuntimeDiagnosticsDto {
  status: WechatProbeStatus;
  process_count: number;
  is_64bit: boolean | null;
  pe_fingerprint: string | null;
  detected_version: string | null;
  matched_pe_rules: string[];
  compatible_config_cipher_rules: string[];
  hint: string;
}

export interface KeyRulesDiagnosticsDto {
  packs: LoadedRulePackSummaryDto[];
  warnings: string[];
  runtime: WechatRuntimeDiagnosticsDto;
  workspace_rules_dir_exists: boolean;
}

export interface ImportPlaintextDbDirInput {
  source_db_dir: string;
  account_id?: string | null;
  wxid?: string | null;
  source_account_dir?: string | null;
  force_overwrite?: boolean;
}

export interface ImportPlaintextDbResultDto {
  account_id: string;
  wxid: string;
  target_db_dir: string;
  metadata_path: string;
  imported_db_count: number;
  imported_files: string[];
  imported_at_unix: number;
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
  offline_emoticon_key_hex?: string | null;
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

// ---------------------------------------------------------------------------
// add-chat-viewer 浏览与媒体 IPC 契约 DTO（与 design.md 严格 1:1 对齐）
// ---------------------------------------------------------------------------

export interface TimelineCursor {
  timestamp: number;
  local_id: number;
  shard?: string | null;
}

export interface ContactInfo {
  username: string;
  alias: string | null;
  nick_name: string | null;
  remark: string | null;
  head_img_md5: string | null;
  flag?: number;
}

export interface ViewerAccountContextDto {
  account_id: string;
  wxid: string;
  display_name: string;
  message_shard_count: number;
  has_session_db: boolean;
  has_contact_db: boolean;
  has_head_image_db: boolean;
  has_hardlink_db: boolean;
  has_emoticon_db: boolean;
  has_media_shards: boolean;
  has_v2_media_key: boolean;
  has_emoticon_key: boolean;
  has_ffmpeg_configured: boolean;
  ffmpeg_source?: FfmpegSource;
}

export interface ViewerSessionDto {
  session_id: string;
  title: string;
  is_group: boolean;
  last_timestamp: number;
  last_message_preview: string | null;
  has_avatar: boolean;
  is_folded: boolean;
  session_kind?: SessionKind;
  unread_count?: number;
}

export interface GetSessionMessagesInput {
  session_id: string;
  before: TimelineCursor | null;
  limit: number;
}

export type ViewerInfoCardCategory =
  | "red_packet"
  | "transfer"
  | "call"
  | "location"
  | "mini_program"
  | "link"
  | "file"
  | "emoji"
  | "unknown";

export interface ViewerInfoCardDto {
  category: ViewerInfoCardCategory;
  title: string;
  subtitle: string | null;
  details: [string, string][];
}

export type ViewerMessageKind =
  | "text"
  | "image"
  | "voice"
  | "video"
  | "file"
  | "link"
  | "quote"
  | "merged_forward"
  | "system"
  | "emoji"
  | "red_packet"
  | "transfer"
  | "call"
  | "location"
  | "mini_program"
  | "unknown";

export interface ViewerForwardedItemDto {
  sender_name: string;
  timestamp_label: string;
  data_type: number;
  kind: ViewerMessageKind;
  summary: string;
  media_md5?: string | null;
  thumb_md5?: string | null;
  data_id?: string | null;
  file_size?: number | null;
  media_ext?: string | null;
  children: ViewerForwardedItemDto[];
}

export type ViewerMessageContentDto =
  | { type: "text"; text: string }
  | {
      type: "image";
      md5: string | null;
      local_file_stem?: string | null;
      length: number | null;
      thumb_length: number | null;
    }
  | {
      type: "voice";
      length_ms: number | null;
      voice_format: number | null;
      client_msg_id: string | null;
      transcript?: string | null;
    }
  | {
      type: "video";
      md5: string | null;
      length: number | null;
      play_length_sec: number | null;
      thumb_length: number | null;
    }
  | {
      type: "file";
      file_name: string;
      size_bytes: number | null;
      ext: string | null;
      md5: string | null;
    }
  | {
      type: "link";
      title: string;
      description: string | null;
      url: string | null;
      source_name: string | null;
      card: ViewerInfoCardDto;
    }
  | {
      type: "quote";
      text: string;
      quoted_sender: string | null;
      quoted_content: string;
      quoted_server_id: number | null;
      quoted_type: number | null;
    }
  | {
      type: "merged_forward";
      title: string;
      items: ViewerForwardedItemDto[];
      truncated_by_depth: boolean;
    }
  | { type: "system"; text: string }
  | {
      type: "emoji";
      md5: string | null;
      product_id: string | null;
      local_cache_key: string | null;
      width: number | null;
      height: number | null;
      caption?: string | null;
      card: ViewerInfoCardDto;
    }
  | { type: "red_packet"; card: ViewerInfoCardDto }
  | { type: "transfer"; card: ViewerInfoCardDto }
  | { type: "call"; card: ViewerInfoCardDto }
  | { type: "location"; card: ViewerInfoCardDto }
  | { type: "mini_program"; card: ViewerInfoCardDto }
  | { type: "unknown"; raw_type: number; summary: string };

export interface ViewerMessageDto {
  local_id: number;
  server_id: number;
  session_id: string;
  sender_id: string;
  sender_name: string;
  is_self: boolean;
  timestamp: number;
  text: string;
  shard: string;
  raw_type: number;
  full_local_type: number;
  compress_flag: number;
  was_zstd_compressed: boolean;
  content: ViewerMessageContentDto;
}

export interface ViewerMessagePageDto {
  messages: ViewerMessageDto[];
  next_cursor: TimelineCursor | null;
  has_more: boolean;
}

export interface AttachmentMetaDto {
  md5: string;
  file_name: string;
  relative_path: string;
  file_size: number | null;
  exists_locally: boolean;
  category: "image" | "video" | "file" | "other";
}

export type ViewerImageKind = "image" | "emoji";
export type ViewerImageVariant = "thumb" | "original";

export interface ResolveViewerImageInput {
  md5: string | null;
  local_file_stem?: string | null;
  thumb_md5?: string | null;
  record_data_id?: string | null;
  timestamp?: number | null;
  session_id: string;
  kind: ViewerImageKind;
  variant: ViewerImageVariant;
}

export interface SaveCachedMediaInput {
  account_id?: string | null;
  cache_key: string;
  destination_path?: string | null;
  suggested_file_name?: string | null;
}

export interface SaveCachedMediaResult {
  saved: boolean;
  cancelled: boolean;
  saved_path: string | null;
  byte_len: number;
}

export interface ResolveViewerVoiceInput {
  session_id: string;
  local_id: number;
  server_id: number;
  client_msg_id: string | null;
}

export type ResolvedMediaStatus = "decoded" | "fallback_thumbnail" | "not_found";

export interface ResolvedMediaDto {
  status: ResolvedMediaStatus;
  cache_key: string | null;
  mime_type: string | null;
  cache_hit: boolean;
  fallback_reason: string | null;
}

export interface ResolveViewerVideoInput {
  md5: string | null;
  timestamp?: number | null;
}

export interface ResolvedVideoDto {
  status: "stream_ready" | "fallback_thumbnail" | "not_found";
  stream_url: string | null;
  mime_type: string | null;
  file_size: number | null;
  thumb_cache_key: string | null;
  thumb_mime_type: string | null;
  reason: string | null;
}

export interface ResolveViewerAttachmentInput {
  md5: string | null;
  file_name?: string | null;
  timestamp?: number | null;
}

export interface ResolvedAttachmentDto {
  exists_locally: boolean;
  file_name: string;
  relative_path: string | null;
  file_size: number | null;
  extension: string | null;
  can_direct_open: boolean;
  open_block_reason: string | null;
}

export interface AttachmentActionResult {
  ok: boolean;
  message: string;
}

export interface SaveViewerAttachmentInput {
  md5: string | null;
  file_name?: string | null;
  timestamp?: number | null;
  suggested_file_name?: string | null;
  destination_path?: string | null;
}

// ---------------------------------------------------------------------------
// Blob URL 生命周期池（LRU 上限 + 显式 revokeObjectURL）与前端有界并发媒体队列
// ---------------------------------------------------------------------------

function safeRevokeObjectUrl(url: string): void {
  if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
    URL.revokeObjectURL(url);
  }
}

export class BlobUrlPool {
  private readonly maxEntries: number;
  private readonly entries = new Map<string, string>();
  private readonly refCounts = new Map<string, number>();

  constructor(maxEntries = 160) {
    this.maxEntries = Math.max(16, maxEntries);
  }

  get size(): number {
    return this.entries.size;
  }

  get(key: string): string | undefined {
    const url = this.entries.get(key);
    if (!url) {
      return undefined;
    }
    this.entries.delete(key);
    this.entries.set(key, url);
    return url;
  }

  retain(key: string): void {
    if (!this.entries.has(key)) {
      return;
    }
    this.refCounts.set(key, (this.refCounts.get(key) ?? 0) + 1);
  }

  release(key: string): void {
    const current = this.refCounts.get(key);
    if (current !== undefined) {
      if (current <= 1) {
        this.refCounts.delete(key);
      } else {
        this.refCounts.set(key, current - 1);
      }
    }
    if (this.entries.size > this.maxEntries) {
      this.evictUnused();
    }
  }

  private evictUnused(protectedKey?: string): void {
    if (this.entries.size <= this.maxEntries) {
      return;
    }
    for (const [key, url] of this.entries) {
      if (this.entries.size <= this.maxEntries) {
        break;
      }
      if (key !== protectedKey && (this.refCounts.get(key) ?? 0) === 0) {
        this.entries.delete(key);
        this.refCounts.delete(key);
        safeRevokeObjectUrl(url);
      }
    }
  }

  setBlob(key: string, blob: Blob): string {
    const existing = this.entries.get(key);
    if (existing) {
      this.entries.delete(key);
      this.entries.set(key, existing);
      return existing;
    }
    const url = URL.createObjectURL(blob);
    this.entries.set(key, url);
    this.evictUnused(key);
    return url;
  }

  setBytes(
    key: string,
    bytes: ArrayBuffer | Uint8Array | number[],
    mimeType: string,
  ): string {
    const existing = this.get(key);
    if (existing) {
      return existing;
    }
    const part = normalizeBinaryResponse(bytes);
    const blob = new Blob([part], { type: mimeType });
    return this.setBlob(key, blob);
  }

  delete(key: string): void {
    this.refCounts.delete(key);
    const existing = this.entries.get(key);
    if (existing) {
      this.entries.delete(key);
      safeRevokeObjectUrl(existing);
    }
  }

  clear(): void {
    for (const url of this.entries.values()) {
      safeRevokeObjectUrl(url);
    }
    this.entries.clear();
    this.refCounts.clear();
  }
}

export type QueuedMediaOutcome<T> =
  | { stale: true }
  | { stale: false; value: T };

interface PendingQueueItem {
  expectedGeneration: number;
  isStale?: () => boolean;
  run: () => void;
  cancelAsStale: () => void;
}

export class MediaLoadQueue {
  private readonly maxConcurrency: number;
  private generation = 0;
  private activeCount = 0;
  private readonly pending: PendingQueueItem[] = [];

  constructor(maxConcurrency = 4) {
    this.maxConcurrency = Math.max(1, maxConcurrency);
  }

  get currentGeneration(): number {
    return this.generation;
  }

  bumpGeneration(): number {
    this.generation += 1;
    while (this.pending.length > 0) {
      const item = this.pending.shift();
      item?.cancelAsStale();
    }
    return this.generation;
  }

  enqueue<T>(
    expectedGeneration: number,
    task: () => Promise<T>,
    isStale?: () => boolean,
  ): Promise<QueuedMediaOutcome<T>> {
    if (expectedGeneration !== this.generation || isStale?.()) {
      return Promise.resolve({ stale: true });
    }

    return new Promise<QueuedMediaOutcome<T>>((resolve, reject) => {
      const execute = () => {
        if (expectedGeneration !== this.generation || isStale?.()) {
          resolve({ stale: true });
          this.drain();
          return;
        }
        this.activeCount += 1;
        task()
          .then((value) => {
            if (expectedGeneration !== this.generation || isStale?.()) {
              resolve({ stale: true });
            } else {
              resolve({ stale: false, value });
            }
          })
          .catch((err: unknown) => {
            if (expectedGeneration !== this.generation || isStale?.()) {
              resolve({ stale: true });
            } else {
              reject(err);
            }
          })
          .finally(() => {
            this.activeCount = Math.max(0, this.activeCount - 1);
            this.drain();
          });
      };

      if (this.activeCount < this.maxConcurrency) {
        execute();
      } else {
        this.pending.push({
          expectedGeneration,
          isStale,
          run: execute,
          cancelAsStale: () => resolve({ stale: true }),
        });
      }
    });
  }

  private drain(): void {
    while (this.activeCount < this.maxConcurrency && this.pending.length > 0) {
      const next = this.pending.shift();
      if (!next) {
        continue;
      }
      if (next.expectedGeneration !== this.generation || next.isStale?.()) {
        next.cancelAsStale();
        continue;
      }
      next.run();
    }
  }
}

export function normalizeBinaryResponse(raw: unknown): ArrayBuffer {
  if (raw instanceof ArrayBuffer) {
    return raw;
  }
  if (ArrayBuffer.isView(raw)) {
    const view = new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
    if (raw.buffer instanceof ArrayBuffer) {
      return raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength);
    }
    return Uint8Array.from(view).buffer;
  }
  if (Array.isArray(raw)) {
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i += 1) {
      const value = raw[i];
      if (
        typeof value !== "number" ||
        !Number.isInteger(value) ||
        value < 0 ||
        value > 255
      ) {
        throw {
          code: "INVALID_RESPONSE",
          message: "媒体数据格式无效",
          hint: "请重新载入当前会话或稍后重试。",
        } satisfies AppError;
      }
      out[i] = value;
    }
    return out.buffer;
  }
  throw {
    code: "INVALID_RESPONSE",
    message: "媒体数据格式无效",
    hint: "请重新载入当前会话或稍后重试。",
  } satisfies AppError;
}

export function sniffImageMime(bytes: ArrayBuffer | Uint8Array): string {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (
    view.length >= 8 &&
    view[0] === 0x89 &&
    view[1] === 0x50 &&
    view[2] === 0x4e &&
    view[3] === 0x47 &&
    view[4] === 0x0d &&
    view[5] === 0x0a &&
    view[6] === 0x1a &&
    view[7] === 0x0a
  ) {
    return "image/png";
  }
  if (
    view.length >= 3 &&
    view[0] === 0xff &&
    view[1] === 0xd8 &&
    view[2] === 0xff
  ) {
    return "image/jpeg";
  }
  if (
    view.length >= 4 &&
    view[0] === 0x47 &&
    view[1] === 0x49 &&
    view[2] === 0x46 &&
    view[3] === 0x38
  ) {
    return "image/gif";
  }
  if (
    view.length >= 12 &&
    view[0] === 0x52 &&
    view[1] === 0x49 &&
    view[2] === 0x46 &&
    view[3] === 0x46 &&
    view[8] === 0x57 &&
    view[9] === 0x45 &&
    view[10] === 0x42 &&
    view[11] === 0x50
  ) {
    return "image/webp";
  }
  if (view.length >= 2 && view[0] === 0x42 && view[1] === 0x4d) {
    return "image/bmp";
  }
  return "image/jpeg";
}

// ---------------------------------------------------------------------------
// 既有壳层与引导向导演示数据
// ---------------------------------------------------------------------------

const DEMO_WORKSPACE_DIR = "C:\\ChatFolio\\workspace";
const DEMO_CONFIG_PATH = "C:\\ChatFolio\\workspace\\config.json";

const DEMO_SHELL_STATUS: AppShellStatus = {
  app_version: __APP_VERSION__,
  platform: "browser-demo",
  build_flavor: "full",
  default_workspace_dir: DEMO_WORKSPACE_DIR,
  active_config_path: DEMO_CONFIG_PATH,
  ffmpeg_source: "none",
  ffmpeg_available: false,
  runtime_mode: "installed",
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
  theme: "light",
  theme_preset: "warm",
  font_family: "auto",
  ui_radius: "auto",
  ui_density: "default",
  ffmpeg_path: null,
  live_sync_enabled: true,
};

const DEMO_SETUP_ACCOUNTS: SetupAccountItem[] = [
  {
    account_id: "wxid_synthetic_demo_01",
    wxid: "wxid_synthetic_demo_01",
    display_name: "林安（演示账号）",
    nick_name: "林安（演示账号）",
    alias: "chatfolio_demo",
    has_avatar: true,
    source_kind: "auto_default",
    source_account_dir: "C:\\ChatFolio\\demo-source\\wxid_synthetic_demo_01",
    db_storage_dir:
      "C:\\ChatFolio\\demo-source\\wxid_synthetic_demo_01\\db_storage",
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
    nick_name: null,
    alias: null,
    has_avatar: false,
    source_kind: "auto_config",
    source_account_dir: "C:\\ChatFolio\\demo-source\\wxid_synthetic_demo_02",
    db_storage_dir:
      "C:\\ChatFolio\\demo-source\\wxid_synthetic_demo_02\\db_storage",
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
  has_emoticon_key: true,
  emoticon_key_fingerprint: "fp:7e2b9104",
  verified_dbs: [
    "session.db",
    "contact.db",
    "message/message_0.db",
    "media/media_0.db",
  ],
  anchor_db: "session.db",
  saved_at_unix: 1_764_320_000,
};

function createDemoHostRequiredError(actionLabel: string): AppError {
  return {
    code: "DESKTOP_HOST_REQUIRED",
    message: `当前处于纯浏览器只读演示模式，无法执行「${actionLabel}」。`,
    hint: "请通过 `npm run tauri dev` 或打包后的 ChatFolio 桌面客户端启动，再执行本地扫 Key、DPAPI 保险库写入或只读解密。",
  };
}

function isAppErrorObject(value: unknown): value is AppError {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.code === "string" && typeof candidate.message === "string"
  );
}

export function isTauriRuntime(): boolean {
  return isTauri();
}

export function isDesktopHost(): boolean {
  return isTauriRuntime();
}

export function parseAppError(err: unknown): AppError {
  if (isAppErrorObject(err)) {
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
        if (isAppErrorObject(parsed)) {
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
    return parseAppError(err.message);
  }

  return {
    code: "UNKNOWN_ERROR",
    message: "未知桌面宿主调用错误。",
    hint: "请刷新页面或重启桌面宿主后重试。",
  };
}

export const parseSetupError = parseAppError;

export function formatIpcError(err: unknown): string {
  if (isAppErrorObject(err)) {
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

function validateSafeAbsolutePath(
  rawPath: string,
  fieldLabel: string,
): string | null {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return null;
  }
  if (trimmed.includes("\0")) {
    return `${fieldLabel}包含非法空字符。`;
  }

  const normalized = trimmed.replaceAll("/", "\\");
  const isWindowsDriveAbs = /^[A-Za-z]:\\/.test(normalized);
  const isUncAbs = normalized.startsWith("\\\\") && normalized.length > 2;
  const isPosixAbs = trimmed.startsWith("/");

  if (!isWindowsDriveAbs && !isUncAbs && !isPosixAbs) {
    return `${fieldLabel}必须为绝对路径。`;
  }

  const segments = normalized
    .split("\\")
    .map((segment) => segment.trim().toLowerCase())
    .filter(Boolean);

  if (segments.includes("xwechat_files") || segments.includes("db_storage")) {
    return `红线拦截：${fieldLabel}禁止指向或落入微信源数据目录（xwechat_files / db_storage）内。`;
  }

  if (segments.includes("..")) {
    return `${fieldLabel}路径不能包含上级目录跳转段（..）。`;
  }

  return null;
}

export function validateWorkspaceDirInput(rawPath: string): string | null {
  if (!rawPath.trim()) {
    return "工作目录路径不能为空。";
  }
  return validateSafeAbsolutePath(rawPath, "工作目录");
}

export function validateFfmpegPathInput(rawPath: string): string | null {
  return validateSafeAbsolutePath(rawPath, "本机 ffmpeg_path");
}

function hasWorkspaceDbSegment(rawPath: string): boolean {
  const segments = rawPath
    .trim()
    .replaceAll("/", "\\")
    .split("\\")
    .map((segment) => segment.trim().toLowerCase())
    .filter(Boolean);

  for (let idx = 0; idx + 2 < segments.length; idx += 1) {
    if (segments[idx] === "accounts" && segments[idx + 2] === "db") {
      return true;
    }
  }
  return false;
}

export function validateExportOutputDirInput(rawPath: string): string | null {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return "导出输出目录不能为空。";
  }
  const baseErr = validateSafeAbsolutePath(trimmed, "导出输出目录");
  if (baseErr) {
    return baseErr;
  }

  if (hasWorkspaceDbSegment(trimmed)) {
    return "红线拦截：导出输出目录禁止落入工作区账号解密库（accounts/<id>/db）目录内。";
  }

  return null;
}

export function validateExportCursorPathInput(
  rawPath: string,
  fieldLabel = "游标文件路径",
): string | null {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return null;
  }
  const baseErr = validateSafeAbsolutePath(trimmed, fieldLabel);
  if (baseErr) {
    return baseErr;
  }

  if (hasWorkspaceDbSegment(trimmed)) {
    return `红线拦截：${fieldLabel}禁止落入工作区账号解密库（accounts/<id>/db）目录内。`;
  }

  if (trimmed.endsWith("\\") || trimmed.endsWith("/")) {
    return `${fieldLabel}需指向具体文件（例如 cursor.json），不能以目录分隔符结尾。`;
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
  const normalizedForParse = trimmed.replace(/^socks5h?:\/\//i, "http://");
  try {
    const parsed = new URL(normalizedForParse);
    if (!parsed.hostname) {
      return "代理地址缺少有效主机名。";
    }
  } catch {
    return "代理地址 URL 语法非法（请检查主机名、IPv6 方括号或端口格式）。";
  }
  return null;
}

export function isFfmpegSource(value: unknown): value is FfmpegSource {
  return (
    value === "custom" ||
    value === "sidecar" ||
    value === "system_path" ||
    value === "none"
  );
}

export function resolveShellFfmpegSource(
  status:
    | Pick<AppShellStatus, "ffmpeg_source" | "ffmpeg_available">
    | null
    | undefined,
  configuredFfmpegPath?: string | null,
): FfmpegSource {
  if (isFfmpegSource(status?.ffmpeg_source)) {
    return status.ffmpeg_source;
  }
  if (configuredFfmpegPath?.trim()) {
    return "custom";
  }
  if (status?.ffmpeg_available) {
    return "sidecar";
  }
  return "none";
}

export function resolveViewerFfmpegSource(
  context:
    | Pick<ViewerAccountContextDto, "ffmpeg_source" | "has_ffmpeg_configured">
    | null
    | undefined,
): FfmpegSource {
  if (!context) {
    return "none";
  }
  if (isFfmpegSource(context.ffmpeg_source)) {
    return context.ffmpeg_source;
  }
  return context.has_ffmpeg_configured ? "custom" : "none";
}

export function resolveRuntimeMode(
  status: Pick<AppShellStatus, "runtime_mode"> | null | undefined,
): RuntimeMode {
  return status?.runtime_mode === "portable" ? "portable" : "installed";
}

export async function getAppShellStatus(): Promise<AppShellStatus> {
  if (!isTauriRuntime()) {
    return {
      ...DEMO_SHELL_STATUS,
      runtime_mode: "installed",
      core_capabilities: DEMO_SHELL_STATUS.core_capabilities.map((item) => ({
        ...item,
      })),
    };
  }
  const status = await invoke<AppShellStatus>("get_app_shell_status");
  const inferredAvailable =
    status.ffmpeg_available ??
    (isFfmpegSource(status.ffmpeg_source)
      ? status.ffmpeg_source !== "none"
      : undefined);
  return {
    ...status,
    runtime_mode: resolveRuntimeMode(status),
    ...(inferredAvailable !== undefined
      ? { ffmpeg_available: inferredAvailable }
      : {}),
  };
}

export async function getDefaultWorkspaceDir(): Promise<string> {
  if (!isTauriRuntime()) {
    return DEMO_WORKSPACE_DIR;
  }
  return invoke<string>("get_default_workspace_dir");
}

export async function getDefaultExportDir(): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("get_default_export_dir");
}

export async function loadGlobalConfig(): Promise<GlobalConfig> {
  if (!isTauriRuntime()) {
    return {
      ...DEMO_GLOBAL_CONFIG,
      live_sync_enabled: getSyntheticLiveSyncEnabled(),
    };
  }
  return invoke<GlobalConfig>("load_global_config");
}

export async function saveGlobalConfig(
  config: GlobalConfig,
): Promise<GlobalConfig> {
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
    return DEMO_EXTERNAL_PROVIDERS.map((item) => ({ ...item }));
  }
  return invoke<ExternalProviderItem[]>("list_external_providers");
}

export async function scanAccountKey(
  input: ScanAccountKeyInput,
): Promise<VaultSummaryDto> {
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("本机 0x0410 只读扫 Key");
  }
  return invoke<VaultSummaryDto>("scan_account_key", { input });
}

export async function cancelAccountKeyScan(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  return invoke<boolean>("cancel_account_key_scan");
}

export async function onScanProgress(
  handler: (progress: ScanProgressDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("手动导入密钥并写入 DPAPI 保险库");
  }
  return invoke<VaultSummaryDto>("import_manual_key", { input });
}

export async function runExternalKeyProvider(
  input: RunExternalProviderInput,
): Promise<VaultSummaryDto> {
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("执行外部 KeyProvider CLI 扩展");
  }
  return invoke<VaultSummaryDto>("run_external_key_provider", { input });
}

export async function getKeyRulesDiagnostics(
  pePathOverride: string | null = null,
): Promise<KeyRulesDiagnosticsDto> {
  const normalized = pePathOverride?.trim() ? pePathOverride.trim() : null;
  if (!isTauriRuntime()) {
    return {
      packs: [
        {
          pack_id: "built-in-wechat4",
          description: "内置微信 PC 4.1.10+/4.2+ 默认规则集（浏览器预览样例）",
          source: "built_in",
          config_cipher_count: 2,
          pe_rule_count: 3,
          memory_marker_count: 2,
        },
      ],
      warnings: [],
      runtime: {
        status: "process_not_running",
        process_count: 0,
        is_64bit: true,
        pe_fingerprint: null,
        detected_version: null,
        matched_pe_rules: [],
        compatible_config_cipher_rules: ["wx4_config_cipher_v42", "wx4_config_cipher_v41"],
        hint: "当前为纯浏览器只读演示模式，微信进程探测需在 Tauri 桌面窗口执行。",
      },
      workspace_rules_dir_exists: false,
    };
  }
  return invoke<KeyRulesDiagnosticsDto>("get_key_rules_diagnostics", {
    pePathOverride: normalized,
  });
}

export async function importPlaintextDbDir(
  input: ImportPlaintextDbDirInput,
): Promise<ImportPlaintextDbResultDto> {
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("导入外部已解密明文 SQLite 目录");
  }
  return invoke<ImportPlaintextDbResultDto>("import_plaintext_db_dir", {
    input: {
      source_db_dir: input.source_db_dir,
      account_id: input.account_id ?? null,
      wxid: input.wxid ?? null,
      source_account_dir: input.source_account_dir ?? null,
      force_overwrite: input.force_overwrite ?? false,
    },
  });
}

export async function inspectAccountVault(
  accountId: string,
  dbStorageDir: string | null = null,
): Promise<VaultSummaryDto | null> {
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("首次只读并行解密初始化");
  }
  return invoke<DecryptRunSummaryDto>("run_initial_decrypt", { input });
}

export async function switchActiveAccount(
  accountId: string,
): Promise<GlobalConfig> {
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("切换当前激活账号并写入 config.json");
  }
  return invoke<GlobalConfig>("switch_active_account", { accountId });
}

// ---------------------------------------------------------------------------
// add-chat-viewer 9 个浏览与受控二进制媒体 IPC 命令封装
// ---------------------------------------------------------------------------

const CACHE_KEY_REGEX = /^[0-9a-f]{64}\.(jpg|png|gif|webp|bmp|wav)$/;

export async function getViewerAccountContext(): Promise<ViewerAccountContextDto> {
  if (!isTauriRuntime()) {
    const ctx = getSyntheticViewerAccountContext();
    return {
      ...ctx,
      ffmpeg_source: resolveViewerFfmpegSource(ctx),
    };
  }
  const ctx = await invoke<ViewerAccountContextDto>("get_viewer_account_context");
  return {
    ...ctx,
    ffmpeg_source: resolveViewerFfmpegSource(ctx),
  };
}

export async function listViewerSessions(
  query: string | null = null,
): Promise<ViewerSessionDto[]> {
  const normalizedQuery = query?.trim() ? query.trim() : null;
  if (!isTauriRuntime()) {
    return listSyntheticViewerSessions(normalizedQuery);
  }
  return invoke<ViewerSessionDto[]>("list_viewer_sessions", {
    query: normalizedQuery,
  });
}

export async function getSessionMessages(
  input: GetSessionMessagesInput,
): Promise<ViewerMessagePageDto> {
  if (!isTauriRuntime()) {
    return getSyntheticSessionMessages(input);
  }
  return invoke<ViewerMessagePageDto>("get_session_messages", { input });
}

export async function getViewerContact(
  username: string,
): Promise<ContactInfo | null> {
  if (!isTauriRuntime()) {
    return getSyntheticContact(username);
  }
  return invoke<ContactInfo | null>("get_viewer_contact", { username });
}

export async function getAttachmentMetadata(
  md5: string,
): Promise<AttachmentMetaDto | null> {
  if (!isTauriRuntime()) {
    return getSyntheticAttachmentMetadata(md5);
  }
  return invoke<AttachmentMetaDto | null>("get_attachment_metadata", { md5 });
}

export async function getContactAvatar(
  username: string,
): Promise<{ bytes: ArrayBuffer; mimeType: string }> {
  const raw = !isTauriRuntime()
    ? getSyntheticAvatarBytes(username)
    : await invoke<unknown>("get_contact_avatar", { username });
  const bytes = normalizeBinaryResponse(raw);
  return {
    bytes,
    mimeType: sniffImageMime(bytes),
  };
}

export async function getAccountSelfAvatar(
  accountId: string,
): Promise<{ bytes: ArrayBuffer; mimeType: string }> {
  const raw = !isTauriRuntime()
    ? getSyntheticAvatarBytes(accountId)
    : await invoke<unknown>("get_account_self_avatar", { accountId });
  const bytes = normalizeBinaryResponse(raw);
  return {
    bytes,
    mimeType: sniffImageMime(bytes),
  };
}

export async function resolveViewerImage(
  input: ResolveViewerImageInput,
): Promise<ResolvedMediaDto> {
  if (!isTauriRuntime()) {
    return resolveSyntheticViewerImage(input);
  }
  return invoke<ResolvedMediaDto>("resolve_viewer_image", { input });
}

export async function resolveViewerVoice(
  input: ResolveViewerVoiceInput,
): Promise<ResolvedMediaDto> {
  if (!isTauriRuntime()) {
    return resolveSyntheticViewerVoice(input);
  }
  return invoke<ResolvedMediaDto>("resolve_viewer_voice", { input });
}

export async function resolveViewerVideo(
  input: ResolveViewerVideoInput,
): Promise<ResolvedVideoDto> {
  if (!isTauriRuntime()) {
    return resolveSyntheticViewerVideo(input);
  }
  return invoke<ResolvedVideoDto>("resolve_viewer_video", { input });
}

export async function resolveViewerAttachment(
  input: ResolveViewerAttachmentInput,
): Promise<ResolvedAttachmentDto> {
  if (!isTauriRuntime()) {
    return resolveSyntheticViewerAttachment(input);
  }
  return invoke<ResolvedAttachmentDto>("resolve_viewer_attachment", { input });
}

export async function revealViewerAttachment(
  input: ResolveViewerAttachmentInput,
): Promise<AttachmentActionResult> {
  if (!isTauriRuntime()) {
    return revealSyntheticViewerAttachment(input);
  }
  return invoke<AttachmentActionResult>("reveal_viewer_attachment", { input });
}

export async function openViewerAttachment(
  input: ResolveViewerAttachmentInput,
): Promise<AttachmentActionResult> {
  if (!isTauriRuntime()) {
    return openSyntheticViewerAttachment(input);
  }
  return invoke<AttachmentActionResult>("open_viewer_attachment", { input });
}

export async function saveViewerAttachmentAs(
  input: SaveViewerAttachmentInput,
): Promise<SaveCachedMediaResult> {
  if (!isTauriRuntime()) {
    return saveSyntheticViewerAttachmentAs(input);
  }
  return invoke<SaveCachedMediaResult>("save_viewer_attachment_as", { input });
}

export async function readCachedMedia(cacheKey: string): Promise<ArrayBuffer> {
  if (!CACHE_KEY_REGEX.test(cacheKey)) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `非法媒体缓存键格式：${cacheKey}`,
      hint: "仅允许 <64位小写hex>.<jpg|png|gif|webp|bmp|wav>。",
    } satisfies AppError;
  }
  if (!isTauriRuntime()) {
    return normalizeBinaryResponse(getSyntheticCachedMediaBytes(cacheKey));
  }
  const raw = await invoke<unknown>("read_cached_media", { cacheKey });
  return normalizeBinaryResponse(raw);
}

export async function saveCachedMediaAs(
  input: SaveCachedMediaInput,
): Promise<SaveCachedMediaResult> {
  if (!CACHE_KEY_REGEX.test(input.cache_key)) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `非法媒体缓存键格式：${input.cache_key}`,
      hint: "仅允许 <64位小写hex>.<jpg|png|gif|webp|bmp|wav>。",
    } satisfies AppError;
  }
  if (!isTauriRuntime()) {
    const buffer = normalizeBinaryResponse(
      getSyntheticCachedMediaBytes(input.cache_key),
    );
    const fileName = input.suggested_file_name?.trim() || input.cache_key;
    if (typeof document !== "undefined" && typeof URL !== "undefined") {
      const blob = new Blob([buffer]);
      const objUrl = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = objUrl;
      anchor.download = fileName;
      anchor.style.display = "none";
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      URL.revokeObjectURL(objUrl);
    }
    return {
      saved: true,
      cancelled: false,
      saved_path: fileName,
      byte_len: buffer.byteLength,
    };
  }
  return invoke<SaveCachedMediaResult>("save_cached_media_as", { input });
}

// ---------------------------------------------------------------------------
// add-fts-search 独立 fts.db 全文检索与锚点上下文 IPC 契约（与冻结契约 1:1 对齐）
// ---------------------------------------------------------------------------

export interface FtsStatusDto {
  account_id: string;
  exists: boolean;
  schema_version: string | null;
  tokenizer_version: string | null;
  indexed_messages: number;
  scanned_messages: number;
  table_watermark_count: number;
  db_byte_len: number;
  last_indexed_unix: number | null;
  is_indexing: boolean;
  needs_update: boolean;
  has_decrypted_db: boolean;
}

export interface SyncFtsIndexInput {
  account_id?: string | null;
  rebuild?: boolean;
  batch_size?: number;
}

export interface FtsSyncSummaryDto {
  account_id: string;
  rebuilt: boolean;
  cancelled: boolean;
  batches_processed: number;
  scanned_messages: number;
  newly_indexed_messages: number;
  total_indexed_messages: number;
  last_indexed_unix: number | null;
}

export interface FtsIndexProgressDto {
  account_id: string;
  phase: string;
  scanned_messages: number;
  indexed_messages: number;
  batch_count: number;
}

export type FtsSortBy = "timestamp_desc" | "relevance";

export interface SearchFtsMessagesInput {
  account_id?: string | null;
  query: string;
  session_id?: string | null;
  sender_query?: string | null;
  kind?: string | null;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  sort_by?: FtsSortBy;
  limit?: number;
  offset?: number;
}

export interface FtsSnippetSegmentDto {
  text: string;
  highlighted: boolean;
}

export interface FtsSearchHitDto {
  shard: string;
  local_id: number;
  server_id: number;
  session_id: string;
  session_title: string;
  sender_id: string;
  sender_name: string;
  timestamp: number;
  kind: string;
  snippet_segments: FtsSnippetSegmentDto[];
}

export interface FtsSearchResponseDto {
  total_hits: number;
  has_more: boolean;
  hits: FtsSearchHitDto[];
}

export interface GetSessionMessagesAroundInput {
  session_id: string;
  anchor: TimelineCursor;
  before?: number;
  after?: number;
}

export interface ViewerMessageAroundDto {
  messages: ViewerMessageDto[];
  older_cursor: TimelineCursor | null;
  has_older: boolean;
  has_newer: boolean;
  anchor_found: boolean;
}

export async function getFtsStatus(
  accountId: string | null = null,
): Promise<FtsStatusDto> {
  const normalizedAccountId = accountId?.trim() ? accountId.trim() : null;
  if (!isTauriRuntime()) {
    return getSyntheticFtsStatus(normalizedAccountId);
  }
  return invoke<FtsStatusDto>("get_fts_status", {
    accountId: normalizedAccountId,
  });
}

export async function syncFtsIndex(
  input: SyncFtsIndexInput = {},
): Promise<FtsSyncSummaryDto> {
  if (!isTauriRuntime()) {
    return syncSyntheticFtsIndex(input);
  }
  return invoke<FtsSyncSummaryDto>("sync_fts_index", { input });
}

export async function cancelFtsIndex(
  accountId: string | null = null,
): Promise<boolean> {
  const normalizedAccountId = accountId?.trim() ? accountId.trim() : null;
  if (!isTauriRuntime()) {
    return cancelSyntheticFtsIndex(normalizedAccountId);
  }
  return invoke<boolean>("cancel_fts_index", {
    accountId: normalizedAccountId,
  });
}

export async function onFtsIndexProgress(
  handler: (progress: FtsIndexProgressDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return onSyntheticFtsIndexProgress(handler);
  }
  return listen<FtsIndexProgressDto>("fts:index-progress", (event) => {
    handler(event.payload);
  });
}

export async function searchFtsMessages(
  input: SearchFtsMessagesInput,
): Promise<FtsSearchResponseDto> {
  if (!isTauriRuntime()) {
    return searchSyntheticFtsMessages(input);
  }
  return invoke<FtsSearchResponseDto>("search_fts_messages", { input });
}

export async function getSessionMessagesAround(
  input: GetSessionMessagesAroundInput,
): Promise<ViewerMessageAroundDto> {
  if (!isTauriRuntime()) {
    return getSyntheticSessionMessagesAround(input);
  }
  return invoke<ViewerMessageAroundDto>("get_session_messages_around", {
    input,
  });
}

// ---------------------------------------------------------------------------
// add-sync-manager 增量同步与媒体缓存管理 IPC 契约（与冻结契约 1:1 对齐）
// ---------------------------------------------------------------------------

export type SyncDiffReason =
  | "new_db"
  | "target_missing"
  | "db_modified"
  | "wal_modified"
  | "db_and_wal_modified";

export interface SyncDbDiffItemDto {
  relative_path: string;
  reason: SyncDiffReason;
  source_db_bytes: number;
  source_wal_bytes: number;
}

export interface SyncDiffPreviewDto {
  total_source_dbs: number;
  unchanged_dbs: number;
  changed_dbs: SyncDbDiffItemDto[];
  pending_wal_dbs: number;
  manifest_exists: boolean;
  last_synced_unix: number | null;
}

export interface MediaCacheStatsDto {
  account_id: string;
  total_files: number;
  total_bytes: number;
  image_files: number;
  image_bytes: number;
  audio_files: number;
  audio_bytes: number;
  other_files: number;
  other_bytes: number;
  oldest_modified_unix: number | null;
  newest_modified_unix: number | null;
}

export interface SyncOverviewDto {
  account_id: string;
  wxid: string;
  source_kind: string;
  db_storage_dir: string;
  source_available: boolean;
  has_decrypted_db: boolean;
  last_synced_unix: number | null;
  diff_preview: SyncDiffPreviewDto | null;
  fts_status: FtsStatusDto;
  media_cache: MediaCacheStatsDto;
}

export interface RunIncrementalSyncInput {
  account_id?: string | null;
  force_full_decrypt?: boolean;
  update_fts?: boolean;
  rebuild_fts?: boolean;
}

export interface IncrementalSyncReportDto {
  account_id: string;
  source_available: boolean;
  last_synced_unix: number | null;
  total_found: number;
  decrypted: number;
  skipped: number;
  wal_dbs_merged: number;
  wal_frames_applied: number;
  entries: DecryptEntryDto[];
  fts_report: FtsSyncSummaryDto | null;
  media_cache: MediaCacheStatsDto;
}

export type SyncProgressStage =
  | "verifying_vault"
  | "decrypting_dbs"
  | "updating_fts"
  | "completed";

export interface SyncProgressDto {
  account_id: string;
  stage: SyncProgressStage;
  message: string;
}

export type MediaCacheCleanScope =
  | "all"
  | "images_only"
  | "audio_only"
  | "temp_files_only";

export interface CleanMediaCacheInput {
  account_id?: string | null;
  scope: MediaCacheCleanScope;
  older_than_days?: number | null;
  dry_run?: boolean;
}

export interface MediaCacheCleanReportDto {
  deleted_files: number;
  freed_bytes: number;
  skipped_files: number;
  remaining_files: number;
  remaining_bytes: number;
}

export async function getSyncOverview(
  accountId: string | null = null,
): Promise<SyncOverviewDto> {
  const normalizedAccountId = accountId?.trim() ? accountId.trim() : null;
  if (!isTauriRuntime()) {
    return getSyntheticSyncOverview(normalizedAccountId);
  }
  return invoke<SyncOverviewDto>("get_sync_overview", {
    accountId: normalizedAccountId,
  });
}

export async function runIncrementalSync(
  input: RunIncrementalSyncInput = {},
): Promise<IncrementalSyncReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticIncrementalSync(input);
  }
  return invoke<IncrementalSyncReportDto>("run_incremental_sync", { input });
}

export async function onSyncProgress(
  handler: (progress: SyncProgressDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return onSyntheticSyncProgress(handler);
  }
  return listen<SyncProgressDto>("sync:progress", (event) => {
    handler(event.payload);
  });
}

export async function getMediaCacheStats(
  accountId: string | null = null,
): Promise<MediaCacheStatsDto> {
  const normalizedAccountId = accountId?.trim() ? accountId.trim() : null;
  if (!isTauriRuntime()) {
    return getSyntheticMediaCacheStats(normalizedAccountId);
  }
  return invoke<MediaCacheStatsDto>("get_media_cache_stats", {
    accountId: normalizedAccountId,
  });
}

export async function cleanMediaCache(
  input: CleanMediaCacheInput,
): Promise<MediaCacheCleanReportDto> {
  if (!isTauriRuntime()) {
    return cleanSyntheticMediaCache(input);
  }
  return invoke<MediaCacheCleanReportDto>("clean_media_cache", { input });
}

// ---------------------------------------------------------------------------
// add-live-sync 实时自动同步 IPC 契约（与 Rust 1:1 锁定对齐）
// ---------------------------------------------------------------------------

export type LiveSyncStateKind =
  | "watching"
  | "syncing"
  | "paused"
  | "unsupported_source"
  | "source_unavailable"
  | "needs_rescan"
  | "error";

export interface LiveSyncStatusDto {
  enabled: boolean;
  account_id: string | null;
  state: LiveSyncStateKind;
  status_message: string;
  last_synced_unix: number | null;
  last_change_detected_unix: number | null;
  last_fast_patched_count: number;
  last_full_decrypted_count: number;
  missing_key_dbs: string[];
  fts_pending: boolean;
  last_error_code: string | null;
  last_error_message: string | null;
}

export interface LiveSyncUpdatedEventDto {
  account_id: string;
  synced_at_unix: number;
  changed_dbs: string[];
  fast_patched_count: number;
  full_decrypted_count: number;
  wal_frames_applied: number;
  contact_changed: boolean;
  session_changed: boolean;
  message_changed: boolean;
  missing_key_dbs: string[];
  fts_scheduled: boolean;
}

export async function getLiveSyncStatus(): Promise<LiveSyncStatusDto> {
  if (!isTauriRuntime()) {
    return getSyntheticLiveSyncStatus(DEMO_GLOBAL_CONFIG.active_account_id);
  }
  return invoke<LiveSyncStatusDto>("get_live_sync_status");
}

export async function setLiveSyncEnabled(
  enabled: boolean,
): Promise<LiveSyncStatusDto> {
  if (!isTauriRuntime()) {
    DEMO_GLOBAL_CONFIG.live_sync_enabled = enabled;
    return setSyntheticLiveSyncEnabled(
      enabled,
      DEMO_GLOBAL_CONFIG.active_account_id,
    );
  }
  return invoke<LiveSyncStatusDto>("set_live_sync_enabled", { enabled });
}

export async function triggerLiveSyncNow(): Promise<LiveSyncStatusDto> {
  if (!isTauriRuntime()) {
    return triggerSyntheticLiveSyncNow(DEMO_GLOBAL_CONFIG.active_account_id);
  }
  return invoke<LiveSyncStatusDto>("trigger_live_sync_now");
}

export async function onLiveSyncStatus(
  handler: (status: LiveSyncStatusDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return onSyntheticLiveStatus(handler);
  }
  return listen<LiveSyncStatusDto>("sync:live-status", (event) => {
    handler(event.payload);
  });
}

export async function onLiveSyncUpdated(
  handler: (event: LiveSyncUpdatedEventDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return onSyntheticLiveUpdated(handler);
  }
  return listen<LiveSyncUpdatedEventDto>("sync:live-updated", (event) => {
    handler(event.payload);
  });
}

/**
 * 仅用于 `!isDesktopHost()` 浏览器预览演示：基于 `wxid_synthetic_*` 数据模拟收到新消息并驱动 `sync:live-updated`。
 */
export async function simulateSyntheticLiveMessage(
  sessionId?: string | null,
): Promise<LiveSyncUpdatedEventDto | null> {
  if (isTauriRuntime()) {
    return null;
  }
  return runSyntheticLiveMessageDemo(sessionId);
}

// ---------------------------------------------------------------------------
// add-html-export 离线分片 HTML 导出 IPC 契约（与冻结契约 1:1 对齐）
// ---------------------------------------------------------------------------

export interface ExportableAccountDto {
  account_id: string;
  wxid: string;
  display_name: string;
  has_decrypted_db: boolean;
  source_available: boolean;
  is_active: boolean;
  last_synced_unix: number | null;
}

export interface ExportSessionItemDto {
  session_id: string;
  title: string;
  is_group: boolean;
  last_timestamp: number;
  is_folded?: boolean;
  session_kind?: SessionKind;
}

export interface ExportMediaOptionsInput {
  include_images: boolean;
  include_avatars: boolean;
  include_emojis: boolean;
  include_voices: boolean;
  include_videos: boolean;
  include_files: boolean;
  max_single_file_bytes: number | null;
  max_total_media_bytes: number | null;
}

export interface RunHtmlExportInput {
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  media: ExportMediaOptionsInput;
  theme_default?: ThemePreference;
}

export interface HtmlExportReportDto {
  output_dir: string;
  index_html_path: string;
  account_count: number;
  session_count: number;
  chunk_count: number;
  total_messages: number;
  assets_written: number;
  assets_deduplicated: number;
  asset_bytes: number;
  decoded_media: number;
  fallback_media: number;
  missing_media: number;
  cancelled: boolean;
  elapsed_ms: number;
  warnings: string[];
}

export interface ExportProgressDto {
  phase: string;
  account_id: string;
  session_title: string | null;
  processed_messages: number;
  exported_chunks: number;
  exported_assets: number;
}

export async function listExportableAccounts(): Promise<
  ExportableAccountDto[]
> {
  if (!isTauriRuntime()) {
    return listSyntheticExportableAccounts();
  }
  return invoke<ExportableAccountDto[]>("list_exportable_accounts");
}

export async function listExportAccountSessions(
  accountId: string,
): Promise<ExportSessionItemDto[]> {
  if (!isTauriRuntime()) {
    return listSyntheticExportAccountSessions(accountId);
  }
  return invoke<ExportSessionItemDto[]>("list_export_account_sessions", {
    accountId,
  });
}

export async function runHtmlExport(
  input: RunHtmlExportInput,
): Promise<HtmlExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticHtmlExport(input);
  }
  return invoke<HtmlExportReportDto>("run_html_export", { input });
}

// ---------------------------------------------------------------------------
// add-data-export Markdown 归档与增量游标 JSON 导出 IPC 契约（与冻结契约 1:1 对齐）
// ---------------------------------------------------------------------------

export interface RunMarkdownExportInput {
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  media: ExportMediaOptionsInput;
}

export interface MarkdownExportReportDto {
  output_dir: string;
  readme_path: string;
  account_count: number;
  session_count: number;
  total_messages: number;
  assets_written: number;
  assets_deduplicated: number;
  asset_bytes: number;
  decoded_media: number;
  fallback_media: number;
  missing_media: number;
  cancelled: boolean;
  elapsed_ms: number;
  warnings: string[];
}

export interface RunJsonExportInput {
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  media: ExportMediaOptionsInput;
  cursor_path?: string | null;
  cursor_out_path?: string | null;
  since_timestamp?: number | null;
}

export interface JsonExportReportDto {
  output_dir: string;
  manifest_path: string;
  cursor_out_path: string;
  account_count: number;
  session_count: number;
  total_messages: number;
  skipped_by_cursor: number;
  global_next_since: number | null;
  assets_written: number;
  assets_deduplicated: number;
  asset_bytes: number;
  decoded_media: number;
  fallback_media: number;
  missing_media: number;
  cancelled: boolean;
  elapsed_ms: number;
  warnings: string[];
}

export type OfficeExportFormat =
  | "csv"
  | "xlsx"
  | "docx"
  | "txt"
  | "contacts";

export interface RunOfficeExportInput {
  format: OfficeExportFormat;
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  media: ExportMediaOptionsInput;
}

export interface OfficeExportReportDto {
  format: OfficeExportFormat;
  output_dir: string;
  index_path: string;
  account_count: number;
  session_count: number;
  contact_count: number;
  total_messages: number;
  files_written: number;
  assets_written: number;
  assets_deduplicated: number;
  asset_bytes: number;
  decoded_media: number;
  fallback_media: number;
  missing_media: number;
  cancelled: boolean;
  elapsed_ms: number;
  warnings: string[];
}

export type AiCorpusFormat =
  | "chatml_jsonl"
  | "sharegpt_jsonl"
  | "prompt_bundle";

export interface PrivacyRedactionConfig {
  redact_phones: boolean;
  redact_emails: boolean;
  redact_id_cards: boolean;
  redact_bank_cards: boolean;
  redact_wxids: boolean;
  redact_urls: boolean;
  anonymize_names: boolean;
  custom_keywords: string[];
}

export interface PrivacyRedactionStats {
  phones_redacted: number;
  emails_redacted: number;
  id_cards_redacted: number;
  bank_cards_redacted: number;
  wxids_redacted: number;
  urls_redacted: number;
  names_anonymized: number;
  custom_keywords_redacted: number;
}

export interface AiCorpusOptions {
  format: AiCorpusFormat;
  session_gap_secs: number;
  burst_merge_secs: number;
  max_turns_per_window: number;
  min_turns_per_window: number;
  filter_system_noise: boolean;
  filter_media_only: boolean;
  filter_non_chat_sessions?: boolean;
  system_prompt: string | null;
  redaction: PrivacyRedactionConfig;
}

export interface AiCorpusTurn {
  role: string;
  speaker_label: string;
  content: string;
  start_timestamp: number;
  end_timestamp: number;
  merged_count: number;
}

export interface AiCorpusWindow {
  account_id: string;
  session_id: string;
  session_title: string;
  is_group: boolean;
  start_date: string;
  end_date: string;
  turns: AiCorpusTurn[];
  estimated_tokens: number;
}

export interface AiCorpusPreviewDto {
  windows_preview: AiCorpusWindow[];
  total_windows: number;
  total_turns: number;
  total_source_messages: number;
  filtered_noise_count: number;
  filtered_sessions_count?: number;
  merged_burst_count: number;
  estimated_tokens: number;
  estimated_chars: number;
  redaction_stats: PrivacyRedactionStats;
  cancelled: boolean;
}

export interface PreviewAiCorpusInput {
  account_ids: string[];
  session_ids?: string[] | null;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  max_preview_windows?: number | null;
  options: AiCorpusOptions;
}

export interface RunAiCorpusExportInput {
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  options: AiCorpusOptions;
}

export interface AiCorpusExportReportDto {
  format: AiCorpusFormat;
  output_dir: string;
  primary_output_path: string;
  manifest_path: string;
  account_count: number;
  session_count: number;
  window_count: number;
  turn_count: number;
  source_message_count: number;
  filtered_noise_count: number;
  filtered_sessions_count?: number;
  merged_burst_count: number;
  estimated_tokens: number;
  files_written: number;
  redaction_stats: PrivacyRedactionStats;
  cancelled: boolean;
  elapsed_ms: number;
  warnings: string[];
}

export async function previewAiCorpus(
  input: PreviewAiCorpusInput,
): Promise<AiCorpusPreviewDto> {
  if (!isTauriRuntime()) {
    return previewSyntheticAiCorpus(input);
  }
  return invoke<AiCorpusPreviewDto>("preview_ai_corpus", { input });
}

export async function runAiCorpusExport(
  input: RunAiCorpusExportInput,
): Promise<AiCorpusExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticAiCorpusExport(input);
  }
  return invoke<AiCorpusExportReportDto>("run_ai_corpus_export", { input });
}

export async function runMarkdownExport(
  input: RunMarkdownExportInput,
): Promise<MarkdownExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticMarkdownExport(input);
  }
  return invoke<MarkdownExportReportDto>("run_markdown_export", { input });
}

export async function runJsonExport(
  input: RunJsonExportInput,
): Promise<JsonExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticJsonExport(input);
  }
  return invoke<JsonExportReportDto>("run_json_export", { input });
}

export async function runOfficeExport(
  input: RunOfficeExportInput,
): Promise<OfficeExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticOfficeExport(input);
  }
  return invoke<OfficeExportReportDto>("run_office_export", { input });
}

export async function cancelExport(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return cancelSyntheticExport();
  }
  return invoke<boolean>("cancel_export");
}

export async function onExportProgress(
  handler: (progress: ExportProgressDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return onSyntheticExportProgress(handler);
  }
  return listen<ExportProgressDto>("export:progress", (event) => {
    handler(event.payload);
  });
}

// ---------------------------------------------------------------------------
// add-auto-updater 宿主签名自更新 IPC 契约（与 src-tauri/src/updater.rs 对齐）
// ---------------------------------------------------------------------------

export type UpdaterPubkeySource = "tauri_config" | "compile_env" | "none";

export interface UpdaterStatusDto {
  current_version: string;
  build_flavor?: BuildFlavor;
  configured: boolean;
  pubkey_source: UpdaterPubkeySource;
  endpoints_count: number;
  update_check_enabled: boolean;
  proxy_configured: boolean;
  proxy_display: string | null;
  portable_mode: boolean;
  can_auto_install: boolean;
  has_pending_update: boolean;
  pending_version: string | null;
  busy: boolean;
}

export interface CheckUpdateInput {
  manual?: boolean;
}

export type UpdateCheckStatus =
  | "disabled"
  | "not_configured"
  | "up_to_date"
  | "available";

export interface UpdateCheckResultDto {
  status: UpdateCheckStatus;
  current_version: string;
  available_version: string | null;
  pub_date: string | null;
  notes: string | null;
  portable_mode: boolean;
  can_auto_install: boolean;
  message: string;
}

export interface InstallUpdateInput {
  expected_version?: string | null;
}

export type UpdateInstallStatus = "installed" | "cancelled";

export interface UpdateInstallResultDto {
  status: UpdateInstallStatus;
  installed_version: string | null;
  restart_recommended: boolean;
  message: string;
}

export type UpdateProgressPhase =
  | "checking"
  | "downloading"
  | "verifying"
  | "installing"
  | "completed"
  | "cancelled"
  | "failed";

export interface UpdateProgressDto {
  phase: UpdateProgressPhase;
  version: string | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  message: string;
}

export async function getUpdaterStatus(): Promise<UpdaterStatusDto> {
  if (!isTauriRuntime()) {
    return {
      current_version: DEMO_SHELL_STATUS.app_version,
      build_flavor: "full",
      configured: false,
      pubkey_source: "none",
      endpoints_count: 0,
      update_check_enabled: false,
      proxy_configured: false,
      proxy_display: null,
      portable_mode: false,
      can_auto_install: false,
      has_pending_update: false,
      pending_version: null,
      busy: false,
    };
  }
  return invoke<UpdaterStatusDto>("get_updater_status");
}

export async function checkForUpdates(
  input: CheckUpdateInput = {},
): Promise<UpdateCheckResultDto> {
  if (!isTauriRuntime()) {
    const manual = Boolean(input.manual);
    if (!manual) {
      return {
        status: "disabled",
        current_version: DEMO_SHELL_STATUS.app_version,
        available_version: null,
        pub_date: null,
        notes: null,
        portable_mode: false,
        can_auto_install: false,
        message: "自动更新检查默认关闭（纯浏览器只读演示模式未发起任何网络请求）。",
      };
    }
    return {
      status: "not_configured",
      current_version: DEMO_SHELL_STATUS.app_version,
      available_version: null,
      pub_date: null,
      notes: null,
      portable_mode: false,
      can_auto_install: false,
      message:
        "当前处于纯浏览器只读演示模式且未注入正式 minisign 公钥，不发起外部更新检查。",
    };
  }
  return invoke<UpdateCheckResultDto>("check_for_updates", { input });
}

export async function downloadAndInstallUpdate(
  input: InstallUpdateInput = {},
): Promise<UpdateInstallResultDto> {
  if (!isTauriRuntime()) {
    throw createDemoHostRequiredError("下载并安装签名更新");
  }
  return invoke<UpdateInstallResultDto>("download_and_install_update", {
    input,
  });
}

export async function cancelUpdateDownload(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  return invoke<boolean>("cancel_update_download");
}

export async function listenUpdateProgress(
  cb: (progress: UpdateProgressDto) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<UpdateProgressDto>("updater://progress", (event) => {
    cb(event.payload);
  });
}

// ---------------------------------------------------------------------------
// add-chat-stats 纯离线聊天统计与数据洞察 IPC 契约
// ---------------------------------------------------------------------------

export interface ChatStatsQueryInput {
  account_id?: string | null;
  session_ids?: string[] | null;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  include_folded_groups?: boolean;
  top_contacts_limit?: number | null;
  top_words_limit?: number | null;
}

export interface ChatStatsOverviewDto {
  total_messages: number;
  sent_messages: number;
  received_messages: number;
  system_messages: number;
  sent_ratio_x10: number;
  active_sessions: number;
  direct_sessions: number;
  group_sessions: number;
  active_days: number;
  total_text_chars: number;
  first_timestamp: number | null;
  last_timestamp: number | null;
  first_date: string | null;
  last_date: string | null;
  peak_hour: number | null;
  peak_weekday: number | null;
}

export interface DailyMessageCountDto {
  date: string;
  count: number;
}

export interface ChatStreakStatsDto {
  longest_streak_days: number;
  longest_streak_start: string | null;
  longest_streak_end: string | null;
  current_streak_days: number;
  current_streak_start: string | null;
  current_streak_end: string | null;
  busiest_day: DailyMessageCountDto | null;
}

export interface ContactInteractionRankDto {
  session_id: string;
  title: string;
  is_group: boolean;
  total_messages: number;
  sent_messages: number;
  received_messages: number;
  active_days: number;
  last_timestamp: number;
}

export interface GroupMemberRankDto {
  session_id: string;
  session_title: string;
  sender_id: string;
  sender_name: string;
  is_self: boolean;
  message_count: number;
  text_chars: number;
  group_share_x10?: number;
}

export interface MonthlyMessageTrendDto {
  month: string;
  total: number;
  sent: number;
  received: number;
}

export interface MediaKindStatDto {
  kind_key: string;
  label: string;
  count: number;
  percent_x10: number;
}

export interface WordCloudEntryDto {
  word: string;
  count: number;
  weight: number;
}

export interface ChatStatsReportDto {
  account_id: string;
  overview: ChatStatsOverviewDto;
  streaks: ChatStreakStatsDto;
  heatmap_24x7: number[][];
  heatmap_max: number;
  hourly_totals: number[];
  weekday_totals: number[];
  top_contacts: ContactInteractionRankDto[];
  top_group_members: GroupMemberRankDto[];
  monthly_trend: MonthlyMessageTrendDto[];
  media_distribution: MediaKindStatDto[];
  word_cloud: WordCloudEntryDto[];
  top_emoticons: WordCloudEntryDto[];
  cancelled: boolean;
}

export async function getChatStats(
  input: ChatStatsQueryInput = {},
): Promise<ChatStatsReportDto> {
  if (!isTauriRuntime()) {
    return buildSyntheticChatStats(input.account_id, input);
  }
  return invoke<ChatStatsReportDto>("get_chat_stats", { input });
}

// ---------------------------------------------------------------------------
// add-annual-report 个人/双人年度报告与静态 HTML 分享导出 IPC 契约
// ---------------------------------------------------------------------------

export type AnnualReportMode = "personal" | "duo";

export interface AnnualReportQueryInput {
  account_id?: string | null;
  year?: number | null;
  peer_session_id?: string | null;
  include_folded_groups?: boolean;
}

export interface AnnualHighlightMessageDto {
  date: string;
  time_hms: string;
  sender_name: string;
  is_self: boolean;
  session_title: string;
  snippet: string;
}

export interface ScheduleProfileDto {
  earliest_message: AnnualHighlightMessageDto | null;
  latest_night_message: AnnualHighlightMessageDto | null;
  morning_count: number;
  afternoon_count: number;
  evening_count: number;
  late_night_count: number;
  chronotype_label: string;
  chronotype_desc: string;
  hourly_totals: number[];
}

export interface InteractionPersonaDto {
  title: string;
  summary: string;
}

export interface DuoInteractionMetricsDto {
  self_initiated_days: number;
  peer_initiated_days: number;
  mutual_active_days: number;
  self_avg_chars: number;
  peer_avg_chars: number;
  longest_single_day_count: number;
  longest_single_day_date: string | null;
}

export interface AnnualReportDataDto {
  mode: AnnualReportMode;
  year: number;
  available_years: number[];
  account_id: string;
  self_display_name: string;
  peer_session_id: string | null;
  peer_title: string | null;
  peer_is_group: boolean;
  total_messages: number;
  sent_messages: number;
  received_messages: number;
  system_messages: number;
  sent_ratio_x10: number;
  active_days: number;
  total_text_chars: number;
  active_sessions: number;
  longest_streak_days: number;
  longest_streak_start: string | null;
  longest_streak_end: string | null;
  busiest_day: DailyMessageCountDto | null;
  busiest_month: MonthlyMessageTrendDto | null;
  schedule: ScheduleProfileDto;
  persona: InteractionPersonaDto;
  first_message_of_year: AnnualHighlightMessageDto | null;
  last_message_of_year: AnnualHighlightMessageDto | null;
  monthly_trend: MonthlyMessageTrendDto[];
  top_contacts: ContactInteractionRankDto[];
  media_distribution: MediaKindStatDto[];
  annual_keywords: WordCloudEntryDto[];
  top_emoticons: WordCloudEntryDto[];
  duo_metrics: DuoInteractionMetricsDto | null;
  cancelled: boolean;
}

export interface ExportAnnualReportHtmlInput {
  account_id?: string | null;
  year?: number | null;
  peer_session_id?: string | null;
  include_folded_groups?: boolean;
  output_dir: string;
  theme_default?: ThemePreference;
}

export interface AnnualReportExportReportDto {
  output_dir: string;
  html_path: string;
  year: number;
  mode: AnnualReportMode;
  total_messages: number;
  byte_len: number;
}

export async function getAnnualReport(
  input: AnnualReportQueryInput = {},
): Promise<AnnualReportDataDto> {
  if (!isTauriRuntime()) {
    return buildSyntheticAnnualReport(input);
  }
  return invoke<AnnualReportDataDto>("get_annual_report", { input });
}

export async function exportAnnualReportHtml(
  input: ExportAnnualReportHtmlInput,
): Promise<AnnualReportExportReportDto> {
  if (!isTauriRuntime()) {
    return runSyntheticAnnualReportExport(input);
  }
  return invoke<AnnualReportExportReportDto>("export_annual_report_html", {
    input,
  });
}

// ---------------------------------------------------------------------------
// add-ai-analysis 桌面宿主默认关闭 AI 对话分析 IPC 契约（与 src-tauri/src/ai_analysis.rs 对齐）
// ---------------------------------------------------------------------------

export type AiProviderKind = "ollama" | "lm_studio" | "openai_compatible";

export type AiAnalysisTaskKind =
  | "comprehensive_analysis"
  | "relationship_summary"
  | "topic_clustering"
  | "todo_extraction"
  | "sentiment_trend"
  | "custom_qa";

export interface AiAnalysisConfigDto {
  enabled: boolean;
  provider: AiProviderKind;
  base_url: string;
  model: string;
  max_context_tokens: number;
  temperature_x100: number;
  timeout_secs: number;
  auto_update_model_catalog: boolean;
  has_api_key: boolean;
  api_key_fingerprint: string | null;
  is_local_endpoint: boolean;
}

export interface SaveAiAnalysisConfigInput {
  enabled: boolean;
  provider: AiProviderKind;
  base_url: string;
  model: string;
  max_context_tokens: number;
  temperature_x100: number;
  timeout_secs: number;
  auto_update_model_catalog?: boolean;
  new_api_key?: string | null;
  clear_api_key?: boolean;
}

export interface AiModelCatalogEntryDto {
  name: string;
  context_window: number;
  max_output?: number | null;
  reasoning: boolean;
  supports_temperature: boolean;
}

export interface AiModelCatalogDto {
  updated_at_unix: number | null;
  source: string;
  model_count: number;
  is_stale: boolean;
  ttl_secs: number;
  entries: Record<string, AiModelCatalogEntryDto>;
}

export interface TestAiConnectionInput {
  enabled?: boolean;
  provider?: AiProviderKind;
  base_url?: string;
  api_key?: string | null;
  use_saved_api_key?: boolean;
}

export interface AiConnectionTestDto {
  reachable: boolean;
  endpoint_host: string;
  is_local_endpoint: boolean;
  models: string[];
  model_contexts?: Record<string, number>;
  elapsed_ms: number;
  message: string;
}

export interface PrepareAiAnalysisPreviewInput {
  account_ids: string[];
  session_ids?: string[] | null;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  task: AiAnalysisTaskKind;
  custom_question?: string | null;
  options: AiCorpusOptions;
}

export interface AiAnalysisPreviewDto {
  preview_hash: string;
  task: AiAnalysisTaskKind;
  endpoint_summary: string;
  is_local_endpoint: boolean;
  model: string;
  system_prompt: string;
  redacted_payload: string;
  included_windows: number;
  total_windows: number;
  truncated: boolean;
  estimated_tokens: number;
  estimated_chars: number;
  source_message_count: number;
  filtered_noise_count: number;
  filtered_sessions_count?: number;
  merged_burst_count: number;
  redaction_stats: PrivacyRedactionStats;
  windows_preview: AiCorpusWindow[];
}

export interface RunAiAnalysisInput {
  confirmed_preview_hash: string;
}

export interface AiAnalysisResultDto {
  preview_hash: string;
  task: AiAnalysisTaskKind;
  provider: AiProviderKind;
  model: string;
  endpoint_host: string;
  is_local_endpoint: boolean;
  content: string;
  prompt_tokens: number | null;
  completion_tokens: number | null;
  total_tokens: number | null;
  elapsed_ms: number;
  redaction_stats: PrivacyRedactionStats;
}

export interface ExportAiAnalysisHtmlInput {
  task_label: string;
  model: string;
  endpoint_host: string;
  is_local_endpoint: boolean;
  account_id?: string | null;
  account_label?: string | null;
  session_summary?: string | null;
  content_markdown: string;
  prompt_tokens?: number | null;
  completion_tokens?: number | null;
  total_tokens?: number | null;
  elapsed_ms: number;
  redaction_stats: PrivacyRedactionStats;
  output_dir?: string | null;
  theme_default?: string | null;
  theme_preset?: string | null;
}

export interface AiAnalysisHtmlExportDto {
  output_dir: string;
  html_path: string;
  file_name: string;
  byte_len: number;
}

export async function getAiAnalysisConfig(): Promise<AiAnalysisConfigDto> {
  if (!isTauriRuntime()) {
    return getSyntheticAiAnalysisConfig();
  }
  return invoke<AiAnalysisConfigDto>("get_ai_analysis_config");
}

export async function saveAiAnalysisConfig(
  input: SaveAiAnalysisConfigInput,
): Promise<AiAnalysisConfigDto> {
  if (!isTauriRuntime()) {
    return saveSyntheticAiAnalysisConfig(input);
  }
  return invoke<AiAnalysisConfigDto>("save_ai_analysis_config", { input });
}

export async function testAiConnection(
  input?: TestAiConnectionInput,
): Promise<AiConnectionTestDto> {
  if (!isTauriRuntime()) {
    return testSyntheticAiConnection(input);
  }
  return invoke<AiConnectionTestDto>(
    "test_ai_connection",
    input ? { input } : {},
  );
}

export async function prepareAiAnalysisPreview(
  input: PrepareAiAnalysisPreviewInput,
): Promise<AiAnalysisPreviewDto> {
  if (!isTauriRuntime()) {
    return prepareSyntheticAiAnalysisPreview(input);
  }
  return invoke<AiAnalysisPreviewDto>("prepare_ai_analysis_preview", { input });
}

export async function runAiAnalysis(
  input: RunAiAnalysisInput,
): Promise<AiAnalysisResultDto> {
  if (!isTauriRuntime()) {
    return runSyntheticAiAnalysis(input);
  }
  return invoke<AiAnalysisResultDto>("run_ai_analysis", { input });
}

export async function cancelAiAnalysis(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return cancelSyntheticAiAnalysis();
  }
  return invoke<boolean>("cancel_ai_analysis");
}

export async function getAiModelCatalog(): Promise<AiModelCatalogDto> {
  if (!isTauriRuntime()) {
    return getSyntheticAiModelCatalog();
  }
  return invoke<AiModelCatalogDto>("get_ai_model_catalog");
}

export async function refreshAiModelCatalog(
  force = false,
): Promise<AiModelCatalogDto> {
  if (!isTauriRuntime()) {
    return refreshSyntheticAiModelCatalog(force);
  }
  return invoke<AiModelCatalogDto>("refresh_ai_model_catalog", { force });
}

export async function exportAiAnalysisHtml(
  input: ExportAiAnalysisHtmlInput,
): Promise<AiAnalysisHtmlExportDto> {
  if (!isTauriRuntime()) {
    return exportSyntheticAiAnalysisHtml(input);
  }
  return invoke<AiAnalysisHtmlExportDto>("export_ai_analysis_html", { input });
}

export async function saveAiAnalysisHtmlAs(
  input: ExportAiAnalysisHtmlInput,
  suggestedName?: string,
): Promise<AiAnalysisHtmlExportDto | null> {
  if (!isTauriRuntime()) {
    return exportSyntheticAiAnalysisHtml(input, true);
  }
  return invoke<AiAnalysisHtmlExportDto | null>("save_ai_analysis_html_as", {
    suggestedName: suggestedName ?? null,
    input,
  });
}

export async function openAiAnalysisReport(
  htmlPath: string,
  revealOnly = false,
): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await invoke("open_ai_analysis_report", {
    htmlPath,
    revealOnly,
  });
}

export async function syncWindowTheme(input: {
  theme: ThemePreference;
  theme_preset: ThemePreset;
  resolved_dark: boolean;
}): Promise<void> {
  if (!isDesktopHost()) {
    return;
  }
  await invoke("sync_window_theme", { input });
}
