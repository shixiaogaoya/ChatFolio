/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的全离线合成全文检索与锚点上下文窗口演示实现。
 * 严格遵循红线：仅使用 `wxid_synthetic_*` 合成会话与消息数据，绝不触碰真实隐私或发起网络请求。
 */
import {
  getSyntheticSessionMessages,
  getSyntheticViewerAccountContext,
  listSyntheticViewerSessions,
} from "@/lib/syntheticViewerDemo";
import type {
  AppError,
  FtsIndexProgressDto,
  FtsSearchHitDto,
  FtsSearchResponseDto,
  FtsSnippetSegmentDto,
  FtsStatusDto,
  FtsSyncSummaryDto,
  GetSessionMessagesAroundInput,
  SearchFtsMessagesInput,
  SyncFtsIndexInput,
  ViewerForwardedItemDto,
  ViewerMessageAroundDto,
  ViewerMessageDto,
} from "@/lib/tauri";

interface IndexedSyntheticDoc {
  message: ViewerMessageDto;
  sessionTitle: string;
  kind: string;
  searchableText: string;
  normalizedText: string;
  normalizedSender: string;
}

const SYNTH_ACCOUNT_ID = "wxid_synthetic_demo_01";
const SYNTH_SCHEMA_VERSION = "1";
const SYNTH_TOKENIZER_VERSION = "cjk_char_ascii_word_v1";

let syntheticFtsExists = true;
let syntheticFtsIsIndexing = false;
let syntheticFtsNeedsUpdate = false;
let syntheticFtsCancelRequested = false;
let syntheticLastIndexedUnix: number | null = 1_764_320_820;
let syntheticScannedCount = 0;
let syntheticIndexedCount = 0;

const progressListeners = new Set<(progress: FtsIndexProgressDto) => void>();

function collectForwardedText(items: ViewerForwardedItemDto[], out: string[]): void {
  for (const item of items) {
    if (item.sender_name) {
      out.push(item.sender_name);
    }
    if (item.summary) {
      out.push(item.summary);
    }
    if (item.children.length > 0) {
      collectForwardedText(item.children, out);
    }
  }
}

export function extractSyntheticSearchableText(msg: ViewerMessageDto): string {
  const c = msg.content;
  switch (c.type) {
    case "text":
      return c.text || msg.text;
    case "system":
      return c.text || msg.text;
    case "quote":
      return [c.text, c.quoted_sender ?? "", c.quoted_content]
        .filter(Boolean)
        .join("\n");
    case "link":
      return [
        c.title,
        c.description ?? "",
        c.source_name ?? "",
        c.url ?? "",
        c.card.subtitle ?? "",
      ]
        .filter(Boolean)
        .join(" ");
    case "file":
      return [c.file_name, c.ext ?? ""].filter(Boolean).join(" ");
    case "merged_forward": {
      const parts: string[] = [c.title];
      collectForwardedText(c.items, parts);
      return parts.filter(Boolean).join(" ");
    }
    case "red_packet":
    case "transfer":
    case "call":
    case "location":
    case "mini_program": {
      const details = c.card.details.map(([k, v]) => `${k}: ${v}`);
      return [c.card.title, c.card.subtitle ?? "", ...details]
        .filter(Boolean)
        .join(" ");
    }
    case "unknown":
      return c.summary || msg.text;
    case "emoji":
      return c.card.title || "";
    case "image":
    case "video":
      return "";
    case "voice":
      return c.transcript?.trim() ?? "";
  }
}

function collectAllSyntheticDocs(): {
  docs: IndexedSyntheticDoc[];
  totalMessages: number;
} {
  const sessions = listSyntheticViewerSessions(null);
  const docs: IndexedSyntheticDoc[] = [];
  let totalMessages = 0;

  for (const session of sessions) {
    const page = getSyntheticSessionMessages({
      session_id: session.session_id,
      before: null,
      limit: 200,
    });
    totalMessages += page.messages.length;
    for (const message of page.messages) {
      const searchableText = extractSyntheticSearchableText(message).trim();
      if (!searchableText) {
        continue;
      }
      docs.push({
        message,
        sessionTitle: session.title,
        kind: message.content.type,
        searchableText,
        normalizedText: searchableText.toLowerCase(),
        normalizedSender: `${message.sender_name} ${message.sender_id}`.toLowerCase(),
      });
    }
  }

  return { docs, totalMessages };
}

function ensureInitializedCounts(): {
  docs: IndexedSyntheticDoc[];
  totalMessages: number;
} {
  const collected = collectAllSyntheticDocs();
  if (syntheticFtsExists && syntheticIndexedCount === 0 && syntheticScannedCount === 0) {
    syntheticIndexedCount = collected.docs.length;
    syntheticScannedCount = collected.totalMessages;
  }
  return collected;
}

function resolveDemoAccountId(accountId?: string | null): string {
  const trimmed = accountId?.trim();
  return trimmed ? trimmed : getSyntheticViewerAccountContext().account_id;
}

function assertDemoDecryptedAccount(accountId: string): void {
  if (accountId !== SYNTH_ACCOUNT_ID) {
    throw {
      code: "DECRYPTED_DB_MISSING",
      message: `演示账号 ${accountId} 尚未完成解密初始化。`,
      hint: "当前纯浏览器演示环境仅预置了 wxid_synthetic_demo_01 的合成明文样本。",
    } satisfies AppError;
  }
}

function isCjkChar(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return (
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0x3400 && code <= 0x4dbf) ||
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0xac00 && code <= 0xd7af)
  );
}

function isAsciiOrUnicodeWordChar(ch: string): boolean {
  return /[\p{L}\p{N}]/u.test(ch) && !isCjkChar(ch);
}

/**
 * 模拟 Rust `build_fts_match_query` 的片段切分规则：
 * 剥离 FTS5 特殊字符，支持 1–2 字 CJK 短词与英数原词。
 */
function parseSyntheticQuerySegments(rawQuery: string): string[] {
  const segments: string[] = [];
  let current = "";
  for (const ch of rawQuery) {
    if (isCjkChar(ch) || isAsciiOrUnicodeWordChar(ch)) {
      current += ch.toLowerCase();
    } else if (current.length > 0) {
      segments.push(current);
      current = "";
    }
  }
  if (current.length > 0) {
    segments.push(current);
  }
  return segments;
}

function findMatchRanges(text: string, terms: string[]): [number, number][] {
  const lower = text.toLowerCase();
  const rawRanges: [number, number][] = [];

  for (const term of terms) {
    if (!term) {
      continue;
    }
    let from = 0;
    while (from < lower.length) {
      const idx = lower.indexOf(term, from);
      if (idx === -1) {
        break;
      }
      rawRanges.push([idx, idx + term.length]);
      from = idx + Math.max(1, term.length);
    }
  }

  if (rawRanges.length === 0) {
    return [];
  }

  rawRanges.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const merged: [number, number][] = [rawRanges[0]];
  for (let i = 1; i < rawRanges.length; i += 1) {
    const [start, end] = rawRanges[i];
    const last = merged[merged.length - 1];
    if (start <= last[1]) {
      last[1] = Math.max(last[1], end);
    } else {
      merged.push([start, end]);
    }
  }
  return merged;
}

function buildSnippetSegments(
  rawText: string,
  terms: string[],
): FtsSnippetSegmentDto[] {
  const ranges = findMatchRanges(rawText, terms);
  if (ranges.length === 0) {
    const preview =
      rawText.length > 140 ? `${rawText.slice(0, 140)}…` : rawText;
    return [{ text: preview, highlighted: false }];
  }

  const firstMatchStart = ranges[0][0];
  const windowStart = Math.max(0, firstMatchStart - 36);
  const windowEnd = Math.min(rawText.length, windowStart + 160);

  const segments: FtsSnippetSegmentDto[] = [];
  if (windowStart > 0) {
    segments.push({ text: "…", highlighted: false });
  }

  let cursor = windowStart;
  for (const [start, end] of ranges) {
    if (end <= windowStart) {
      continue;
    }
    if (start >= windowEnd) {
      break;
    }
    const clippedStart = Math.max(start, windowStart);
    const clippedEnd = Math.min(end, windowEnd);
    if (clippedStart > cursor) {
      segments.push({
        text: rawText.slice(cursor, clippedStart),
        highlighted: false,
      });
    }
    if (clippedEnd > clippedStart) {
      segments.push({
        text: rawText.slice(clippedStart, clippedEnd),
        highlighted: true,
      });
    }
    cursor = clippedEnd;
  }

  if (cursor < windowEnd) {
    segments.push({
      text: rawText.slice(cursor, windowEnd),
      highlighted: false,
    });
  }
  if (windowEnd < rawText.length) {
    segments.push({ text: "…", highlighted: false });
  }

  return segments;
}

export function onSyntheticFtsIndexProgress(
  handler: (progress: FtsIndexProgressDto) => void,
): () => void {
  progressListeners.add(handler);
  return () => {
    progressListeners.delete(handler);
  };
}

function emitProgress(progress: FtsIndexProgressDto): void {
  for (const listener of progressListeners) {
    listener(progress);
  }
}

export function getSyntheticFtsStatus(accountId?: string | null): FtsStatusDto {
  const resolvedAccountId = resolveDemoAccountId(accountId);
  if (resolvedAccountId !== SYNTH_ACCOUNT_ID) {
    return {
      account_id: resolvedAccountId,
      exists: false,
      schema_version: null,
      tokenizer_version: null,
      indexed_messages: 0,
      scanned_messages: 0,
      table_watermark_count: 0,
      db_byte_len: 0,
      last_indexed_unix: null,
      is_indexing: false,
      needs_update: false,
      has_decrypted_db: false,
    };
  }

  const { docs, totalMessages } = ensureInitializedCounts();
  return {
    account_id: SYNTH_ACCOUNT_ID,
    exists: syntheticFtsExists,
    schema_version: syntheticFtsExists ? SYNTH_SCHEMA_VERSION : null,
    tokenizer_version: syntheticFtsExists ? SYNTH_TOKENIZER_VERSION : null,
    indexed_messages: syntheticFtsExists ? syntheticIndexedCount : 0,
    scanned_messages: syntheticFtsExists ? syntheticScannedCount : 0,
    table_watermark_count: syntheticFtsExists ? 2 : 0,
    db_byte_len: syntheticFtsExists ? docs.length * 1_420 + 24_576 : 0,
    last_indexed_unix: syntheticFtsExists ? syntheticLastIndexedUnix : null,
    is_indexing: syntheticFtsIsIndexing,
    needs_update: syntheticFtsExists
      ? syntheticFtsNeedsUpdate || syntheticScannedCount < totalMessages
      : true,
    has_decrypted_db: true,
  };
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

export async function syncSyntheticFtsIndex(
  input: SyncFtsIndexInput,
): Promise<FtsSyncSummaryDto> {
  const accountId = resolveDemoAccountId(input.account_id);
  assertDemoDecryptedAccount(accountId);

  if (syntheticFtsIsIndexing) {
    throw {
      code: "FTS_INDEX_BUSY",
      message: "当前账号正在构建全文索引，请等待完成或先点击中止。",
      hint: "同一账号同一时刻仅允许一个增量同步或全量重建任务。",
    } satisfies AppError;
  }

  const { docs, totalMessages } = collectAllSyntheticDocs();
  const rebuilt = Boolean(input.rebuild);
  const previousIndexed = syntheticFtsExists && !rebuilt ? syntheticIndexedCount : 0;

  syntheticFtsIsIndexing = true;
  syntheticFtsCancelRequested = false;

  try {
    const batchCountTotal = 3;
    let batchesProcessed = 0;
    let scannedSoFar = 0;
    let indexedSoFar = previousIndexed;

    for (let batch = 1; batch <= batchCountTotal; batch += 1) {
      if (syntheticFtsCancelRequested) {
        syntheticFtsExists = true;
        syntheticFtsNeedsUpdate = true;
        syntheticScannedCount = scannedSoFar;
        syntheticIndexedCount = indexedSoFar;
        return {
          account_id: accountId,
          rebuilt,
          cancelled: true,
          batches_processed: batchesProcessed,
          scanned_messages: scannedSoFar,
          newly_indexed_messages: Math.max(0, indexedSoFar - previousIndexed),
          total_indexed_messages: indexedSoFar,
          last_indexed_unix: syntheticLastIndexedUnix,
        };
      }

      await sleep(75);
      batchesProcessed = batch;
      scannedSoFar = Math.round((totalMessages * batch) / batchCountTotal);
      indexedSoFar = Math.round((docs.length * batch) / batchCountTotal);
      emitProgress({
        account_id: accountId,
        phase: rebuilt ? "rebuilding" : "incremental",
        scanned_messages: scannedSoFar,
        indexed_messages: indexedSoFar,
        batch_count: batch,
      });
    }

    const nowUnix = Math.floor(Date.now() / 1000);
    syntheticFtsExists = true;
    syntheticFtsNeedsUpdate = false;
    syntheticScannedCount = totalMessages;
    syntheticIndexedCount = docs.length;
    syntheticLastIndexedUnix = nowUnix;

    return {
      account_id: accountId,
      rebuilt,
      cancelled: false,
      batches_processed: batchesProcessed,
      scanned_messages: totalMessages,
      newly_indexed_messages: rebuilt
        ? docs.length
        : Math.max(0, docs.length - previousIndexed),
      total_indexed_messages: docs.length,
      last_indexed_unix: nowUnix,
    };
  } finally {
    syntheticFtsIsIndexing = false;
    syntheticFtsCancelRequested = false;
  }
}

export function cancelSyntheticFtsIndex(accountId?: string | null): boolean {
  const resolved = resolveDemoAccountId(accountId);
  if (resolved !== SYNTH_ACCOUNT_ID || !syntheticFtsIsIndexing) {
    return false;
  }
  syntheticFtsCancelRequested = true;
  return true;
}

export function searchSyntheticFtsMessages(
  input: SearchFtsMessagesInput,
): FtsSearchResponseDto {
  const accountId = resolveDemoAccountId(input.account_id);
  assertDemoDecryptedAccount(accountId);

  const { docs } = ensureInitializedCounts();
  if (!syntheticFtsExists) {
    return { total_hits: 0, has_more: false, hits: [] };
  }

  const terms = parseSyntheticQuerySegments(input.query);
  if (terms.length === 0) {
    return { total_hits: 0, has_more: false, hits: [] };
  }

  const senderFilter = input.sender_query?.trim().toLowerCase() ?? "";
  const sessionFilter = input.session_id?.trim() ?? "";
  const kindFilter = input.kind?.trim() ?? "";
  const startTs = input.start_timestamp ?? null;
  const endTs = input.end_timestamp ?? null;

  const matched: { doc: IndexedSyntheticDoc; score: number }[] = [];

  for (const doc of docs) {
    if (sessionFilter && doc.message.session_id !== sessionFilter) {
      continue;
    }
    if (kindFilter && doc.kind !== kindFilter) {
      continue;
    }
    if (startTs !== null && doc.message.timestamp < startTs) {
      continue;
    }
    if (endTs !== null && doc.message.timestamp > endTs) {
      continue;
    }
    if (senderFilter && !doc.normalizedSender.includes(senderFilter)) {
      continue;
    }

    let textHits = 0;
    let allMatched = true;
    for (const term of terms) {
      const inText = doc.normalizedText.includes(term);
      const inSender = doc.normalizedSender.includes(term);
      if (!inText && !inSender) {
        allMatched = false;
        break;
      }
      if (inText) {
        textHits += 2;
      } else {
        textHits += 1;
      }
    }

    if (!allMatched) {
      continue;
    }

    matched.push({ doc, score: textHits });
  }

  const sortBy = input.sort_by ?? "timestamp_desc";
  matched.sort((a, b) => {
    if (sortBy === "relevance" && b.score !== a.score) {
      return b.score - a.score;
    }
    if (b.doc.message.timestamp !== a.doc.message.timestamp) {
      return b.doc.message.timestamp - a.doc.message.timestamp;
    }
    if (b.doc.message.local_id !== a.doc.message.local_id) {
      return b.doc.message.local_id - a.doc.message.local_id;
    }
    return b.doc.message.shard.localeCompare(a.doc.message.shard);
  });

  const offset = Math.max(0, input.offset ?? 0);
  const limit = Math.max(1, Math.min(100, input.limit ?? 30));
  const slice = matched.slice(offset, offset + limit);

  const hits: FtsSearchHitDto[] = slice.map(({ doc }) => ({
    shard: doc.message.shard,
    local_id: doc.message.local_id,
    server_id: doc.message.server_id,
    session_id: doc.message.session_id,
    session_title: doc.sessionTitle,
    sender_id: doc.message.sender_id,
    sender_name: doc.message.sender_name,
    timestamp: doc.message.timestamp,
    kind: doc.kind,
    snippet_segments: buildSnippetSegments(doc.searchableText, terms),
  }));

  return {
    total_hits: matched.length,
    has_more: offset + hits.length < matched.length,
    hits,
  };
}

function compareMessageChronoAsc(a: ViewerMessageDto, b: ViewerMessageDto): number {
  if (a.timestamp !== b.timestamp) {
    return a.timestamp - b.timestamp;
  }
  if (a.local_id !== b.local_id) {
    return a.local_id - b.local_id;
  }
  return a.shard.localeCompare(b.shard);
}

function compareMessageToCursor(
  msg: ViewerMessageDto,
  anchor: GetSessionMessagesAroundInput["anchor"],
): number {
  if (msg.timestamp !== anchor.timestamp) {
    return msg.timestamp - anchor.timestamp;
  }
  if (msg.local_id !== anchor.local_id) {
    return msg.local_id - anchor.local_id;
  }
  if (anchor.shard) {
    return msg.shard.localeCompare(anchor.shard);
  }
  return 0;
}

export function getSyntheticSessionMessagesAround(
  input: GetSessionMessagesAroundInput,
): ViewerMessageAroundDto {
  const page = getSyntheticSessionMessages({
    session_id: input.session_id,
    before: null,
    limit: 200,
  });
  const asc = [...page.messages].sort(compareMessageChronoAsc);
  const before = Math.max(0, Math.min(200, input.before ?? 20));
  const after = Math.max(0, Math.min(200, input.after ?? 20));

  const exactIdx = asc.findIndex((msg) => compareMessageToCursor(msg, input.anchor) === 0);

  if (exactIdx >= 0) {
    const start = Math.max(0, exactIdx - before);
    const end = Math.min(asc.length, exactIdx + 1 + after);
    const messages = asc.slice(start, end);
    const hasOlder = start > 0;
    const hasNewer = end < asc.length;
    const first = messages[0];

    return {
      messages,
      older_cursor:
        hasOlder && first
          ? {
              timestamp: first.timestamp,
              local_id: first.local_id,
              shard: first.shard,
            }
          : null,
      has_older: hasOlder,
      has_newer: hasNewer,
      anchor_found: true,
    };
  }

  const olderPool = asc.filter((msg) => compareMessageToCursor(msg, input.anchor) <= 0);
  const newerPool = asc.filter((msg) => compareMessageToCursor(msg, input.anchor) > 0);
  const start = Math.max(0, olderPool.length - before);
  const olderSlice = olderPool.slice(start);
  const newerSlice = newerPool.slice(0, after);
  const messages = [...olderSlice, ...newerSlice];
  const hasOlder = start > 0;
  const hasNewer = newerPool.length > newerSlice.length;
  const first = messages[0];

  return {
    messages,
    older_cursor:
      hasOlder && first
        ? {
            timestamp: first.timestamp,
            local_id: first.local_id,
            shard: first.shard,
          }
        : null,
    has_older: hasOlder,
    has_newer: hasNewer,
    anchor_found: false,
  };
}
