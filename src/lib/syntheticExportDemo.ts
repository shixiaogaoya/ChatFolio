/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的全离线合成导出工作区演示实现。
 * 支持分片 HTML、Markdown 归档与确定性增量游标 JSON 导出。
 * 严格遵循红线：仅使用 `wxid_synthetic_*` 合成账号与样本数据，绝不触碰真实隐私或发起网络请求。
 */
import type {
  AppError,
  ExportableAccountDto,
  ExportMediaOptionsInput,
  ExportProgressDto,
  ExportSessionItemDto,
  HtmlExportReportDto,
  JsonExportReportDto,
  MarkdownExportReportDto,
  RunHtmlExportInput,
  RunJsonExportInput,
  RunMarkdownExportInput,
} from "@/lib/tauri";

const SYNTH_ACCOUNTS: ExportableAccountDto[] = [
  {
    account_id: "wxid_synthetic_demo_01",
    wxid: "wxid_synthetic_demo_01",
    display_name: "演示账号 01（合成样本）",
    has_decrypted_db: true,
    source_available: true,
    is_active: true,
    last_synced_unix: 1_764_320_000,
  },
  {
    account_id: "wxid_synthetic_offline_03",
    wxid: "wxid_synthetic_offline_03",
    display_name: "离线归档账号 03（合成样本）",
    has_decrypted_db: true,
    source_available: false,
    is_active: false,
    last_synced_unix: 1_764_100_000,
  },
  {
    account_id: "wxid_synthetic_demo_02",
    wxid: "wxid_synthetic_demo_02",
    display_name: "演示账号 02（待初始化）",
    has_decrypted_db: false,
    source_available: true,
    is_active: false,
    last_synced_unix: null,
  },
];

const SYNTH_SESSIONS_BY_ACCOUNT: Readonly<
  Record<string, ExportSessionItemDto[]>
> = {
  wxid_synthetic_demo_01: [
    {
      session_id: "wxid_synthetic_alice",
      title: "Alice（合成联系人）",
      is_group: false,
      last_timestamp: 1_764_319_600,
    },
    {
      session_id: "1988000001@chatroom",
      title: "ChatFolio 合成研发群",
      is_group: true,
      last_timestamp: 1_764_318_400,
    },
    {
      session_id: "filehelper",
      title: "文件传输助手",
      is_group: false,
      last_timestamp: 1_764_290_000,
    },
    {
      session_id: "wxid_synthetic_bob",
      title: "Bob（测试样本）",
      is_group: false,
      last_timestamp: 1_764_180_000,
    },
  ],
  wxid_synthetic_offline_03: [
    {
      session_id: "wxid_synthetic_charlie",
      title: "Charlie（离线归档）",
      is_group: false,
      last_timestamp: 1_764_050_000,
    },
    {
      session_id: "1988000002@chatroom",
      title: "离线项目交流群",
      is_group: true,
      last_timestamp: 1_763_900_000,
    },
  ],
};

interface SyntheticMessageMeta {
  timestamp: number;
  local_id: number;
  shard: string;
}

interface SyntheticSessionWatermark {
  last_timestamp: number;
  last_local_id: number;
  last_shard: string;
  exported_count: number;
}

interface SyntheticCursorFileState {
  schema_version: 1;
  generated_at_unix: number;
  global_next_since: number | null;
  accounts: Record<string, Record<string, SyntheticSessionWatermark>>;
}

let syntheticIsExporting = false;
let syntheticCancelRequested = false;

const syntheticCursorStore = new Map<string, SyntheticCursorFileState>();

const exportProgressListeners = new Set<
  (progress: ExportProgressDto) => void
>();

function emitExportProgress(progress: ExportProgressDto): void {
  for (const listener of exportProgressListeners) {
    listener(progress);
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function joinOutputPath(dir: string, fileName: string): string {
  const trimmed = dir.replace(/[\\/]+$/, "");
  const sep = trimmed.includes("\\") || /^[A-Za-z]:/.test(trimmed) ? "\\" : "/";
  return `${trimmed}${sep}${fileName}`;
}

function normalizePathKey(rawPath: string): string {
  return rawPath.trim().replaceAll("/", "\\").toLowerCase();
}

function validateDemoSafePath(
  rawPath: string,
  fieldLabel: string,
  isFilePath: boolean,
): void {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `${fieldLabel}不能为空。`,
      hint: "请选择或填写独立的目标路径。",
    } satisfies AppError;
  }

  if (trimmed.includes("\0")) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `${fieldLabel}包含非法空字符。`,
      hint: "请检查路径输入。",
    } satisfies AppError;
  }

  const normalized = trimmed.replaceAll("/", "\\");
  const isAbs =
    /^[A-Za-z]:\\/.test(normalized) ||
    (normalized.startsWith("\\\\") && normalized.length > 2) ||
    trimmed.startsWith("/");
  if (!isAbs) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `${fieldLabel}必须为绝对路径。`,
      hint: isFilePath
        ? "例如 C:\\ChatFolio\\exports\\json-archive\\cursor.json。"
        : "例如 C:\\ChatFolio\\exports\\html-archive。",
    } satisfies AppError;
  }

  const segments = normalized
    .split("\\")
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);

  if (segments.includes("..")) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `${fieldLabel}路径不能包含上级目录跳转段（..）。`,
      hint: "请使用规范化后的绝对路径。",
    } satisfies AppError;
  }

  if (segments.includes("xwechat_files") || segments.includes("db_storage")) {
    throw {
      code: "REDLINE_FORBIDDEN_PATH",
      message: `红线拦截：${fieldLabel}禁止指向或落入微信源数据目录内。`,
      hint: "请选择与微信源数据及解密 db/ 完全隔离的目录。",
    } satisfies AppError;
  }

  for (let idx = 0; idx + 2 < segments.length; idx += 1) {
    if (segments[idx] === "accounts" && segments[idx + 2] === "db") {
      throw {
        code: "REDLINE_FORBIDDEN_PATH",
        message: `红线拦截：${fieldLabel}禁止落入工作区账号解密库（accounts/<id>/db）目录内。`,
        hint: "请选择工作区 db/ 之外的独立路径。",
      } satisfies AppError;
    }
  }

  if (isFilePath && (trimmed.endsWith("\\") || trimmed.endsWith("/"))) {
    throw {
      code: "INVALID_ARGUMENT",
      message: `${fieldLabel}需指向具体文件（例如 cursor.json），不能以目录分隔符结尾。`,
      hint: "请在路径末尾补充文件名，如 cursor.json。",
    } satisfies AppError;
  }
}

interface PreparedSyntheticRun {
  cleanOutDir: string;
  selectedAccounts: ExportableAccountDto[];
  selectedSessionFilter: Set<string> | null;
}

function prepareSyntheticExportRun(input: {
  account_ids: string[];
  session_ids?: string[] | null;
  output_dir: string;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
}): PreparedSyntheticRun {
  if (syntheticIsExporting) {
    throw {
      code: "EXPORT_BUSY",
      message: "当前已有离线导出任务正在执行，请等待完成或先中止。",
      hint: "同一时刻仅允许执行一个导出任务以保证资产去重表一致性。",
    } satisfies AppError;
  }

  if (!input.account_ids || input.account_ids.length === 0) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "请至少选择一个已完成解密的导出账号。",
      hint: "勾选至少一个已解密账号后重试。",
    } satisfies AppError;
  }

  validateDemoSafePath(input.output_dir, "导出输出目录", false);

  const selectedAccounts = input.account_ids.map((id) => {
    const found = SYNTH_ACCOUNTS.find((a) => a.account_id === id);
    if (!found) {
      throw {
        code: "ACCOUNT_NOT_FOUND",
        message: `未找到账号：${id}`,
        hint: "请刷新可导出账号列表。",
      } satisfies AppError;
    }
    if (!found.has_decrypted_db) {
      throw {
        code: "DECRYPTED_DB_MISSING",
        message: `账号 ${found.account_id} 尚未完成首次解密，无法导出。`,
        hint: "请取消勾选未初始化账号或先前往「引导与账号」完成解密。",
      } satisfies AppError;
    }
    return found;
  });

  if (
    input.start_timestamp != null &&
    input.end_timestamp != null &&
    input.start_timestamp > input.end_timestamp
  ) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "起始时间不能晚于结束时间。",
      hint: "请调整时间区间筛选条件后重新导出。",
    } satisfies AppError;
  }

  const selectedSessionFilter =
    selectedAccounts.length === 1 &&
    input.session_ids &&
    input.session_ids.length > 0
      ? new Set(input.session_ids)
      : null;

  return {
    cleanOutDir: input.output_dir.trim(),
    selectedAccounts,
    selectedSessionFilter,
  };
}

function buildSyntheticSessionMessages(
  session: ExportSessionItemDto,
): SyntheticMessageMeta[] {
  // 构造 12 条确定性消息，末尾两条位于同一秒（同秒不同 local_id）以演示 (timestamp, local_id, shard) 全序
  const baseOffsets = [
    -72_000,
    -54_000,
    -43_200,
    -36_000,
    -28_800,
    -21_600,
    -14_400,
    -7_200,
    -3_600,
    -1_200,
    0,
    0,
  ];
  return baseOffsets.map((offset, idx) => ({
    timestamp: session.last_timestamp + offset,
    local_id: 101 + idx,
    shard: idx % 3 === 2 ? "message_1.db" : "message_0.db",
  }));
}

function isMessageAfterWatermark(
  msg: SyntheticMessageMeta,
  wm: SyntheticSessionWatermark,
): boolean {
  if (msg.timestamp > wm.last_timestamp) {
    return true;
  }
  if (msg.timestamp < wm.last_timestamp) {
    return false;
  }
  if (msg.local_id > wm.last_local_id) {
    return true;
  }
  if (msg.local_id < wm.last_local_id) {
    return false;
  }
  return msg.shard > wm.last_shard;
}

function accumulateSessionMedia(
  media: ExportMediaOptionsInput,
  messageCount: number,
): {
  newAssets: number;
  decoded: number;
  fallback: number;
  missing: number;
} {
  if (messageCount <= 0) {
    return { newAssets: 0, decoded: 0, fallback: 0, missing: 0 };
  }
  const scale = messageCount >= 12 ? 1 : 0.5;
  let newAssets = 0;
  let decoded = 0;
  let fallback = 0;
  let missing = 0;

  if (media.include_avatars) {
    const n = Math.max(1, Math.round(2 * scale));
    newAssets += n;
    decoded += n;
  }
  if (media.include_images) {
    const n = Math.max(1, Math.round(3 * scale));
    newAssets += n;
    decoded += Math.max(1, n - 1);
    fallback += 1;
  }
  if (media.include_emojis) {
    newAssets += 1;
    decoded += 1;
  }
  if (media.include_voices) {
    const n = Math.max(1, Math.round(2 * scale));
    newAssets += n;
    decoded += n;
    missing += 1;
  }

  return { newAssets, decoded, fallback, missing };
}

function buildMediaWarnings(
  cancelled: boolean,
  media: ExportMediaOptionsInput,
  fallbackMedia: number,
  missingMedia: number,
  extraCancelHint?: string,
): string[] {
  const warnings: string[] = [];
  if (cancelled) {
    warnings.push(
      extraCancelHint ??
        "导出任务已应用户请求协作式中止；输出目录可能保留部分已落盘文件，可清理后重新导出。",
    );
    return warnings;
  }
  if (media.include_images && fallbackMedia > 0) {
    warnings.push(
      "演示样本中有部分 WxAM 图片模拟未配置本机 ffmpeg，已自动降级为缩略图并计入降级统计。",
    );
  }
  if (media.include_voices && missingMedia > 0) {
    warnings.push(
      "演示样本中有部分语音在本地 media_*.db 与磁盘均缺失，已按诚实降级策略记录缺失原因（绝不联网下载）。",
    );
  }
  return warnings;
}

function computeDemoDeduplicatedCount(
  media: ExportMediaOptionsInput,
  exportedAssets: number,
): number {
  const anyMediaEnabled =
    media.include_images ||
    media.include_avatars ||
    media.include_emojis ||
    media.include_voices;
  if (!anyMediaEnabled || exportedAssets <= 0) {
    return 0;
  }
  return Math.max(1, Math.floor(exportedAssets * 0.35));
}

export function onSyntheticExportProgress(
  handler: (progress: ExportProgressDto) => void,
): () => void {
  exportProgressListeners.add(handler);
  return () => {
    exportProgressListeners.delete(handler);
  };
}

export function listSyntheticExportableAccounts(): ExportableAccountDto[] {
  return SYNTH_ACCOUNTS.map((item) => ({ ...item }));
}

export function listSyntheticExportAccountSessions(
  accountId: string,
): ExportSessionItemDto[] {
  const trimmed = accountId.trim();
  const account = SYNTH_ACCOUNTS.find((a) => a.account_id === trimmed);
  if (!account) {
    throw {
      code: "ACCOUNT_NOT_FOUND",
      message: `未找到合成演示账号：${trimmed || "<empty>"}`,
      hint: "请刷新账号列表后重试。",
    } satisfies AppError;
  }
  if (!account.has_decrypted_db) {
    throw {
      code: "DECRYPTED_DB_MISSING",
      message: `账号 ${account.account_id} 尚未完成首次解密初始化。`,
      hint: "请先前往「引导与账号」完成首次解密，再加载会话列表。",
    } satisfies AppError;
  }
  const sessions = SYNTH_SESSIONS_BY_ACCOUNT[account.account_id] ?? [];
  return sessions.map((s) => ({ ...s }));
}

export async function runSyntheticHtmlExport(
  input: RunHtmlExportInput,
): Promise<HtmlExportReportDto> {
  const { cleanOutDir, selectedAccounts, selectedSessionFilter } =
    prepareSyntheticExportRun(input);

  const startedAt = Date.now();
  syntheticIsExporting = true;
  syntheticCancelRequested = false;

  try {
    let processedMessages = 0;
    let exportedChunks = 0;
    let exportedAssets = 0;
    let sessionCount = 0;
    let decodedMedia = 0;
    let fallbackMedia = 0;
    let missingMedia = 0;

    for (const acc of selectedAccounts) {
      if (syntheticCancelRequested) {
        break;
      }

      emitExportProgress({
        phase: "preparing",
        account_id: acc.account_id,
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedChunks,
        exported_assets: exportedAssets,
      });
      await sleep(140);

      const rawSessions = SYNTH_SESSIONS_BY_ACCOUNT[acc.account_id] ?? [];
      const targetSessions = selectedSessionFilter
        ? rawSessions.filter((s) => selectedSessionFilter.has(s.session_id))
        : rawSessions;

      for (const session of targetSessions) {
        if (syntheticCancelRequested) {
          break;
        }
        sessionCount += 1;

        const msgScale =
          input.start_timestamp != null || input.end_timestamp != null
            ? 24
            : 48;
        const sessionMedia = accumulateSessionMedia(input.media, msgScale);
        decodedMedia += sessionMedia.decoded;
        fallbackMedia += sessionMedia.fallback;
        missingMedia += sessionMedia.missing;

        processedMessages += msgScale;
        exportedChunks += 2;
        exportedAssets += sessionMedia.newAssets;

        emitExportProgress({
          phase: "exporting_messages",
          account_id: acc.account_id,
          session_title: session.title,
          processed_messages: processedMessages,
          exported_chunks: exportedChunks,
          exported_assets: exportedAssets,
        });
        await sleep(180);
      }
    }

    if (!syntheticCancelRequested) {
      emitExportProgress({
        phase: "writing_manifest",
        account_id:
          selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedChunks,
        exported_assets: exportedAssets,
      });
      await sleep(120);
    }

    const cancelled = syntheticCancelRequested;
    emitExportProgress({
      phase: cancelled ? "cancelled" : "completed",
      account_id:
        selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
      session_title: null,
      processed_messages: processedMessages,
      exported_chunks: exportedChunks,
      exported_assets: exportedAssets,
    });

    const deduplicatedCount = computeDemoDeduplicatedCount(
      input.media,
      exportedAssets,
    );

    return {
      output_dir: cleanOutDir,
      index_html_path: joinOutputPath(cleanOutDir, "index.html"),
      account_count: selectedAccounts.length,
      session_count: sessionCount,
      chunk_count: exportedChunks,
      total_messages: processedMessages,
      assets_written: exportedAssets,
      assets_deduplicated: deduplicatedCount,
      asset_bytes: exportedAssets * 48_640,
      decoded_media: decodedMedia,
      fallback_media: fallbackMedia,
      missing_media: missingMedia,
      cancelled,
      elapsed_ms: Math.max(120, Date.now() - startedAt),
      warnings: buildMediaWarnings(
        cancelled,
        input.media,
        fallbackMedia,
        missingMedia,
        "导出任务已应用户请求协作式中止；输出目录可能保留部分已落盘分片，可清理后重新导出。",
      ),
    };
  } finally {
    syntheticIsExporting = false;
    syntheticCancelRequested = false;
  }
}

export async function runSyntheticMarkdownExport(
  input: RunMarkdownExportInput,
): Promise<MarkdownExportReportDto> {
  const { cleanOutDir, selectedAccounts, selectedSessionFilter } =
    prepareSyntheticExportRun(input);

  const startedAt = Date.now();
  syntheticIsExporting = true;
  syntheticCancelRequested = false;

  try {
    let processedMessages = 0;
    let exportedDocs = 0;
    let exportedAssets = 0;
    let sessionCount = 0;
    let decodedMedia = 0;
    let fallbackMedia = 0;
    let missingMedia = 0;

    for (const acc of selectedAccounts) {
      if (syntheticCancelRequested) {
        break;
      }

      emitExportProgress({
        phase: "preparing",
        account_id: acc.account_id,
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedDocs,
        exported_assets: exportedAssets,
      });
      await sleep(120);

      const rawSessions = SYNTH_SESSIONS_BY_ACCOUNT[acc.account_id] ?? [];
      const targetSessions = selectedSessionFilter
        ? rawSessions.filter((s) => selectedSessionFilter.has(s.session_id))
        : rawSessions;

      for (const session of targetSessions) {
        if (syntheticCancelRequested) {
          break;
        }
        sessionCount += 1;

        const messages = buildSyntheticSessionMessages(session).filter((m) => {
          if (
            input.start_timestamp != null &&
            m.timestamp < input.start_timestamp
          ) {
            return false;
          }
          if (
            input.end_timestamp != null &&
            m.timestamp > input.end_timestamp
          ) {
            return false;
          }
          return true;
        });

        const sessionMedia = accumulateSessionMedia(
          input.media,
          messages.length,
        );
        decodedMedia += sessionMedia.decoded;
        fallbackMedia += sessionMedia.fallback;
        missingMedia += sessionMedia.missing;

        processedMessages += messages.length;
        exportedDocs += 1;
        exportedAssets += sessionMedia.newAssets;

        emitExportProgress({
          phase: "exporting_messages",
          account_id: acc.account_id,
          session_title: session.title,
          processed_messages: processedMessages,
          exported_chunks: exportedDocs,
          exported_assets: exportedAssets,
        });
        await sleep(160);
      }
    }

    if (!syntheticCancelRequested) {
      emitExportProgress({
        phase: "writing_manifest",
        account_id:
          selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedDocs,
        exported_assets: exportedAssets,
      });
      await sleep(110);
    }

    const cancelled = syntheticCancelRequested;
    emitExportProgress({
      phase: cancelled ? "cancelled" : "completed",
      account_id:
        selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
      session_title: null,
      processed_messages: processedMessages,
      exported_chunks: exportedDocs,
      exported_assets: exportedAssets,
    });

    const deduplicatedCount = computeDemoDeduplicatedCount(
      input.media,
      exportedAssets,
    );

    return {
      output_dir: cleanOutDir,
      readme_path: joinOutputPath(cleanOutDir, "README.md"),
      account_count: selectedAccounts.length,
      session_count: sessionCount,
      total_messages: processedMessages,
      assets_written: exportedAssets,
      assets_deduplicated: deduplicatedCount,
      asset_bytes: exportedAssets * 42_240,
      decoded_media: decodedMedia,
      fallback_media: fallbackMedia,
      missing_media: missingMedia,
      cancelled,
      elapsed_ms: Math.max(120, Date.now() - startedAt),
      warnings: buildMediaWarnings(
        cancelled,
        input.media,
        fallbackMedia,
        missingMedia,
        "Markdown 归档导出已协作式中止，未写入完成态 README.md 总览索引。",
      ),
    };
  } finally {
    syntheticIsExporting = false;
    syntheticCancelRequested = false;
  }
}

export async function runSyntheticJsonExport(
  input: RunJsonExportInput,
): Promise<JsonExportReportDto> {
  const { cleanOutDir, selectedAccounts, selectedSessionFilter } =
    prepareSyntheticExportRun(input);

  const cursorPath = input.cursor_path?.trim() || null;
  const cursorOutPath =
    input.cursor_out_path?.trim() || joinOutputPath(cleanOutDir, "cursor.json");

  if (cursorPath) {
    validateDemoSafePath(cursorPath, "输入游标文件路径", true);
  }
  validateDemoSafePath(cursorOutPath, "输出游标文件路径", true);

  let previousCursor: SyntheticCursorFileState | null = null;
  if (cursorPath) {
    const stored = syntheticCursorStore.get(normalizePathKey(cursorPath));
    if (!stored) {
      throw {
        code: "INVALID_ARGUMENT",
        message: `未找到指定的游标文件：${cursorPath}`,
        hint: "纯浏览器演示模式下仅可续导本会话已生成并缓存的 cursor.json；请先执行首轮 JSON 导出，或清空 cursor_path 执行全量/按 since 导出。",
      } satisfies AppError;
    }
    previousCursor = stored;
  }

  const startedAt = Date.now();
  syntheticIsExporting = true;
  syntheticCancelRequested = false;

  try {
    const nextAccounts: Record<
      string,
      Record<string, SyntheticSessionWatermark>
    > = {};
    if (previousCursor) {
      for (const [accId, sessionMap] of Object.entries(
        previousCursor.accounts,
      )) {
        nextAccounts[accId] = {};
        for (const [sid, wm] of Object.entries(sessionMap)) {
          nextAccounts[accId][sid] = { ...wm };
        }
      }
    }

    let processedMessages = 0;
    let skippedByCursor = 0;
    let exportedSessionFiles = 0;
    let exportedAssets = 0;
    let sessionCount = 0;
    let decodedMedia = 0;
    let fallbackMedia = 0;
    let missingMedia = 0;

    for (const acc of selectedAccounts) {
      if (syntheticCancelRequested) {
        break;
      }

      emitExportProgress({
        phase: "preparing",
        account_id: acc.account_id,
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedSessionFiles,
        exported_assets: exportedAssets,
      });
      await sleep(120);

      const rawSessions = SYNTH_SESSIONS_BY_ACCOUNT[acc.account_id] ?? [];
      const targetSessions = selectedSessionFilter
        ? rawSessions.filter((s) => selectedSessionFilter.has(s.session_id))
        : rawSessions;

      if (!nextAccounts[acc.account_id]) {
        nextAccounts[acc.account_id] = {};
      }

      for (const session of targetSessions) {
        if (syntheticCancelRequested) {
          break;
        }
        sessionCount += 1;

        const allMessages = buildSyntheticSessionMessages(session);
        const existingWatermark =
          previousCursor?.accounts[acc.account_id]?.[session.session_id] ??
          null;

        const rangeFiltered = allMessages.filter((msg) => {
          if (
            input.start_timestamp != null &&
            msg.timestamp < input.start_timestamp
          ) {
            return false;
          }
          if (
            input.end_timestamp != null &&
            msg.timestamp > input.end_timestamp
          ) {
            return false;
          }
          return true;
        });

        const deltaMessages: SyntheticMessageMeta[] = [];
        for (const msg of rangeFiltered) {
          if (existingWatermark) {
            if (!isMessageAfterWatermark(msg, existingWatermark)) {
              skippedByCursor += 1;
              continue;
            }
          } else if (
            input.since_timestamp != null &&
            msg.timestamp < input.since_timestamp
          ) {
            skippedByCursor += 1;
            continue;
          }
          deltaMessages.push(msg);
        }

        if (deltaMessages.length > 0) {
          const lastMsg = deltaMessages[deltaMessages.length - 1];
          const prevCount = existingWatermark?.exported_count ?? 0;
          nextAccounts[acc.account_id][session.session_id] = {
            last_timestamp: lastMsg.timestamp,
            last_local_id: lastMsg.local_id,
            last_shard: lastMsg.shard,
            exported_count: prevCount + deltaMessages.length,
          };
        }

        const sessionMedia = accumulateSessionMedia(
          input.media,
          deltaMessages.length,
        );
        decodedMedia += sessionMedia.decoded;
        fallbackMedia += sessionMedia.fallback;
        missingMedia += sessionMedia.missing;

        processedMessages += deltaMessages.length;
        exportedSessionFiles += 1;
        exportedAssets += sessionMedia.newAssets;

        emitExportProgress({
          phase: "exporting_messages",
          account_id: acc.account_id,
          session_title: session.title,
          processed_messages: processedMessages,
          exported_chunks: exportedSessionFiles,
          exported_assets: exportedAssets,
        });
        await sleep(150);
      }
    }

    if (!syntheticCancelRequested) {
      emitExportProgress({
        phase: "writing_manifest",
        account_id:
          selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: exportedSessionFiles,
        exported_assets: exportedAssets,
      });
      await sleep(110);
    }

    const cancelled = syntheticCancelRequested;
    emitExportProgress({
      phase: cancelled ? "cancelled" : "completed",
      account_id:
        selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
      session_title: null,
      processed_messages: processedMessages,
      exported_chunks: exportedSessionFiles,
      exported_assets: exportedAssets,
    });

    let globalNextSince: number | null =
      previousCursor?.global_next_since ?? null;
    for (const sessionMap of Object.values(nextAccounts)) {
      for (const wm of Object.values(sessionMap)) {
        if (globalNextSince === null || wm.last_timestamp > globalNextSince) {
          globalNextSince = wm.last_timestamp;
        }
      }
    }

    if (!cancelled) {
      syntheticCursorStore.set(normalizePathKey(cursorOutPath), {
        schema_version: 1,
        generated_at_unix: Math.floor(Date.now() / 1000),
        global_next_since: globalNextSince,
        accounts: nextAccounts,
      });
    }

    const deduplicatedCount = computeDemoDeduplicatedCount(
      input.media,
      exportedAssets,
    );

    const warnings = buildMediaWarnings(
      cancelled,
      input.media,
      fallbackMedia,
      missingMedia,
      "增量游标 JSON 导出已协作式中止，目标游标文件保持原样未被覆写。",
    );

    if (!cancelled && previousCursor && processedMessages === 0) {
      warnings.push(
        `游标续导对比完成：本次共跳过 ${skippedByCursor} 条历史消息，新增 0 条消息；原有各会话水位与累计计数已完整保留。`,
      );
    }

    return {
      output_dir: cleanOutDir,
      manifest_path: joinOutputPath(cleanOutDir, "manifest.json"),
      cursor_out_path: cursorOutPath,
      account_count: selectedAccounts.length,
      session_count: sessionCount,
      total_messages: processedMessages,
      skipped_by_cursor: skippedByCursor,
      global_next_since: globalNextSince,
      assets_written: exportedAssets,
      assets_deduplicated: deduplicatedCount,
      asset_bytes: exportedAssets * 40_960,
      decoded_media: decodedMedia,
      fallback_media: fallbackMedia,
      missing_media: missingMedia,
      cancelled,
      elapsed_ms: Math.max(120, Date.now() - startedAt),
      warnings,
    };
  } finally {
    syntheticIsExporting = false;
    syntheticCancelRequested = false;
  }
}

export function cancelSyntheticExport(): boolean {
  if (!syntheticIsExporting) {
    return false;
  }
  syntheticCancelRequested = true;
  return true;
}
