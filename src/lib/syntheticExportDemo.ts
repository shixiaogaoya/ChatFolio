/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的全离线合成导出工作区演示实现。
 * 支持分片 HTML、Markdown 归档与确定性增量游标 JSON 导出。
 * 严格遵循红线：仅使用 `wxid_synthetic_*` 合成账号与样本数据，绝不触碰真实隐私或发起网络请求。
 */
import type {
  AiCorpusExportReportDto,
  AiCorpusPreviewDto,
  AiCorpusTurn,
  AiCorpusWindow,
  AppError,
  ExportableAccountDto,
  ExportMediaOptionsInput,
  ExportProgressDto,
  ExportSessionItemDto,
  HtmlExportReportDto,
  JsonExportReportDto,
  MarkdownExportReportDto,
  OfficeExportReportDto,
  PreviewAiCorpusInput,
  PrivacyRedactionConfig,
  PrivacyRedactionStats,
  RunAiCorpusExportInput,
  RunHtmlExportInput,
  RunJsonExportInput,
  RunMarkdownExportInput,
  RunOfficeExportInput,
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
      is_folded: false,
      session_kind: "normal",
    },
    {
      session_id: "1988000001@chatroom",
      title: "ChatFolio 合成研发群",
      is_group: true,
      last_timestamp: 1_764_318_400,
      is_folded: false,
      session_kind: "group",
    },
    {
      session_id: "filehelper",
      title: "文件传输助手",
      is_group: false,
      last_timestamp: 1_764_290_000,
      is_folded: false,
      session_kind: "system",
    },
    {
      session_id: "1988000099@chatroom",
      title: "校园外卖福利群（折叠推广）",
      is_group: true,
      last_timestamp: 1_764_250_000,
      is_folded: true,
      session_kind: "folded_group",
    },
    {
      session_id: "gh_synthetic_promo",
      title: "精选资讯服务号（合成）",
      is_group: false,
      last_timestamp: 1_764_220_000,
      is_folded: false,
      session_kind: "service_account",
    },
    {
      session_id: "wxid_synthetic_bob",
      title: "Bob（测试样本）",
      is_group: false,
      last_timestamp: 1_764_180_000,
      is_folded: false,
      session_kind: "normal",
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
  if (media.include_videos) {
    const skippedByBudget =
      media.max_single_file_bytes !== null &&
      media.max_single_file_bytes < 5 * 1024 * 1024;
    if (!skippedByBudget) {
      newAssets += 1;
      decoded += 1;
    }
  }
  if (media.include_files) {
    const skippedByBudget =
      media.max_single_file_bytes !== null &&
      media.max_single_file_bytes < 512 * 1024;
    if (!skippedByBudget) {
      newAssets += 1;
      decoded += 1;
    }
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
  if (
    media.include_videos &&
    media.max_single_file_bytes !== null &&
    media.max_single_file_bytes < 5 * 1024 * 1024
  ) {
    warnings.push(
      "演示样本中有视频原文件超出单文件体积上限，已按预算规则跳过写入并保留缩略图说明。",
    );
  }
  if (
    media.max_total_media_bytes !== null &&
    media.max_total_media_bytes < 2 * 1024 * 1024
  ) {
    warnings.push(
      "当前总媒体体积预算较小，演示模式提示超出预算的后续资产将在真实导出时跳过写入。",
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
    media.include_voices ||
    media.include_videos ||
    media.include_files;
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

export async function runSyntheticOfficeExport(
  input: RunOfficeExportInput,
): Promise<OfficeExportReportDto> {
  const { cleanOutDir, selectedAccounts, selectedSessionFilter } =
    prepareSyntheticExportRun(input);

  const startedAt = Date.now();
  syntheticIsExporting = true;
  syntheticCancelRequested = false;

  try {
    let processedMessages = 0;
    let sessionCount = 0;
    let filesWritten = 0;
    let contactCount = 0;

    for (const acc of selectedAccounts) {
      if (syntheticCancelRequested) {
        break;
      }
      emitExportProgress({
        phase: "preparing",
        account_id: acc.account_id,
        session_title: null,
        processed_messages: processedMessages,
        exported_chunks: filesWritten,
        exported_assets: 0,
      });
      await sleep(100);

      if (input.format === "contacts") {
        contactCount += 12;
        filesWritten += 2;
        continue;
      }

      const rawSessions = SYNTH_SESSIONS_BY_ACCOUNT[acc.account_id] ?? [];
      const targetSessions = selectedSessionFilter
        ? rawSessions.filter((s) => selectedSessionFilter.has(s.session_id))
        : rawSessions;

      for (const session of targetSessions) {
        if (syntheticCancelRequested) {
          break;
        }
        sessionCount += 1;
        filesWritten += 1;
        const msgCount = buildSyntheticSessionMessages(session).length;
        processedMessages += msgCount;
        emitExportProgress({
          phase: "exporting_sessions",
          account_id: acc.account_id,
          session_title: session.title,
          processed_messages: processedMessages,
          exported_chunks: filesWritten,
          exported_assets: 0,
        });
        await sleep(80);
      }
    }

    const cancelled = syntheticCancelRequested;
    if (!cancelled) {
      filesWritten += input.format === "contacts" ? 2 : 1;
    }
    emitExportProgress({
      phase: cancelled ? "cancelled" : "completed",
      account_id:
        selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
      session_title: null,
      processed_messages: processedMessages,
      exported_chunks: filesWritten,
      exported_assets: 0,
    });

    const indexFilename =
      input.format === "csv"
        ? "index.csv"
        : input.format === "xlsx"
          ? "index.xlsx"
          : input.format === "contacts"
            ? "contacts.xlsx"
            : "README.txt";

    return {
      format: input.format,
      output_dir: cleanOutDir,
      index_path: joinOutputPath(cleanOutDir, indexFilename),
      account_count: selectedAccounts.length,
      session_count: sessionCount,
      contact_count: contactCount,
      total_messages: processedMessages,
      files_written: filesWritten,
      assets_written: 0,
      assets_deduplicated: 0,
      asset_bytes: 0,
      decoded_media: 0,
      fallback_media: 0,
      missing_media: 0,
      cancelled,
      elapsed_ms: Math.max(120, Date.now() - startedAt),
      warnings: cancelled
        ? ["离线办公导出已协作式中止。"]
        : ["浏览器预览模式：仅基于 wxid_synthetic_* 合成样本生成预览统计，真实落盘需在 Tauri 桌面端执行。"],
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

function estimateSyntheticTokens(text: string): number {
  let ascii = 0;
  let nonAscii = 0;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (code <= 0x7f) {
      ascii += 1;
    } else {
      nonAscii += 1;
    }
  }
  return Math.ceil(ascii / 4) + Math.ceil((nonAscii * 3) / 2);
}

function redactSyntheticText(
  raw: string,
  cfg: PrivacyRedactionConfig,
  stats: PrivacyRedactionStats,
  speakerAlias: string | null,
): string {
  let out = raw;
  if (cfg.redact_emails) {
    out = out.replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, () => {
      stats.emails_redacted += 1;
      return "[邮箱]";
    });
  }
  if (cfg.redact_urls) {
    out = out.replace(/https?:\/\/[^\s<>"'`]+/gi, () => {
      stats.urls_redacted += 1;
      return "[链接]";
    });
  }
  if (cfg.redact_wxids) {
    out = out.replace(/\bwxid_[A-Za-z0-9_-]{3,}\b/gi, () => {
      stats.wxids_redacted += 1;
      return "[微信号]";
    });
  }
  if (cfg.redact_id_cards) {
    out = out.replace(/\b[1-9]\d{16}[\dXx]\b/g, () => {
      stats.id_cards_redacted += 1;
      return "[身份证号]";
    });
  }
  if (cfg.redact_bank_cards) {
    out = out.replace(/\b\d{16,19}\b/g, () => {
      stats.bank_cards_redacted += 1;
      return "[银行卡/账号]";
    });
  }
  if (cfg.redact_phones) {
    out = out.replace(/(?<!\d)1[3-9]\d{9}(?!\d)/g, () => {
      stats.phones_redacted += 1;
      return "[手机号]";
    });
  }
  for (const kw of cfg.custom_keywords) {
    const trimmed = kw.trim();
    if (!trimmed) {
      continue;
    }
    const parts = out.split(trimmed);
    if (parts.length > 1) {
      stats.custom_keywords_redacted += parts.length - 1;
      out = parts.join("[已脱敏]");
    }
  }
  if (cfg.anonymize_names && speakerAlias && out.includes(speakerAlias)) {
    const parts = out.split(speakerAlias);
    stats.names_anonymized += parts.length - 1;
    out = parts.join("参与者A");
  }
  return out;
}

function buildSyntheticAiCorpusData(input: {
  account_ids: string[];
  session_ids?: string[] | null;
  start_timestamp?: number | null;
  end_timestamp?: number | null;
  options: PreviewAiCorpusInput["options"];
  selectedAccounts: ExportableAccountDto[];
  selectedSessionFilter: Set<string> | null;
}): {
  windows: AiCorpusWindow[];
  totalTurns: number;
  totalSourceMessages: number;
  filteredNoiseCount: number;
  filteredSessionsCount: number;
  mergedBurstCount: number;
  estimatedTokens: number;
  estimatedChars: number;
  redactionStats: PrivacyRedactionStats;
  sessionCount: number;
} {
  const redactionStats: PrivacyRedactionStats = {
    phones_redacted: 0,
    emails_redacted: 0,
    id_cards_redacted: 0,
    bank_cards_redacted: 0,
    wxids_redacted: 0,
    urls_redacted: 0,
    names_anonymized: 0,
    custom_keywords_redacted: 0,
  };
  const syntheticPhone = ["138", "0000", "0101"].join("");
  const windows: AiCorpusWindow[] = [];
  let totalTurns = 0;
  let totalSourceMessages = 0;
  let filteredNoiseCount = 0;
  let mergedBurstCount = 0;
  let estimatedTokens = 0;
  let estimatedChars = 0;
  let sessionCount = 0;
  let filteredSessionsCount = 0;
  const autoFilterSessions =
    (input.options.filter_non_chat_sessions ?? true) && !input.selectedSessionFilter;

  const isNonChatSynthetic = (sess: ExportSessionItemDto): boolean =>
    Boolean(sess.is_folded) ||
    sess.session_kind === "folded_group" ||
    sess.session_kind === "service_account" ||
    sess.session_kind === "subscription_account" ||
    sess.session_kind === "system" ||
    sess.session_id === "filehelper" ||
    sess.session_id.startsWith("gh_");

  for (const acc of input.selectedAccounts) {
    const rawSessions = SYNTH_SESSIONS_BY_ACCOUNT[acc.account_id] ?? [];
    const targetSessions = input.selectedSessionFilter
      ? rawSessions.filter((s) => input.selectedSessionFilter?.has(s.session_id))
      : rawSessions;

    for (const session of targetSessions) {
      if (autoFilterSessions && isNonChatSynthetic(session)) {
        filteredSessionsCount += 1;
        continue;
      }
      sessionCount += 1;
      const baseTs = session.last_timestamp;
      if (
        (input.start_timestamp != null && baseTs < input.start_timestamp) ||
        (input.end_timestamp != null && baseTs > input.end_timestamp)
      ) {
        continue;
      }

      totalSourceMessages += 5;
      if (input.options.filter_system_noise) {
        filteredNoiseCount += 1;
      }
      if (input.options.filter_media_only) {
        filteredNoiseCount += 1;
      }
      if (input.options.burst_merge_secs > 0) {
        mergedBurstCount += 1;
      }

      const rawTurns: { role: string; label: string; text: string; offset: number; merged: number }[] = [
        {
          role: "user",
          label: input.options.redaction.anonymize_names ? "参与者A" : session.title,
          text: `${session.title}：明天上午同步方案文档 https://example.invalid/notes ，备用微信号 wxid_synthetic_partner_01 。`,
          offset: -900,
          merged: input.options.burst_merge_secs > 0 ? 2 : 1,
        },
        {
          role: "assistant",
          label: "我",
          text: `收到，我的联系邮箱是 demo-sample@example.invalid ，手机号 ${syntheticPhone} 。`,
          offset: -120,
          merged: 1,
        },
      ];

      const turns: AiCorpusTurn[] = rawTurns.map((t) => {
        if (input.options.redaction.anonymize_names && t.role === "user") {
          redactionStats.names_anonymized += 1;
        }
        const content = redactSyntheticText(
          t.text,
          input.options.redaction,
          redactionStats,
          t.role === "user" ? session.title : null,
        );
        estimatedChars += content.length;
        return {
          role: t.role,
          speaker_label: t.label,
          content,
          start_timestamp: baseTs + t.offset,
          end_timestamp: baseTs + t.offset,
          merged_count: t.merged,
        };
      });

      const sysTokens = input.options.system_prompt
        ? estimateSyntheticTokens(input.options.system_prompt)
        : 0;
      const winTokens =
        sysTokens +
        turns.reduce((accTok, t) => accTok + estimateSyntheticTokens(t.content), 0);

      if (turns.length >= input.options.min_turns_per_window) {
        totalTurns += turns.length;
        estimatedTokens += winTokens;
        windows.push({
          account_id: acc.account_id,
          session_id: session.session_id,
          session_title: input.options.redaction.anonymize_names
            ? `会话#${sessionCount}`
            : session.title,
          is_group: session.is_group,
          start_date: "2026-11-28",
          end_date: "2026-11-28",
          turns,
          estimated_tokens: winTokens,
        });
      }
    }
  }

  return {
    windows,
    totalTurns,
    totalSourceMessages,
    filteredNoiseCount,
    filteredSessionsCount,
    mergedBurstCount,
    estimatedTokens,
    estimatedChars,
    redactionStats,
    sessionCount,
  };
}

export async function previewSyntheticAiCorpus(
  input: PreviewAiCorpusInput,
): Promise<AiCorpusPreviewDto> {
  if (!input.account_ids || input.account_ids.length === 0) {
    throw {
      code: "INVALID_ARGUMENT",
      message: "请至少选择一个已完成解密的导出账号。",
      hint: "勾选至少一个已解密账号后重试。",
    } satisfies AppError;
  }
  const selectedAccounts = input.account_ids.map((id) => {
    const found = SYNTH_ACCOUNTS.find((a) => a.account_id === id);
    if (!found || !found.has_decrypted_db) {
      throw {
        code: "DECRYPTED_DB_MISSING",
        message: `账号 ${id} 尚未就绪或不在合成样本列表中。`,
        hint: "请勾选已完成解密的合成账号。",
      } satisfies AppError;
    }
    return found;
  });
  const selectedSessionFilter =
    selectedAccounts.length === 1 &&
    input.session_ids &&
    input.session_ids.length > 0
      ? new Set(input.session_ids)
      : null;

  await sleep(60);
  const data = buildSyntheticAiCorpusData({
    account_ids: input.account_ids,
    session_ids: input.session_ids,
    start_timestamp: input.start_timestamp,
    end_timestamp: input.end_timestamp,
    options: input.options,
    selectedAccounts,
    selectedSessionFilter,
  });
  const maxWin = Math.max(1, Math.min(20, input.max_preview_windows ?? 5));
  return {
    windows_preview: data.windows.slice(0, maxWin),
    total_windows: data.windows.length,
    total_turns: data.totalTurns,
    total_source_messages: data.totalSourceMessages,
    filtered_noise_count: data.filteredNoiseCount,
    filtered_sessions_count: data.filteredSessionsCount,
    merged_burst_count: data.mergedBurstCount,
    estimated_tokens: data.estimatedTokens,
    estimated_chars: data.estimatedChars,
    redaction_stats: data.redactionStats,
    cancelled: false,
  };
}

export async function runSyntheticAiCorpusExport(
  input: RunAiCorpusExportInput,
): Promise<AiCorpusExportReportDto> {
  const { cleanOutDir, selectedAccounts, selectedSessionFilter } =
    prepareSyntheticExportRun(input);

  const startedAt = Date.now();
  syntheticIsExporting = true;
  syntheticCancelRequested = false;

  try {
    emitExportProgress({
      phase: "preparing",
      account_id: selectedAccounts[0]?.account_id ?? "",
      session_title: null,
      processed_messages: 0,
      exported_chunks: 0,
      exported_assets: 0,
    });
    await sleep(90);

    const data = buildSyntheticAiCorpusData({
      account_ids: input.account_ids,
      session_ids: input.session_ids,
      start_timestamp: input.start_timestamp,
      end_timestamp: input.end_timestamp,
      options: input.options,
      selectedAccounts,
      selectedSessionFilter,
    });

    let exportedChunks = 0;
    for (const win of data.windows) {
      if (syntheticCancelRequested) {
        break;
      }
      exportedChunks += 1;
      emitExportProgress({
        phase: "exporting_sessions",
        account_id: win.account_id,
        session_title: win.session_title,
        processed_messages: data.totalSourceMessages,
        exported_chunks: exportedChunks,
        exported_assets: 0,
      });
      await sleep(70);
    }

    const cancelled = syntheticCancelRequested;
    emitExportProgress({
      phase: cancelled ? "cancelled" : "completed",
      account_id:
        selectedAccounts[selectedAccounts.length - 1]?.account_id ?? "",
      session_title: null,
      processed_messages: data.totalSourceMessages,
      exported_chunks: exportedChunks,
      exported_assets: 0,
    });

    const primaryName =
      input.options.format === "chatml_jsonl"
        ? "chatml.jsonl"
        : input.options.format === "sharegpt_jsonl"
          ? "sharegpt.jsonl"
          : "README.md";

    return {
      format: input.options.format,
      output_dir: cleanOutDir,
      primary_output_path: joinOutputPath(cleanOutDir, primaryName),
      manifest_path: joinOutputPath(cleanOutDir, "manifest.json"),
      account_count: selectedAccounts.length,
      session_count: data.sessionCount,
      window_count: data.windows.length,
      turn_count: data.totalTurns,
      source_message_count: data.totalSourceMessages,
      filtered_noise_count: data.filteredNoiseCount,
      filtered_sessions_count: data.filteredSessionsCount,
      merged_burst_count: data.mergedBurstCount,
      estimated_tokens: data.estimatedTokens,
      files_written: cancelled ? exportedChunks : exportedChunks + 2,
      redaction_stats: data.redactionStats,
      cancelled,
      elapsed_ms: Math.max(120, Date.now() - startedAt),
      warnings: cancelled
        ? ["离线 AI 语料导出已协作式中止。"]
        : ["浏览器预览模式：仅基于 wxid_synthetic_* 合成样本生成脱敏预览，真实落盘需在 Tauri 桌面端执行。"],
    };
  } finally {
    syntheticIsExporting = false;
    syntheticCancelRequested = false;
  }
}
