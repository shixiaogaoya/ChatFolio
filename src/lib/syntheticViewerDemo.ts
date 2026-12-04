/**
 * 纯浏览器预览模式（`!isDesktopHost()`）下的全离线合成演示数据与二进制生成工具。
 * 严格遵循红线：所有账号、会话与发送方均使用 `wxid_synthetic_*` 前缀，不包含任何真实隐私数据、外部 URL 请求或二进制资源。
 */
import type {
  AppError,
  AttachmentActionResult,
  AttachmentMetaDto,
  ContactInfo,
  GetSessionMessagesInput,
  ResolvedAttachmentDto,
  ResolvedMediaDto,
  ResolvedVideoDto,
  ResolveViewerAttachmentInput,
  ResolveViewerImageInput,
  ResolveViewerVideoInput,
  ResolveViewerVoiceInput,
  SaveCachedMediaResult,
  SaveViewerAttachmentInput,
  ViewerAccountContextDto,
  ViewerMessageDto,
  ViewerMessagePageDto,
  ViewerSessionDto,
} from "@/lib/tauri";

export interface SyntheticBinaryStore {
  avatars: Record<string, Uint8Array>;
  media: Record<string, { bytes: Uint8Array; mimeType: string }>;
}

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i += 1) {
    crc = CRC32_TABLE[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  const mod = 65521;
  for (let i = 0; i < bytes.length; i += 1) {
    a = (a + bytes[i]) % mod;
    b = (b + a) % mod;
  }
  return ((b << 16) | a) >>> 0;
}

function makePngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length);
  const view = new DataView(out.buffer);
  view.setUint32(0, data.length, false);
  for (let i = 0; i < 4; i += 1) {
    out[4 + i] = type.charCodeAt(i);
  }
  out.set(data, 8);
  const crcInput = out.subarray(4, 8 + data.length);
  view.setUint32(8 + data.length, crc32(crcInput), false);
  return out;
}

export type SyntheticPattern = "landscape" | "badge" | "emoji" | "avatar";

/**
 * 纯内存生成标准 PNG 字节流（无压缩 zlib stored 块），确保拥有真实 PNG 魔数头 `89 50 4E 47`。
 */
export function createSyntheticPngBytes(
  width: number,
  height: number,
  bgRgb: readonly [number, number, number],
  accentRgb: readonly [number, number, number],
  pattern: SyntheticPattern = "landscape",
): Uint8Array {
  const rowSize = 1 + width * 4;
  const raw = new Uint8Array(rowSize * height);

  for (let y = 0; y < height; y += 1) {
    const rowStart = y * rowSize;
    raw[rowStart] = 0;
    for (let x = 0; x < width; x += 1) {
      const idx = rowStart + 1 + x * 4;
      let r = bgRgb[0];
      let g = bgRgb[1];
      let b = bgRgb[2];
      let a = 255;

      if (pattern === "landscape") {
        const t = y / Math.max(1, height - 1);
        r = Math.round(bgRgb[0] * (1 - t * 0.28) + accentRgb[0] * t * 0.28);
        g = Math.round(bgRgb[1] * (1 - t * 0.28) + accentRgb[1] * t * 0.28);
        b = Math.round(bgRgb[2] * (1 - t * 0.28) + accentRgb[2] * t * 0.28);

        const dx = x - width * 0.74;
        const dy = y - height * 0.26;
        if (dx * dx + dy * dy <= Math.pow(Math.min(width, height) * 0.12, 2)) {
          r = 250;
          g = 210;
          b = 110;
        }
        const ridge1 = height * (0.76 - 0.24 * Math.sin((x / width) * Math.PI));
        const ridge2 =
          height * (0.82 - 0.16 * Math.cos(((x - width * 0.3) / width) * Math.PI * 1.4));
        if (y >= ridge1 || y >= ridge2) {
          r = accentRgb[0];
          g = accentRgb[1];
          b = accentRgb[2];
        }
        if (x < 2 || y < 2 || x >= width - 2 || y >= height - 2) {
          r = Math.max(0, accentRgb[0] - 25);
          g = Math.max(0, accentRgb[1] - 25);
          b = Math.max(0, accentRgb[2] - 25);
        }
      } else if (pattern === "emoji") {
        const cx = width / 2;
        const cy = height / 2;
        const radius = Math.min(width, height) * 0.42;
        const dist = Math.hypot(x - cx, y - cy);
        if (dist > radius) {
          a = 0;
        } else if (dist > radius - 3) {
          r = accentRgb[0];
          g = accentRgb[1];
          b = accentRgb[2];
        } else {
          const eyeLeft = Math.hypot(x - (cx - radius * 0.34), y - (cy - radius * 0.18));
          const eyeRight = Math.hypot(x - (cx + radius * 0.34), y - (cy - radius * 0.18));
          const smileDist = Math.abs(dist - radius * 0.48);
          if (
            eyeLeft < radius * 0.11 ||
            eyeRight < radius * 0.11 ||
            (y > cy + radius * 0.05 && smileDist < 2.5 && Math.abs(x - cx) < radius * 0.45)
          ) {
            r = 45;
            g = 52;
            b = 64;
          }
        }
      } else {
        const cx = width / 2;
        const cy = height / 2;
        const dist = Math.hypot(x - cx, y - cy);
        if (dist < Math.min(width, height) * 0.28) {
          r = accentRgb[0];
          g = accentRgb[1];
          b = accentRgb[2];
        }
      }

      raw[idx] = r;
      raw[idx + 1] = g;
      raw[idx + 2] = b;
      raw[idx + 3] = a;
    }
  }

  const blockCount = Math.max(1, Math.ceil(raw.length / 65535));
  const zlibParts: Uint8Array[] = [new Uint8Array([0x78, 0x01])];
  let offset = 0;
  for (let i = 0; i < blockCount; i += 1) {
    const remaining = raw.length - offset;
    const len = Math.min(65535, remaining);
    const isFinal = i === blockCount - 1 ? 1 : 0;
    const header = new Uint8Array(5);
    header[0] = isFinal;
    header[1] = len & 0xff;
    header[2] = (len >>> 8) & 0xff;
    const nlen = ~len & 0xffff;
    header[3] = nlen & 0xff;
    header[4] = (nlen >>> 8) & 0xff;
    zlibParts.push(header);
    zlibParts.push(raw.subarray(offset, offset + len));
    offset += len;
  }

  const adler = adler32(raw);
  const trailer = new Uint8Array(4);
  new DataView(trailer.buffer).setUint32(0, adler, false);
  zlibParts.push(trailer);

  const idatPayloadLen = zlibParts.reduce((sum, part) => sum + part.length, 0);
  const idatPayload = new Uint8Array(idatPayloadLen);
  let pos = 0;
  for (const part of zlibParts) {
    idatPayload.set(part, pos);
    pos += part.length;
  }

  const ihdr = new Uint8Array(13);
  const ihdrView = new DataView(ihdr.buffer);
  ihdrView.setUint32(0, width, false);
  ihdrView.setUint32(4, height, false);
  ihdr[8] = 8;
  ihdr[9] = 6;
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const signature = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdrChunk = makePngChunk("IHDR", ihdr);
  const idatChunk = makePngChunk("IDAT", idatPayload);
  const iendChunk = makePngChunk("IEND", new Uint8Array(0));

  const png = new Uint8Array(
    signature.length + ihdrChunk.length + idatChunk.length + iendChunk.length,
  );
  let outOffset = 0;
  for (const seg of [signature, ihdrChunk, idatChunk, iendChunk]) {
    png.set(seg, outOffset);
    outOffset += seg.length;
  }
  return png;
}

/**
 * 合成 24kHz / 16-bit 单声道短 WAV 提示音（纯代码生成，不含任何外部或隐私音频）。
 */
export function createSyntheticWavBytes(
  durationSec = 1.2,
  baseFreqHz = 523.25,
): Uint8Array {
  const sampleRate = 24_000;
  const numChannels = 1;
  const bitsPerSample = 16;
  const sampleCount = Math.floor(sampleRate * durationSec);
  const dataSize = sampleCount * numChannels * (bitsPerSample / 8);
  const buffer = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buffer);

  const writeAscii = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i += 1) {
      view.setUint8(offset + i, text.charCodeAt(i));
    }
  };

  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + dataSize, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, numChannels, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * numChannels * (bitsPerSample / 8), true);
  view.setUint16(32, numChannels * (bitsPerSample / 8), true);
  view.setUint16(34, bitsPerSample, true);
  writeAscii(36, "data");
  view.setUint32(40, dataSize, true);

  for (let i = 0; i < sampleCount; i += 1) {
    const t = i / sampleRate;
    const envelope = Math.min(1, t / 0.04) * Math.exp(-3.2 * t);
    const freq = t < durationSec * 0.5 ? baseFreqHz : baseFreqHz * 1.25;
    const sample = Math.sin(2 * Math.PI * freq * t) * 0.28 * envelope;
    const int16 = Math.max(-32768, Math.min(32767, Math.round(sample * 32767)));
    view.setInt16(44 + i * 2, int16, true);
  }

  return new Uint8Array(buffer);
}

export const SYNTH_CACHE_KEYS = {
  IMAGE_NORMAL_THUMB: `${"a".repeat(64)}.png`,
  IMAGE_NORMAL_ORIGINAL: `${"b".repeat(64)}.png`,
  IMAGE_WXAM_THUMB: `${"c".repeat(64)}.png`,
  EMOJI_CACHED: `${"d".repeat(64)}.png`,
  VOICE_CHIME_1: `${"e".repeat(64)}.wav`,
  VOICE_CHIME_2: `${"f".repeat(64)}.wav`,
} as const;

export const SYNTH_MD5 = {
  IMAGE_NORMAL: "11111111111111111111111111111111",
  IMAGE_WXAM_FALLBACK: "22222222222222222222222222222222",
  IMAGE_MISSING_BOTH: "33333333333333333333333333333333",
  EMOJI_LOCAL: "44444444444444444444444444444444",
  EMOJI_UNCACHED: "55555555555555555555555555555555",
  VIDEO_LOCAL: "66666666666666666666666666666666",
  FILE_LOCAL: "77777777777777777777777777777777",
} as const;

let cachedBinaryStore: SyntheticBinaryStore | null = null;

export function getSyntheticBinaryStore(): SyntheticBinaryStore {
  if (cachedBinaryStore) {
    return cachedBinaryStore;
  }

  const avatars: Record<string, Uint8Array> = {
    wxid_synthetic_peer_01: createSyntheticPngBytes(
      64,
      64,
      [59, 130, 246],
      [191, 219, 254],
      "avatar",
    ),
    wxid_synthetic_group_01: createSyntheticPngBytes(
      64,
      64,
      [16, 185, 129],
      [167, 243, 208],
      "avatar",
    ),
    wxid_synthetic_peer_02: createSyntheticPngBytes(
      64,
      64,
      [139, 92, 246],
      [221, 214, 254],
      "avatar",
    ),
    wxid_synthetic_demo_01: createSyntheticPngBytes(
      64,
      64,
      [201, 100, 66],
      [244, 230, 221],
      "avatar",
    ),
    gh_synthetic_service_01: createSyntheticPngBytes(
      64,
      64,
      [37, 99, 235],
      [219, 234, 254],
      "avatar",
    ),
    gh_synthetic_service_02: createSyntheticPngBytes(
      64,
      64,
      [234, 88, 12],
      [255, 237, 213],
      "avatar",
    ),
    gh_synthetic_sub_01: createSyntheticPngBytes(
      64,
      64,
      [79, 70, 229],
      [224, 231, 255],
      "avatar",
    ),
    gh_synthetic_sub_02: createSyntheticPngBytes(
      64,
      64,
      [13, 148, 136],
      [204, 251, 241],
      "avatar",
    ),
  };

  const media: SyntheticBinaryStore["media"] = {
    [SYNTH_CACHE_KEYS.IMAGE_NORMAL_THUMB]: {
      bytes: createSyntheticPngBytes(220, 140, [219, 234, 254], [37, 99, 235], "landscape"),
      mimeType: "image/png",
    },
    [SYNTH_CACHE_KEYS.IMAGE_NORMAL_ORIGINAL]: {
      bytes: createSyntheticPngBytes(520, 340, [191, 219, 254], [29, 78, 216], "landscape"),
      mimeType: "image/png",
    },
    [SYNTH_CACHE_KEYS.IMAGE_WXAM_THUMB]: {
      bytes: createSyntheticPngBytes(200, 130, [254, 243, 199], [217, 119, 6], "landscape"),
      mimeType: "image/png",
    },
    [SYNTH_CACHE_KEYS.EMOJI_CACHED]: {
      bytes: createSyntheticPngBytes(112, 112, [253, 224, 71], [202, 138, 4], "emoji"),
      mimeType: "image/png",
    },
    [SYNTH_CACHE_KEYS.VOICE_CHIME_1]: {
      bytes: createSyntheticWavBytes(1.4, 523.25),
      mimeType: "audio/wav",
    },
    [SYNTH_CACHE_KEYS.VOICE_CHIME_2]: {
      bytes: createSyntheticWavBytes(1.1, 659.25),
      mimeType: "audio/wav",
    },
  };

  cachedBinaryStore = { avatars, media };
  return cachedBinaryStore;
}

const SYNTH_CONTACTS: Record<string, ContactInfo> = {
  wxid_synthetic_demo_01: {
    username: "wxid_synthetic_demo_01",
    alias: "chatfolio_demo",
    nick_name: "我（合成演示账号）",
    remark: null,
    head_img_md5: null,
  },
  wxid_synthetic_peer_01: {
    username: "wxid_synthetic_peer_01",
    alias: "synth_alice",
    nick_name: "合成联系人 · 林安",
    remark: "林安（全类型测试会话）",
    head_img_md5: null,
  },
  wxid_synthetic_group_01: {
    username: "wxid_synthetic_group_01",
    alias: null,
    nick_name: "ChatFolio 离线归档讨论组",
    remark: null,
    head_img_md5: null,
  },
  wxid_synthetic_peer_02: {
    username: "wxid_synthetic_peer_02",
    alias: "synth_bob",
    nick_name: "合成联系人 · 周默",
    remark: null,
    head_img_md5: null,
  },
};

const SYNTH_ATTACHMENTS: Record<string, AttachmentMetaDto> = {
  [SYNTH_MD5.IMAGE_NORMAL]: {
    md5: SYNTH_MD5.IMAGE_NORMAL,
    file_name: "synthetic_landscape.dat",
    relative_path: "msg/attach/synthetic_peer_01/2026-11/Img/synthetic_landscape.dat",
    file_size: 428_910,
    exists_locally: true,
    category: "image",
  },
  [SYNTH_MD5.IMAGE_WXAM_FALLBACK]: {
    md5: SYNTH_MD5.IMAGE_WXAM_FALLBACK,
    file_name: "synthetic_wxam.dat",
    relative_path: "msg/attach/synthetic_peer_01/2026-11/Img/synthetic_wxam.dat",
    file_size: 612_400,
    exists_locally: true,
    category: "image",
  },
  [SYNTH_MD5.VIDEO_LOCAL]: {
    md5: SYNTH_MD5.VIDEO_LOCAL,
    file_name: "synthetic_clip_48s.mp4",
    relative_path: "msg/video/2026-11/synthetic_clip_48s.mp4",
    file_size: 14_820_000,
    exists_locally: true,
    category: "video",
  },
  [SYNTH_MD5.FILE_LOCAL]: {
    md5: SYNTH_MD5.FILE_LOCAL,
    file_name: "ChatFolio_架构说明_合成样本.pdf",
    relative_path: "msg/file/2026-11/ChatFolio_架构说明_合成样本.pdf",
    file_size: 2_458_624,
    exists_locally: true,
    category: "file",
  },
};

const SYNTH_SESSIONS: ViewerSessionDto[] = [
  {
    session_id: "wxid_synthetic_peer_01",
    title: "林安（全 16 种消息类型样本）",
    is_group: false,
    last_timestamp: 1_764_320_800,
    last_message_preview: "[合成文件] ChatFolio_架构说明_合成样本.pdf",
    has_avatar: true,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_group_01",
    title: "ChatFolio 离线归档讨论组",
    is_group: true,
    last_timestamp: 1_764_318_400,
    last_message_preview: "周默: [合并转发] 上周设计评审纪要",
    has_avatar: true,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_peer_02",
    title: "周默",
    is_group: false,
    last_timestamp: 1_764_290_000,
    last_message_preview: "好的，明文库仅写入工作目录，源目录保持只读。",
    has_avatar: true,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_peer_03",
    title: "文件传输助手（合成样本）",
    is_group: false,
    last_timestamp: 1_764_250_000,
    last_message_preview: "[链接] 本地只读归档格式说明",
    has_avatar: false,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_group_02",
    title: "SQLCipher 4 测试群（合成）",
    is_group: true,
    last_timestamp: 1_764_210_000,
    last_message_preview: "[系统消息] 合成测试环境初始化完成",
    has_avatar: false,
    is_folded: true,
  },
  {
    session_id: "wxid_synthetic_peer_04",
    title: "陈实（离线 V2 媒体测试）",
    is_group: false,
    last_timestamp: 1_764_180_000,
    last_message_preview: "[图片]",
    has_avatar: false,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_peer_05",
    title: "赵宁",
    is_group: false,
    last_timestamp: 1_764_140_000,
    last_message_preview: "[语音] 1\"",
    has_avatar: false,
    is_folded: false,
  },
  {
    session_id: "wxid_synthetic_group_03",
    title: "Tauri v2 安全边界复核群",
    is_group: true,
    last_timestamp: 1_764_100_000,
    last_message_preview: "已确认 CSP 禁止放开外网源[强]",
    has_avatar: false,
    is_folded: true,
  },
  {
    session_id: "gh_synthetic_service_01",
    title: "校虾校园服务",
    is_group: false,
    last_timestamp: 1_764_319_500,
    last_message_preview: "订单已完成送达，点击查看服务通知[玫瑰]",
    has_avatar: true,
    is_folded: false,
    session_kind: "service_account",
  },
  {
    session_id: "gh_synthetic_service_02",
    title: "智汇出行服务号",
    is_group: false,
    last_timestamp: 1_764_260_000,
    last_message_preview: "行程提醒：本周出差车票已出票",
    has_avatar: true,
    is_folded: false,
    session_kind: "service_account",
  },
  {
    session_id: "gh_synthetic_sub_01",
    title: "知者科研周刊",
    is_group: false,
    last_timestamp: 1_764_316_000,
    last_message_preview: "华知大模型 7.0 焕新升级——多模态融合检索实测[旺柴]",
    has_avatar: true,
    is_folded: false,
    session_kind: "subscription_account",
  },
  {
    session_id: "gh_synthetic_sub_02",
    title: "开源工程观察",
    is_group: false,
    last_timestamp: 1_764_240_000,
    last_message_preview: "Local-first 桌面应用架构实践笔记",
    has_avatar: true,
    is_folded: false,
    session_kind: "subscription_account",
  },
  {
    session_id: "notifymessage",
    title: "服务通知",
    is_group: false,
    last_timestamp: 1_764_280_000,
    last_message_preview: "支付凭证：微信支付订单 ¥ 36.00",
    has_avatar: false,
    is_folded: false,
    session_kind: "system",
  },
];

function buildPeer01Messages(): ViewerMessageDto[] {
  const baseTs = 1_764_310_000;
  const sessionId = "wxid_synthetic_peer_01";
  const list: ViewerMessageDto[] = [];

  // 前 24 条历史文本（跨 message_0.db 分片，验证向上翻页与 Scroll Anchoring）
  for (let i = 1; i <= 24; i += 1) {
    const isSelf = i % 2 === 0;
    list.push({
      local_id: i,
      server_id: 10_000 + i,
      session_id: sessionId,
      sender_id: isSelf ? "wxid_synthetic_demo_01" : "wxid_synthetic_peer_01",
      sender_name: isSelf ? "我" : "林安",
      is_self: isSelf,
      timestamp: baseTs + i * 90,
      text: `历史分片消息 #${i}（用于验证跨分片倒序分页与顶部 Scroll Anchoring 锚定稳定性）。`,
      shard: "message_0.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: `历史分片消息 #${i}（用于验证跨分片倒序分页与顶部 Scroll Anchoring 锚定稳定性）。`,
      },
    });
  }

  // 以下消息落于 message_1.db，覆盖全部 16 种 MessageKind
  const richBase = baseTs + 3_000;
  const richMessages: ViewerMessageDto[] = [
    {
      local_id: 101,
      server_id: 20_101,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "系统",
      is_self: false,
      timestamp: richBase + 10,
      text: "你已通过纯离线合成样本建立只读会话（以下消息覆盖全部 16 种类型）",
      shard: "message_1.db",
      raw_type: 10000,
      full_local_type: 10000,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "system",
        text: "你已通过纯离线合成样本建立只读会话（以下消息覆盖全部 16 种类型）",
      },
    },
    {
      local_id: 102,
      server_id: 20_102,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 60,
      text: "这是标准多行文本消息[害羞]：\n1. 核心层零联网[强]\n2. 源目录 xwechat_files 严格只读[旺柴]",
      shard: "message_1.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "text",
        text: "这是标准多行文本消息[害羞]：\n1. 核心层零联网[强]\n2. 源目录 xwechat_files 严格只读[旺柴]",
      },
    },
    {
      local_id: 103,
      server_id: 20_103,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 120,
      text: "收到[捂脸]，消息流默认加载缩略图，点开大图再升级原图[玫瑰]。",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 244813135921,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "quote",
        text: "收到[捂脸]，消息流默认加载缩略图，点开大图再升级原图[玫瑰]。",
        quoted_sender: "林安",
        quoted_content: "这是标准多行文本消息[害羞]：1. 核心层零联网[强] 2. 源目录 xwechat_files 严格只读",
        quoted_server_id: 20_102,
        quoted_type: 1,
      },
    },
    {
      local_id: 104,
      server_id: 20_104,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 180,
      text: "[图片]",
      shard: "message_1.db",
      raw_type: 3,
      full_local_type: 3,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "image",
        md5: SYNTH_MD5.IMAGE_NORMAL,
        length: 428_910,
        thumb_length: 24_600,
      },
    },
    {
      local_id: 105,
      server_id: 20_105,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 240,
      text: "[图片 - WxAM 降级示例]",
      shard: "message_1.db",
      raw_type: 3,
      full_local_type: 3,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "image",
        md5: SYNTH_MD5.IMAGE_WXAM_FALLBACK,
        length: 612_400,
        thumb_length: 19_200,
      },
    },
    {
      local_id: 106,
      server_id: 20_106,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 300,
      text: "[图片 - 缺失缓存示例]",
      shard: "message_1.db",
      raw_type: 3,
      full_local_type: 3,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "image",
        md5: SYNTH_MD5.IMAGE_MISSING_BOTH,
        length: 185_000,
        thumb_length: null,
      },
    },
    {
      local_id: 107,
      server_id: 20_107,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 360,
      text: "[语音 1.4s]",
      shard: "message_1.db",
      raw_type: 34,
      full_local_type: 34,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "voice",
        length_ms: 1400,
        voice_format: 4,
        client_msg_id: "synth_voice_01",
        transcript:
          "明早十点同步一下离线语音转文字和倍速连播的验收进度。",
      },
    },
    {
      local_id: 108,
      server_id: 20_108,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 420,
      text: "[语音 1.1s - 互斥播放验证]",
      shard: "message_1.db",
      raw_type: 34,
      full_local_type: 34,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "voice",
        length_ms: 1100,
        voice_format: 4,
        client_msg_id: "synth_voice_02",
      },
    },
    {
      local_id: 109,
      server_id: 20_109,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 480,
      text: "[本地表情 - 已缓存]",
      shard: "message_1.db",
      raw_type: 47,
      full_local_type: 47,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "emoji",
        md5: SYNTH_MD5.EMOJI_LOCAL,
        product_id: "synth_pack_01",
        local_cache_key: SYNTH_CACHE_KEYS.EMOJI_CACHED,
        width: 112,
        height: 112,
        caption: "微笑贴纸（emoticon.db）",
        card: {
          category: "emoji",
          title: "合成微笑贴纸",
          subtitle: "本地缓存可用",
          details: [["表情包", "synth_pack_01"]],
        },
      },
    },
    {
      local_id: 110,
      server_id: 20_110,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 540,
      text: "[本地表情 - 缺失降级卡片]",
      shard: "message_1.db",
      raw_type: 47,
      full_local_type: 47,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "emoji",
        md5: SYNTH_MD5.EMOJI_UNCACHED,
        product_id: "synth_pack_offline",
        local_cache_key: null,
        width: 240,
        height: 240,
        card: {
          category: "emoji",
          title: "合成动态表情（无本地缓存）",
          subtitle: "未命中本地缓存，已退化为只读元数据卡片（绝不联网）",
          details: [
            ["包 ID", "synth_pack_offline"],
            ["尺寸", "240 × 240"],
          ],
        },
      },
    },
    {
      local_id: 111,
      server_id: 20_111,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 600,
      text: "[视频]",
      shard: "message_1.db",
      raw_type: 43,
      full_local_type: 43,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "video",
        md5: SYNTH_MD5.VIDEO_LOCAL,
        length: 14_820_000,
        play_length_sec: 48,
        thumb_length: 32_400,
      },
    },
    {
      local_id: 112,
      server_id: 20_112,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 660,
      text: "[文件] ChatFolio_架构说明_合成样本.pdf",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 25769803825,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "file",
        file_name: "ChatFolio_架构说明_合成样本.pdf",
        size_bytes: 2_458_624,
        ext: "pdf",
        md5: SYNTH_MD5.FILE_LOCAL,
      },
    },
    {
      local_id: 113,
      server_id: 20_113,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 720,
      text: "[链接] ChatFolio 只读归档规范说明",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 21474836529,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "link",
        title: "ChatFolio 只读归档规范说明",
        description: "纯只读展示链接摘要与目标地址文本，绝不自动向远端发起请求。",
        url: "https://example.invalid/chatfolio/offline-spec",
        source_name: "本地归档摘要",
        card: {
          category: "link",
          title: "ChatFolio 只读归档规范说明",
          subtitle: "本地归档摘要",
          details: [["链接地址", "https://example.invalid/chatfolio/offline-spec"]],
        },
      },
    },
    {
      local_id: 114,
      server_id: 20_114,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 780,
      text: "[聊天记录] 多层合并转发归档",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 81604378673,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "merged_forward",
        title: "林安与周默的聊天记录",
        truncated_by_depth: true,
        items: [
          {
            sender_name: "林安",
            timestamp_label: "14:20",
            data_type: 1,
            kind: "text",
            summary: "我们把三栏浏览切片的 IPC 契约先冻结在 design.md。",
            children: [],
          },
          {
            sender_name: "周默",
            timestamp_label: "14:22",
            data_type: 19,
            kind: "merged_forward",
            summary: "[合并转发] 嵌套讨论记录（2 条子消息）",
            children: [
              {
                sender_name: "周默",
                timestamp_label: "14:15",
                data_type: 1,
                kind: "text",
                summary: "第二层子消息：后端必须剥离 Image.aes_key。",
                children: [],
              },
              {
                sender_name: "林安",
                timestamp_label: "14:16",
                data_type: 19,
                kind: "merged_forward",
                summary: "[合并转发] 第三层嵌套验证条目",
                children: [
                  {
                    sender_name: "林安",
                    timestamp_label: "14:10",
                    data_type: 2,
                    kind: "image",
                    summary: "[图片] 架构草图缩略图（点击可直接在灯箱预览）",
                    media_md5: SYNTH_MD5.IMAGE_NORMAL,
                    thumb_md5: SYNTH_MD5.IMAGE_NORMAL,
                    data_id: "synth_rec_img_01",
                    file_size: 4096,
                    media_ext: "png",
                    children: [],
                  },
                ],
              },
            ],
          },
          {
            sender_name: "周默",
            timestamp_label: "14:25",
            data_type: 49,
            kind: "file",
            summary: "[文件] design_checklist.md",
            children: [],
          },
        ],
      },
    },
    {
      local_id: 115,
      server_id: 20_115,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 840,
      text: "[红包] 恭喜发财，大吉大利",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 85900000001,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "red_packet",
        card: {
          category: "red_packet",
          title: "恭喜发财，大吉大利",
          subtitle: "微信红包（只读归档）",
          details: [
            ["状态", "已领取（合成记录）"],
            ["祝福语", "测试顺利"],
          ],
        },
      },
    },
    {
      local_id: 116,
      server_id: 20_116,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 900,
      text: "[转账] ¥ 520.00",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 85900000002,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "transfer",
        card: {
          category: "transfer",
          title: "¥ 520.00",
          subtitle: "已收款（合成记录）",
          details: [
            ["说明", "演示只读卡片"],
            ["转账时间", "2026-11-29 14:30"],
          ],
        },
      },
    },
    {
      local_id: 117,
      server_id: 20_117,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 960,
      text: "[通话] 语音通话 08:24",
      shard: "message_1.db",
      raw_type: 50,
      full_local_type: 50,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "call",
        card: {
          category: "call",
          title: "语音通话",
          subtitle: "通话时长 08:24",
          details: [["类型", "音视频通话摘要"]],
        },
      },
    },
    {
      local_id: 118,
      server_id: 20_118,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 1020,
      text: "[位置] 合成科技园 · 示例路 100 号",
      shard: "message_1.db",
      raw_type: 48,
      full_local_type: 48,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "location",
        card: {
          category: "location",
          title: "合成科技园 A 座",
          subtitle: "示例街道 100 号（离线坐标）",
          details: [
            ["纬度", "31.2304 (合成)"],
            ["经度", "121.4737 (合成)"],
          ],
        },
      },
    },
    {
      local_id: 119,
      server_id: 20_119,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: richBase + 1080,
      text: "[小程序] 离线归档助手",
      shard: "message_1.db",
      raw_type: 49,
      full_local_type: 141733920817,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "mini_program",
        card: {
          category: "mini_program",
          title: "离线归档校验工具",
          subtitle: "小程序只读卡片（不加载外链封面）",
          details: [
            ["AppID", "wx_synthetic_app_01"],
            ["页面路径", "pages/index/index"],
          ],
        },
      },
    },
    {
      local_id: 120,
      server_id: 20_120,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: richBase + 1140,
      text: "[未知类型 99001]",
      shard: "message_1.db",
      raw_type: 99001,
      full_local_type: 99001,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "unknown",
        raw_type: 99001,
        summary: "保留原始类型码与可读文本摘要（安全降级展示，不静默丢弃）。",
      },
    },
  ];

  return [...list, ...richMessages];
}

function buildGroup01Messages(): ViewerMessageDto[] {
  const sessionId = "wxid_synthetic_group_01";
  const baseTs = 1_764_317_000;
  return [
    {
      local_id: 1,
      server_id: 30_001,
      session_id: sessionId,
      sender_id: "wxid_synthetic_group_01",
      sender_name: "系统",
      is_self: false,
      timestamp: baseTs,
      text: "你已进入合成群聊「ChatFolio 离线归档讨论组」",
      shard: "message_0.db",
      raw_type: 10000,
      full_local_type: 10000,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "system",
        text: "你已进入合成群聊「ChatFolio 离线归档讨论组」",
      },
    },
    {
      local_id: 2,
      server_id: 30_002,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_01",
      sender_name: "林安",
      is_self: false,
      timestamp: baseTs + 300,
      text: "群聊场景会展示发送方昵称与独立头像。",
      shard: "message_0.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: "群聊场景会展示发送方昵称与独立头像。",
      },
    },
    {
      local_id: 3,
      server_id: 30_003,
      session_id: sessionId,
      sender_id: "wxid_synthetic_peer_02",
      sender_name: "周默",
      is_self: false,
      timestamp: baseTs + 700,
      text: "以下是上周设计评审纪要。",
      shard: "message_0.db",
      raw_type: 49,
      full_local_type: 81604378673,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "merged_forward",
        title: "上周设计评审纪要",
        truncated_by_depth: false,
        items: [
          {
            sender_name: "林安",
            timestamp_label: "10:00",
            data_type: 1,
            kind: "text",
            summary: "1. 保持 AccountDb 只读连接复用与写前排空。",
            children: [],
          },
          {
            sender_name: "周默",
            timestamp_label: "10:05",
            data_type: 1,
            kind: "text",
            summary: "2. 前端用 BlobUrlPool + 并发队列 4 防内存增长。",
            children: [],
          },
        ],
      },
    },
    {
      local_id: 4,
      server_id: 30_004,
      session_id: sessionId,
      sender_id: "wxid_synthetic_demo_01",
      sender_name: "我",
      is_self: true,
      timestamp: baseTs + 1_100,
      text: "已确认，所有组件在浅色与深色主题下都保持清晰对比度。",
      shard: "message_0.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: "已确认，所有组件在浅色与深色主题下都保持清晰对比度。",
      },
    },
  ];
}

function buildFallbackSessionMessages(sessionId: string): ViewerMessageDto[] {
  const session = SYNTH_SESSIONS.find((s) => s.session_id === sessionId);
  return [
    {
      local_id: 1,
      server_id: 40_001,
      session_id: sessionId,
      sender_id: sessionId,
      sender_name: session?.title ?? sessionId,
      is_self: false,
      timestamp: (session?.last_timestamp ?? 1_764_200_000) - 60,
      text: session?.last_message_preview ?? "合成会话演示消息",
      shard: "message_0.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: session?.last_message_preview ?? "合成会话演示消息",
      },
    },
  ];
}

function buildService01Messages(): ViewerMessageDto[] {
  return [
    {
      local_id: 1,
      server_id: 50_001,
      session_id: "gh_synthetic_service_01",
      sender_id: "gh_synthetic_service_01",
      sender_name: "校虾校园服务",
      is_self: false,
      timestamp: 1_764_319_450,
      text: "订单配送中[加油]，预计 12 分钟送达宿舍楼下。",
      shard: "biz_message_0.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: "订单配送中[加油]，预计 12 分钟送达宿舍楼下。",
      },
    },
    {
      local_id: 2,
      server_id: 50_002,
      session_id: "gh_synthetic_service_01",
      sender_id: "gh_synthetic_service_01",
      sender_name: "校虾校园服务",
      is_self: false,
      timestamp: 1_764_319_500,
      text: "[小程序] 校虾外卖：全天营业商家",
      shard: "biz_message_0.db",
      raw_type: 49,
      full_local_type: 141733920817,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "mini_program",
        card: {
          category: "mini_program",
          title: "校虾外卖：全天营业商家",
          subtitle: "校虾校园服务",
          details: [
            ["appid", "wx34e4dffd9997a9d0"],
            ["pagepath", "pages/shopList/shopList.html?typeId=5443"],
          ],
        },
      },
    },
  ];
}

function buildSubscription01Messages(): ViewerMessageDto[] {
  return [
    {
      local_id: 1,
      server_id: 60_001,
      session_id: "gh_synthetic_sub_01",
      sender_id: "gh_synthetic_sub_01",
      sender_name: "知者科研周刊",
      is_self: false,
      timestamp: 1_764_316_000,
      text: "[链接] 华知大模型 7.0 焕新升级——多模态融合检索实测[旺柴]",
      shard: "biz_message_0.db",
      raw_type: 49,
      full_local_type: 21474836529,
      compress_flag: 4,
      was_zstd_compressed: true,
      content: {
        type: "link",
        title: "华知大模型 7.0 焕新升级——多模态融合检索实测",
        description: "聚焦本地知识库、长文档解析与跨模态检索效果评估。",
        url: "https://example.invalid/articles/hz-7-multimodal",
        source_name: "知者科研周刊",
        card: {
          category: "link",
          title: "华知大模型 7.0 焕新升级——多模态融合检索实测",
          subtitle: "知者科研周刊",
          details: [["链接地址", "https://example.invalid/articles/hz-7-multimodal"]],
        },
      },
    },
  ];
}

const SYNTH_MESSAGES_BY_SESSION: Record<string, ViewerMessageDto[]> = {
  wxid_synthetic_peer_01: buildPeer01Messages(),
  wxid_synthetic_group_01: buildGroup01Messages(),
  gh_synthetic_service_01: buildService01Messages(),
  gh_synthetic_sub_01: buildSubscription01Messages(),
};

export function getSyntheticViewerAccountContext(): ViewerAccountContextDto {
  return {
    account_id: "wxid_synthetic_demo_01",
    wxid: "wxid_synthetic_demo_01",
    display_name: "演示账号 01（合成样本）",
    message_shard_count: 2,
    has_session_db: true,
    has_contact_db: true,
    has_head_image_db: true,
    has_hardlink_db: true,
    has_emoticon_db: true,
    has_media_shards: true,
    has_v2_media_key: true,
    has_emoticon_key: true,
    has_ffmpeg_configured: false,
    ffmpeg_source: "none",
  };
}

export function listSyntheticViewerSessions(
  query: string | null,
): ViewerSessionDto[] {
  const normalized = query?.trim().toLowerCase() ?? "";
  const sorted = [...SYNTH_SESSIONS].sort(
    (a, b) => b.last_timestamp - a.last_timestamp,
  );
  if (!normalized) {
    return sorted;
  }
  return sorted.filter(
    (item) =>
      item.title.toLowerCase().includes(normalized) ||
      item.session_id.toLowerCase().includes(normalized) ||
      (item.last_message_preview?.toLowerCase().includes(normalized) ?? false),
  );
}

export function getSyntheticSessionMessages(
  input: GetSessionMessagesInput,
): ViewerMessagePageDto {
  const allChrono =
    SYNTH_MESSAGES_BY_SESSION[input.session_id] ??
    buildFallbackSessionMessages(input.session_id);

  // 按 (timestamp DESC, local_id DESC, shard DESC) 倒序排列后应用 before 游标
  const descending = [...allChrono].sort((a, b) => {
    if (b.timestamp !== a.timestamp) {
      return b.timestamp - a.timestamp;
    }
    if (b.local_id !== a.local_id) {
      return b.local_id - a.local_id;
    }
    return b.shard.localeCompare(a.shard);
  });

  const before = input.before;
  const filtered = before
    ? descending.filter((msg) => {
        if (msg.timestamp !== before.timestamp) {
          return msg.timestamp < before.timestamp;
        }
        if (msg.local_id !== before.local_id) {
          return msg.local_id < before.local_id;
        }
        return before.shard ? msg.shard < before.shard : false;
      })
    : descending;

  const limit = Math.max(1, Math.min(200, input.limit));
  const slice = filtered.slice(0, limit);
  const hasMore = filtered.length > limit;
  const last = slice.length > 0 ? slice[slice.length - 1] : null;

  return {
    messages: slice,
    next_cursor:
      hasMore && last
        ? {
            timestamp: last.timestamp,
            local_id: last.local_id,
            shard: last.shard,
          }
        : null,
    has_more: hasMore,
  };
}

export function getSyntheticContact(username: string): ContactInfo | null {
  return SYNTH_CONTACTS[username] ?? null;
}

export function getSyntheticAttachmentMetadata(
  md5: string,
): AttachmentMetaDto | null {
  return SYNTH_ATTACHMENTS[md5] ?? null;
}

export function getSyntheticAvatarBytes(username: string): ArrayBuffer {
  const store = getSyntheticBinaryStore();
  const bytes = store.avatars[username];
  if (!bytes) {
    throw {
      code: "MEDIA_NOT_FOUND",
      message: `未找到联系人 ${username} 的本地头像缓存。`,
      hint: "仅显示文字首字母占位头像。",
    } satisfies AppError;
  }
  return bytes.slice().buffer;
}

export function resolveSyntheticViewerImage(
  input: ResolveViewerImageInput,
): ResolvedMediaDto {
  if (input.kind === "emoji") {
    if (input.md5 === SYNTH_MD5.EMOJI_LOCAL) {
      return {
        status: "decoded",
        cache_key: SYNTH_CACHE_KEYS.EMOJI_CACHED,
        mime_type: "image/png",
        cache_hit: true,
        fallback_reason: null,
      };
    }
    return {
      status: "not_found",
      cache_key: null,
      mime_type: null,
      cache_hit: false,
      fallback_reason: "本地不存在该表情缓存，已按零联网规则退化为元数据卡片。",
    };
  }

  if (
    input.md5 === SYNTH_MD5.IMAGE_NORMAL ||
    input.thumb_md5 === SYNTH_MD5.IMAGE_NORMAL ||
    input.record_data_id === "synth_rec_img_01"
  ) {
    return {
      status: "decoded",
      cache_key:
        input.variant === "original"
          ? SYNTH_CACHE_KEYS.IMAGE_NORMAL_ORIGINAL
          : SYNTH_CACHE_KEYS.IMAGE_NORMAL_THUMB,
      mime_type: "image/png",
      cache_hit: input.variant === "thumb",
      fallback_reason: null,
    };
  }

  if (input.md5 === SYNTH_MD5.IMAGE_WXAM_FALLBACK) {
    return {
      status: "fallback_thumbnail",
      cache_key: SYNTH_CACHE_KEYS.IMAGE_WXAM_THUMB,
      mime_type: "image/png",
      cache_hit: true,
      fallback_reason:
        input.variant === "original"
          ? "未配置本机 ffmpeg_path，WxAM (wxgf) 原图已诚实降级展示本地缩略图。"
          : "WxAM (wxgf) 样本：消息流优先使用本地缩略图。",
    };
  }

  return {
    status: "fallback_thumbnail",
    cache_key: null,
    mime_type: null,
    cache_hit: false,
    fallback_reason: "本地磁盘未找到原图与缩略图缓存（离线环境绝不请求微信 CDN）。",
  };
}

export function resolveSyntheticViewerVoice(
  input: ResolveViewerVoiceInput,
): ResolvedMediaDto {
  const isSecond = input.client_msg_id === "synth_voice_02" || input.local_id === 108;
  return {
    status: "decoded",
    cache_key: isSecond
      ? SYNTH_CACHE_KEYS.VOICE_CHIME_2
      : SYNTH_CACHE_KEYS.VOICE_CHIME_1,
    mime_type: "audio/wav",
    cache_hit: false,
    fallback_reason: null,
  };
}

export function getSyntheticCachedMediaBytes(cacheKey: string): ArrayBuffer {
  const store = getSyntheticBinaryStore();
  const entry = store.media[cacheKey];
  if (!entry) {
    throw {
      code: "MEDIA_NOT_FOUND",
      message: `合成媒体缓存中不存在 ${cacheKey}。`,
      hint: "仅用于纯浏览器预览演示。",
    } satisfies AppError;
  }
  return entry.bytes.slice().buffer;
}

const SYNTH_DANGEROUS_EXTS = new Set([
  "exe",
  "msi",
  "bat",
  "cmd",
  "ps1",
  "vbs",
  "js",
  "lnk",
]);

export function resolveSyntheticViewerVideo(
  input: ResolveViewerVideoInput,
): ResolvedVideoDto {
  if (input.md5 === SYNTH_MD5.VIDEO_LOCAL) {
    return {
      status: "fallback_thumbnail",
      stream_url: null,
      mime_type: null,
      file_size: 14_820_000,
      thumb_cache_key: SYNTH_CACHE_KEYS.IMAGE_WXAM_THUMB,
      thumb_mime_type: "image/png",
      reason:
        "纯浏览器预览模式无本地盘符视频流，已展示合成视频缩略图；桌面版可通过 chatfolio-media:// Range 流式播放与拖动进度条。",
    };
  }
  return {
    status: "not_found",
    stream_url: null,
    mime_type: null,
    file_size: null,
    thumb_cache_key: null,
    thumb_mime_type: null,
    reason: "本地未找到该视频文件与缩略图（纯离线只读，不请求远端视频）。",
  };
}

export function resolveSyntheticViewerAttachment(
  input: ResolveViewerAttachmentInput,
): ResolvedAttachmentDto {
  const matched =
    input.md5 && SYNTH_ATTACHMENTS[input.md5]
      ? SYNTH_ATTACHMENTS[input.md5]
      : null;
  const displayName =
    input.file_name?.trim() || matched?.file_name || "ChatFolio_合成附件.pdf";
  const ext = displayName.includes(".")
    ? displayName.split(".").pop()?.toLowerCase() ?? null
    : null;
  const blocked = !ext || SYNTH_DANGEROUS_EXTS.has(ext);
  return {
    exists_locally: Boolean(matched || input.file_name),
    file_name: displayName,
    relative_path: matched?.relative_path ?? `msg/file/2026-11/${displayName}`,
    file_size: matched?.file_size ?? 24_576,
    extension: ext,
    can_direct_open: !blocked,
    open_block_reason: blocked
      ? `安全拦截：可执行或未知扩展名 \`.${ext ?? "none"}\` 禁止直接打开。`
      : null,
  };
}

export function revealSyntheticViewerAttachment(
  input: ResolveViewerAttachmentInput,
): AttachmentActionResult {
  const name = input.file_name?.trim() || "合成附件";
  return {
    ok: true,
    message: `浏览器预览模式模拟：将在系统资源管理器选中 ${name}（桌面端实际拉起 explorer.exe /select）。`,
  };
}

export function openSyntheticViewerAttachment(
  input: ResolveViewerAttachmentInput,
): AttachmentActionResult {
  const resolved = resolveSyntheticViewerAttachment(input);
  if (!resolved.can_direct_open) {
    throw {
      code: "INVALID_ARGUMENT",
      message:
        resolved.open_block_reason ?? "安全拦截：禁止直接打开高风险可执行文件。",
      hint: "请改用资源管理器定位或另存副本查看。",
    } satisfies AppError;
  }
  return {
    ok: true,
    message: `浏览器预览模式模拟：已由系统默认程序打开 ${resolved.file_name}。`,
  };
}

export function saveSyntheticViewerAttachmentAs(
  input: SaveViewerAttachmentInput,
): SaveCachedMediaResult {
  const fileName =
    input.suggested_file_name?.trim() ||
    input.file_name?.trim() ||
    "ChatFolio_合成附件.pdf";
  return {
    saved: true,
    cancelled: false,
    saved_path: fileName,
    byte_len: 20_480,
  };
}

let syntheticLiveMessageSeq = 0;

const SYNTH_LIVE_MESSAGE_TEMPLATES: readonly string[] = [
  "实时同步消息：已通过只读 WAL 增量帧无感追加，不打断语音播放与大图预览。",
  "状态检查通过：媒体缓存池与当前视口滚动锚点均保持稳定[强]。",
  "提示：向上翻看历史消息时，新消息会收束在底部「有 N 条新消息」胶囊中。",
];

/**
 * 仅在纯浏览器预览模式（`!isDesktopHost()`）下使用，向指定 `wxid_synthetic_*` 会话追加一条合成实时消息。
 */
export function appendSyntheticLiveMessage(targetSessionId?: string | null): {
  sessionId: string;
  message: ViewerMessageDto;
} {
  const requested = targetSessionId?.trim();
  const targetSession =
    (requested
      ? SYNTH_SESSIONS.find((item) => item.session_id === requested)
      : undefined) ?? SYNTH_SESSIONS[0];

  const sessionId = targetSession.session_id;
  if (!SYNTH_MESSAGES_BY_SESSION[sessionId]) {
    SYNTH_MESSAGES_BY_SESSION[sessionId] = buildFallbackSessionMessages(sessionId);
  }

  const list = SYNTH_MESSAGES_BY_SESSION[sessionId];
  let maxTimestamp = targetSession.last_timestamp;
  let maxLocalId = 200;
  let maxServerId = 70_000;
  for (const item of list) {
    if (item.timestamp > maxTimestamp) {
      maxTimestamp = item.timestamp;
    }
    if (item.local_id >= maxLocalId) {
      maxLocalId = item.local_id;
    }
    if (item.server_id >= maxServerId) {
      maxServerId = item.server_id;
    }
  }

  syntheticLiveMessageSeq += 1;
  const nowUnix = Math.floor(Date.now() / 1000);
  const nextTimestamp = Math.max(nowUnix, maxTimestamp + 1);
  const nextLocalId = maxLocalId + 1;
  const nextServerId = maxServerId + 1;

  const isGroup = targetSession.is_group;
  const senderId = isGroup ? "wxid_synthetic_peer_02" : sessionId;
  const senderName = isGroup
    ? "周默"
    : sessionId === "wxid_synthetic_peer_01"
      ? "林安"
      : targetSession.title;

  const useImageSample = syntheticLiveMessageSeq % 4 === 0;
  let newMessage: ViewerMessageDto;
  let preview: string;

  if (useImageSample) {
    preview = isGroup ? `${senderName}: [图片]` : "[图片]";
    newMessage = {
      local_id: nextLocalId,
      server_id: nextServerId,
      session_id: sessionId,
      sender_id: senderId,
      sender_name: senderName,
      is_self: false,
      timestamp: nextTimestamp,
      text: "[图片]",
      shard: "message_1.db",
      raw_type: 3,
      full_local_type: 3,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "image",
        md5: SYNTH_MD5.IMAGE_NORMAL,
        length: 428_910,
        thumb_length: 24_600,
      },
    };
  } else {
    const template =
      SYNTH_LIVE_MESSAGE_TEMPLATES[
        (syntheticLiveMessageSeq - 1) % SYNTH_LIVE_MESSAGE_TEMPLATES.length
      ];
    const bodyText = `#${syntheticLiveMessageSeq} ${template}`;
    preview = isGroup ? `${senderName}: ${bodyText}` : bodyText;
    newMessage = {
      local_id: nextLocalId,
      server_id: nextServerId,
      session_id: sessionId,
      sender_id: senderId,
      sender_name: senderName,
      is_self: false,
      timestamp: nextTimestamp,
      text: bodyText,
      shard: "message_1.db",
      raw_type: 1,
      full_local_type: 1,
      compress_flag: 0,
      was_zstd_compressed: false,
      content: {
        type: "text",
        text: bodyText,
      },
    };
  }

  list.push(newMessage);
  targetSession.last_timestamp = nextTimestamp;
  targetSession.last_message_preview = preview;
  targetSession.unread_count = (targetSession.unread_count ?? 0) + 1;

  return {
    sessionId,
    message: newMessage,
  };
}
