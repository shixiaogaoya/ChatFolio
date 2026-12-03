/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的全离线合成增量同步与媒体缓存演示实现。
 * 严格遵循红线：仅使用 `wxid_synthetic_*` 合成账号与样本数据，绝不触碰真实隐私或发起网络请求。
 */
import {
  getSyntheticFtsStatus,
  syncSyntheticFtsIndex,
} from "@/lib/syntheticSearchDemo";
import { appendSyntheticLiveMessage } from "@/lib/syntheticViewerDemo";
import type {
  AppError,
  CleanMediaCacheInput,
  DecryptEntryDto,
  FtsSyncSummaryDto,
  IncrementalSyncReportDto,
  LiveSyncStateKind,
  LiveSyncStatusDto,
  LiveSyncUpdatedEventDto,
  MediaCacheCleanReportDto,
  MediaCacheStatsDto,
  RunIncrementalSyncInput,
  SyncDbDiffItemDto,
  SyncOverviewDto,
  SyncProgressDto,
} from "@/lib/tauri";

const SYNTH_ACCOUNT_ID = "wxid_synthetic_demo_01";
const SYNTH_DB_STORAGE_DIR =
  "C:\\ChatFolio\\demo-source\\wxid_synthetic_demo_01\\db_storage";

interface SyntheticMediaFileItem {
  id: string;
  category: "image" | "audio" | "temp" | "other";
  bytes: number;
  modifiedUnix: number;
}

const INITIAL_CHANGED_DBS: SyncDbDiffItemDto[] = [
  {
    relative_path: "message/message_0.db",
    reason: "db_and_wal_modified",
    source_db_bytes: 18_874_368,
    source_wal_bytes: 1_441_792,
  },
  {
    relative_path: "session.db",
    reason: "wal_modified",
    source_db_bytes: 2_621_440,
    source_wal_bytes: 327_680,
  },
];

const INITIAL_MEDIA_FILES: SyntheticMediaFileItem[] = [
  { id: "img-01", category: "image", bytes: 1_420_000, modifiedUnix: 1_764_318_000 },
  { id: "img-02", category: "image", bytes: 980_480, modifiedUnix: 1_764_250_000 },
  { id: "img-03", category: "image", bytes: 1_180_000, modifiedUnix: 1_763_100_000 },
  { id: "img-04", category: "image", bytes: 1_240_000, modifiedUnix: 1_761_800_000 },
  { id: "aud-01", category: "audio", bytes: 245_760, modifiedUnix: 1_764_319_000 },
  { id: "aud-02", category: "audio", bytes: 184_320, modifiedUnix: 1_763_600_000 },
  { id: "aud-03", category: "audio", bytes: 182_272, modifiedUnix: 1_761_900_000 },
  { id: "tmp-01", category: "temp", bytes: 65_536, modifiedUnix: 1_764_319_500 },
  { id: "tmp-02", category: "temp", bytes: 77_824, modifiedUnix: 1_762_500_000 },
  { id: "oth-01", category: "other", bytes: 40_960, modifiedUnix: 1_763_200_000 },
];

let syntheticLastSyncedUnix: number | null = 1_764_320_000;
let syntheticChangedDbs: SyncDbDiffItemDto[] = INITIAL_CHANGED_DBS.map((item) => ({
  ...item,
}));
let syntheticMediaFiles: SyntheticMediaFileItem[] = INITIAL_MEDIA_FILES.map(
  (item) => ({ ...item }),
);
let syntheticIsSyncing = false;

const syncProgressListeners = new Set<(progress: SyncProgressDto) => void>();

function resolveDemoAccountId(accountId?: string | null): string {
  const trimmed = accountId?.trim();
  return trimmed || SYNTH_ACCOUNT_ID;
}

function buildMediaCacheStats(accountId: string): MediaCacheStatsDto {
  if (accountId !== SYNTH_ACCOUNT_ID) {
    return {
      account_id: accountId,
      total_files: 0,
      total_bytes: 0,
      image_files: 0,
      image_bytes: 0,
      audio_files: 0,
      audio_bytes: 0,
      other_files: 0,
      other_bytes: 0,
      oldest_modified_unix: null,
      newest_modified_unix: null,
    };
  }

  let imageFiles = 0;
  let imageBytes = 0;
  let audioFiles = 0;
  let audioBytes = 0;
  let otherFiles = 0;
  let otherBytes = 0;
  let oldest: number | null = null;
  let newest: number | null = null;

  for (const item of syntheticMediaFiles) {
    if (item.category === "image") {
      imageFiles += 1;
      imageBytes += item.bytes;
    } else if (item.category === "audio") {
      audioFiles += 1;
      audioBytes += item.bytes;
    } else {
      otherFiles += 1;
      otherBytes += item.bytes;
    }
    oldest = oldest === null ? item.modifiedUnix : Math.min(oldest, item.modifiedUnix);
    newest = newest === null ? item.modifiedUnix : Math.max(newest, item.modifiedUnix);
  }

  return {
    account_id: accountId,
    total_files: imageFiles + audioFiles + otherFiles,
    total_bytes: imageBytes + audioBytes + otherBytes,
    image_files: imageFiles,
    image_bytes: imageBytes,
    audio_files: audioFiles,
    audio_bytes: audioBytes,
    other_files: otherFiles,
    other_bytes: otherBytes,
    oldest_modified_unix: oldest,
    newest_modified_unix: newest,
  };
}

function emitSyncProgress(progress: SyncProgressDto): void {
  for (const listener of syncProgressListeners) {
    listener(progress);
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

export function onSyntheticSyncProgress(
  handler: (progress: SyncProgressDto) => void,
): () => void {
  syncProgressListeners.add(handler);
  return () => {
    syncProgressListeners.delete(handler);
  };
}

export function getSyntheticSyncOverview(
  accountId?: string | null,
): SyncOverviewDto {
  const resolvedAccountId = resolveDemoAccountId(accountId);
  const ftsStatus = getSyntheticFtsStatus(resolvedAccountId);
  const mediaCache = buildMediaCacheStats(resolvedAccountId);

  if (resolvedAccountId !== SYNTH_ACCOUNT_ID) {
    return {
      account_id: resolvedAccountId,
      wxid: resolvedAccountId,
      source_kind: "auto_config",
      db_storage_dir: `C:\\ChatFolio\\demo-source\\${resolvedAccountId}\\db_storage`,
      source_available: true,
      has_decrypted_db: false,
      last_synced_unix: null,
      diff_preview: null,
      fts_status: ftsStatus,
      media_cache: mediaCache,
    };
  }

  const totalSourceDbs = 4;
  const changedCopy = syntheticChangedDbs.map((item) => ({ ...item }));
  const pendingWalDbs = changedCopy.filter(
    (item) => item.source_wal_bytes > 0,
  ).length;

  return {
    account_id: SYNTH_ACCOUNT_ID,
    wxid: SYNTH_ACCOUNT_ID,
    source_kind: "auto_default",
    db_storage_dir: SYNTH_DB_STORAGE_DIR,
    source_available: true,
    has_decrypted_db: true,
    last_synced_unix: syntheticLastSyncedUnix,
    diff_preview: {
      total_source_dbs: totalSourceDbs,
      unchanged_dbs: Math.max(0, totalSourceDbs - changedCopy.length),
      changed_dbs: changedCopy,
      pending_wal_dbs: pendingWalDbs,
      manifest_exists: true,
      last_synced_unix: syntheticLastSyncedUnix,
    },
    fts_status: ftsStatus,
    media_cache: mediaCache,
  };
}

export async function runSyntheticIncrementalSync(
  input: RunIncrementalSyncInput = {},
): Promise<IncrementalSyncReportDto> {
  const accountId = resolveDemoAccountId(input.account_id);
  if (accountId !== SYNTH_ACCOUNT_ID) {
    throw {
      code: "DECRYPTED_DB_MISSING",
      message: `演示账号 ${accountId} 尚未完成初始化与首次解密。`,
      hint: "当前纯浏览器演示环境仅预置了 wxid_synthetic_demo_01 的合成同步样本。",
    } satisfies AppError;
  }

  if (syntheticIsSyncing) {
    throw {
      code: "ACCOUNT_BUSY",
      message: "当前账号正在执行增量同步，请等待本次任务完成。",
      hint: "同一账号同一时刻仅允许一个增量同步任务。",
    } satisfies AppError;
  }

  syntheticIsSyncing = true;
  try {
    emitSyncProgress({
      account_id: accountId,
      stage: "verifying_vault",
      message: "正在校验工作目录隔离边界与 DPAPI 保险库...",
    });
    await sleep(160);

    const forceFull = Boolean(input.force_full_decrypt);
    emitSyncProgress({
      account_id: accountId,
      stage: "decrypting_dbs",
      message: forceFull
        ? "正在全量重解数据库并合并运行期 -wal 帧..."
        : "正在增量解密变更数据库并合并运行期 -wal 帧...",
    });
    await sleep(220);

    const changedPaths = new Set(
      syntheticChangedDbs.map((item) => item.relative_path),
    );

    const allKnownDbs: { path: string; pages: number; walFrames: number }[] = [
      { path: "session.db", pages: 640, walFrames: 24 },
      { path: "contact.db", pages: 412, walFrames: 0 },
      { path: "message/message_0.db", pages: 4608, walFrames: 118 },
      { path: "media/media_0.db", pages: 920, walFrames: 0 },
    ];

    const entries: DecryptEntryDto[] = allKnownDbs.map((db) => {
      const shouldDecrypt = forceFull || changedPaths.has(db.path);
      return {
        relative_path: db.path,
        skipped: !shouldDecrypt,
        page_count: db.pages,
        wal_frames_applied: shouldDecrypt ? db.walFrames : 0,
      };
    });

    const decrypted = entries.filter((item) => !item.skipped).length;
    const skipped = entries.filter((item) => item.skipped).length;
    const walDbsMerged = entries.filter(
      (item) => !item.skipped && item.wal_frames_applied > 0,
    ).length;
    const walFramesApplied = entries.reduce(
      (sum, item) => sum + item.wal_frames_applied,
      0,
    );

    let ftsReport: FtsSyncSummaryDto | null = null;
    if (input.update_fts || input.rebuild_fts) {
      emitSyncProgress({
        account_id: accountId,
        stage: "updating_fts",
        message: input.rebuild_fts
          ? "正在原子全量重建全文索引 fts.db..."
          : "正在联动增量更新全文索引 fts.db...",
      });
      ftsReport = await syncSyntheticFtsIndex({
        account_id: accountId,
        rebuild: Boolean(input.rebuild_fts),
      });
    }

    const nowUnix = Math.floor(Date.now() / 1000);
    syntheticLastSyncedUnix = nowUnix;
    syntheticChangedDbs = [];

    emitSyncProgress({
      account_id: accountId,
      stage: "completed",
      message: "增量同步与索引联动已完成。",
    });

    return {
      account_id: accountId,
      source_available: true,
      last_synced_unix: nowUnix,
      total_found: entries.length,
      decrypted,
      skipped,
      wal_dbs_merged: walDbsMerged,
      wal_frames_applied: walFramesApplied,
      entries,
      fts_report: ftsReport,
      media_cache: buildMediaCacheStats(accountId),
    };
  } finally {
    syntheticIsSyncing = false;
  }
}

export function getSyntheticMediaCacheStats(
  accountId?: string | null,
): MediaCacheStatsDto {
  return buildMediaCacheStats(resolveDemoAccountId(accountId));
}

export function cleanSyntheticMediaCache(
  input: CleanMediaCacheInput,
): MediaCacheCleanReportDto {
  const accountId = resolveDemoAccountId(input.account_id);
  if (accountId !== SYNTH_ACCOUNT_ID) {
    return {
      deleted_files: 0,
      freed_bytes: 0,
      skipped_files: 0,
      remaining_files: 0,
      remaining_bytes: 0,
    };
  }

  const nowUnix = Math.floor(Date.now() / 1000);
  const thresholdUnix =
    input.older_than_days && input.older_than_days > 0
      ? nowUnix - input.older_than_days * 86_400
      : null;

  const matchesScope = (item: SyntheticMediaFileItem): boolean => {
    switch (input.scope) {
      case "all":
        return true;
      case "images_only":
        return item.category === "image";
      case "audio_only":
        return item.category === "audio";
      case "temp_files_only":
        return item.category === "temp";
    }
  };

  const toDelete: SyntheticMediaFileItem[] = [];
  const toKeep: SyntheticMediaFileItem[] = [];

  for (const item of syntheticMediaFiles) {
    const scopeMatched = matchesScope(item);
    const ageMatched =
      thresholdUnix === null ? true : item.modifiedUnix < thresholdUnix;
    if (scopeMatched && ageMatched) {
      toDelete.push(item);
    } else {
      toKeep.push(item);
    }
  }

  const freedBytes = toDelete.reduce((sum, item) => sum + item.bytes, 0);
  const remainingBytes = toKeep.reduce((sum, item) => sum + item.bytes, 0);

  if (!input.dry_run) {
    syntheticMediaFiles = toKeep;
  }

  return {
    deleted_files: toDelete.length,
    freed_bytes: freedBytes,
    skipped_files: 0,
    remaining_files: toKeep.length,
    remaining_bytes: remainingBytes,
  };
}

// ---------------------------------------------------------------------------
// add-live-sync 纯浏览器合成实时同步演示状态机与事件总线
// ---------------------------------------------------------------------------

let syntheticLiveSyncEnabled = true;
let syntheticLiveSyncBusy = false;
let syntheticLiveLastChangeDetectedUnix: number | null = 1_764_320_000;
let syntheticLiveLastFastPatchedCount = 2;
let syntheticLiveLastFullDecryptedCount = 0;
let syntheticLiveFtsPending = false;
let syntheticFtsFlushTimer: ReturnType<typeof setTimeout> | null = null;

const liveStatusListeners = new Set<(status: LiveSyncStatusDto) => void>();
const liveUpdatedListeners = new Set<(event: LiveSyncUpdatedEventDto) => void>();

export function getSyntheticLiveSyncEnabled(): boolean {
  return syntheticLiveSyncEnabled;
}

export function getSyntheticLiveSyncStatus(
  accountId?: string | null,
): LiveSyncStatusDto {
  const resolvedAccountId = resolveDemoAccountId(accountId);
  if (resolvedAccountId !== SYNTH_ACCOUNT_ID) {
    return {
      enabled: syntheticLiveSyncEnabled,
      account_id: resolvedAccountId,
      state: "unsupported_source",
      status_message:
        "演示账号尚未完成初始化与保险库绑定，暂不支持实时监听。",
      last_synced_unix: null,
      last_change_detected_unix: null,
      last_fast_patched_count: 0,
      last_full_decrypted_count: 0,
      missing_key_dbs: [],
      fts_pending: false,
      last_error_code: null,
      last_error_message: null,
    };
  }

  let state: LiveSyncStateKind;
  let statusMessage: string;
  if (syntheticLiveSyncBusy || syntheticIsSyncing) {
    state = "syncing";
    statusMessage = "正在增量解密并合并运行期 -wal 帧...";
  } else if (!syntheticLiveSyncEnabled) {
    state = "paused";
    statusMessage = "实时同步已暂停，恢复监听后将自动续接本地增量检测。";
  } else {
    state = "watching";
    statusMessage = syntheticLiveFtsPending
      ? "实时监听中（后台静默窗口后将自动追平全文索引）"
      : "正在只读监听合成微信目录变化";
  }

  return {
    enabled: syntheticLiveSyncEnabled,
    account_id: SYNTH_ACCOUNT_ID,
    state,
    status_message: statusMessage,
    last_synced_unix: syntheticLastSyncedUnix,
    last_change_detected_unix: syntheticLiveLastChangeDetectedUnix,
    last_fast_patched_count: syntheticLiveLastFastPatchedCount,
    last_full_decrypted_count: syntheticLiveLastFullDecryptedCount,
    missing_key_dbs: [],
    fts_pending: syntheticLiveFtsPending,
    last_error_code: null,
    last_error_message: null,
  };
}

function emitLiveStatus(accountId?: string | null): LiveSyncStatusDto {
  const snapshot = getSyntheticLiveSyncStatus(accountId);
  for (const listener of liveStatusListeners) {
    listener(snapshot);
  }
  return snapshot;
}

function emitLiveUpdated(event: LiveSyncUpdatedEventDto): void {
  for (const listener of liveUpdatedListeners) {
    listener(event);
  }
}

function scheduleSyntheticFtsFlush(accountId: string): void {
  if (syntheticFtsFlushTimer !== null) {
    clearTimeout(syntheticFtsFlushTimer);
  }
  syntheticFtsFlushTimer = setTimeout(() => {
    syntheticFtsFlushTimer = null;
    if (!syntheticLiveSyncEnabled) {
      return;
    }
    syntheticLiveFtsPending = false;
    emitLiveStatus(accountId);
  }, 2200);
}

export function onSyntheticLiveStatus(
  handler: (status: LiveSyncStatusDto) => void,
): () => void {
  liveStatusListeners.add(handler);
  return () => {
    liveStatusListeners.delete(handler);
  };
}

export function onSyntheticLiveUpdated(
  handler: (event: LiveSyncUpdatedEventDto) => void,
): () => void {
  liveUpdatedListeners.add(handler);
  return () => {
    liveUpdatedListeners.delete(handler);
  };
}

export async function setSyntheticLiveSyncEnabled(
  enabled: boolean,
  accountId?: string | null,
): Promise<LiveSyncStatusDto> {
  syntheticLiveSyncEnabled = enabled;
  if (!enabled) {
    if (syntheticFtsFlushTimer !== null) {
      clearTimeout(syntheticFtsFlushTimer);
      syntheticFtsFlushTimer = null;
    }
    syntheticLiveFtsPending = false;
  }
  return emitLiveStatus(accountId);
}

export async function triggerSyntheticLiveSyncNow(
  accountId?: string | null,
): Promise<LiveSyncStatusDto> {
  const resolvedAccountId = resolveDemoAccountId(accountId);
  if (resolvedAccountId !== SYNTH_ACCOUNT_ID) {
    return emitLiveStatus(resolvedAccountId);
  }
  if (syntheticIsSyncing || syntheticLiveSyncBusy) {
    throw {
      code: "ACCOUNT_BUSY",
      message: "当前账号正在执行同步任务，请稍后重试。",
      hint: "实时同步已让步并合并排队，请等待当前操作结束。",
    } satisfies AppError;
  }

  syntheticLiveSyncBusy = true;
  emitLiveStatus(resolvedAccountId);

  try {
    await sleep(160);
    const nowUnix = Math.floor(Date.now() / 1000);
    const changedPaths =
      syntheticChangedDbs.length > 0
        ? syntheticChangedDbs.map((item) => item.relative_path)
        : ["session.db", "message/message_1.db"];
    const fastPatchedCount = Math.max(1, changedPaths.length);

    syntheticLastSyncedUnix = nowUnix;
    syntheticLiveLastChangeDetectedUnix = nowUnix;
    syntheticLiveLastFastPatchedCount = fastPatchedCount;
    syntheticLiveLastFullDecryptedCount = 0;
    syntheticChangedDbs = [];
    syntheticLiveFtsPending = true;
    syntheticLiveSyncBusy = false;

    const updatedEvent: LiveSyncUpdatedEventDto = {
      account_id: SYNTH_ACCOUNT_ID,
      synced_at_unix: nowUnix,
      changed_dbs: changedPaths,
      fast_patched_count: fastPatchedCount,
      full_decrypted_count: 0,
      wal_frames_applied: 2,
      contact_changed: false,
      session_changed: true,
      message_changed: true,
      missing_key_dbs: [],
      fts_scheduled: true,
    };

    emitLiveUpdated(updatedEvent);
    const status = emitLiveStatus(resolvedAccountId);
    scheduleSyntheticFtsFlush(resolvedAccountId);
    return status;
  } finally {
    syntheticLiveSyncBusy = false;
  }
}

export async function simulateSyntheticLiveMessage(
  sessionId?: string | null,
): Promise<LiveSyncUpdatedEventDto> {
  if (!syntheticLiveSyncEnabled) {
    throw {
      code: "LIVE_SYNC_PAUSED",
      message: "实时同步当前已暂停，请先恢复监听后再模拟收到新消息。",
      hint: "点击右上角或同步管理总控卡中的「恢复」开关即可继续演示。",
    } satisfies AppError;
  }
  if (syntheticIsSyncing || syntheticLiveSyncBusy) {
    throw {
      code: "ACCOUNT_BUSY",
      message: "正在处理上一次合成同步事件，请稍后再试。",
      hint: "单飞合并保护已激活。",
    } satisfies AppError;
  }

  syntheticLiveSyncBusy = true;
  emitLiveStatus(SYNTH_ACCOUNT_ID);

  try {
    await sleep(100);
    const appended = appendSyntheticLiveMessage(sessionId);
    const nowUnix = Math.max(
      Math.floor(Date.now() / 1000),
      appended.message.timestamp,
    );

    syntheticLastSyncedUnix = nowUnix;
    syntheticLiveLastChangeDetectedUnix = nowUnix;
    syntheticLiveLastFastPatchedCount = 2;
    syntheticLiveLastFullDecryptedCount = 0;
    syntheticLiveFtsPending = true;
    syntheticLiveSyncBusy = false;

    const event: LiveSyncUpdatedEventDto = {
      account_id: SYNTH_ACCOUNT_ID,
      synced_at_unix: nowUnix,
      changed_dbs: ["session.db", `message/${appended.message.shard}`],
      fast_patched_count: 2,
      full_decrypted_count: 0,
      wal_frames_applied: 3,
      contact_changed: false,
      session_changed: true,
      message_changed: true,
      missing_key_dbs: [],
      fts_scheduled: true,
    };

    emitLiveUpdated(event);
    emitLiveStatus(SYNTH_ACCOUNT_ID);
    scheduleSyntheticFtsFlush(SYNTH_ACCOUNT_ID);
    return event;
  } finally {
    syntheticLiveSyncBusy = false;
  }
}
