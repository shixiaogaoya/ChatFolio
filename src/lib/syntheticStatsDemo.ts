import type { ChatStatsQueryInput, ChatStatsReportDto } from "@/lib/tauri";

const DEMO_ACCOUNT_ID = "wxid_synthetic_self_0001";

const DEMO_CONTACTS = [
  {
    session_id: "wxid_synthetic_alice",
    title: "Alice（研发搭档 · 合成）",
    is_group: false,
    total_messages: 1842,
    sent_messages: 936,
    received_messages: 906,
    active_days: 92,
    last_timestamp: 1764604000,
  },
  {
    session_id: "10001@chatroom",
    title: "ChatFolio 技术评审群（合成）",
    is_group: true,
    total_messages: 1215,
    sent_messages: 348,
    received_messages: 867,
    active_days: 64,
    last_timestamp: 1764598000,
  },
  {
    session_id: "wxid_synthetic_bob",
    title: "Bob（产品设计 · 合成）",
    is_group: false,
    total_messages: 684,
    sent_messages: 352,
    received_messages: 332,
    active_days: 48,
    last_timestamp: 1764500000,
  },
];

const DEMO_HEATMAP: number[][] = [
  [8, 3, 1, 0, 0, 0, 2, 9, 28, 52, 64, 48, 31, 44, 59, 61, 55, 48, 37, 46, 72, 81, 63, 24],
  [5, 2, 0, 0, 0, 1, 3, 11, 34, 57, 71, 51, 35, 49, 66, 68, 53, 44, 39, 52, 79, 86, 58, 22],
  [6, 1, 0, 0, 0, 1, 2, 10, 31, 49, 62, 46, 33, 41, 57, 63, 52, 42, 40, 58, 84, 92, 61, 19],
  [7, 2, 1, 0, 0, 0, 3, 12, 29, 54, 68, 49, 30, 46, 55, 60, 54, 47, 45, 55, 76, 85, 67, 26],
  [9, 4, 1, 0, 0, 1, 2, 8, 26, 48, 59, 45, 36, 43, 54, 58, 51, 49, 52, 63, 88, 96, 74, 38],
  [18, 9, 3, 1, 0, 0, 1, 4, 12, 27, 42, 51, 44, 38, 45, 49, 46, 44, 50, 59, 73, 78, 69, 41],
  [16, 7, 2, 0, 0, 0, 1, 3, 10, 24, 38, 47, 41, 35, 40, 44, 43, 42, 48, 61, 75, 82, 64, 29],
];

const DEMO_WORD_CLOUD = [
  { word: "数据备份", count: 146, weight: 100 },
  { word: "项目进度", count: 118, weight: 84 },
  { word: "前端开发", count: 96, weight: 71 },
  { word: "需求评审", count: 84, weight: 64 },
  { word: "聊天记录", count: 78, weight: 60 },
  { word: "架构", count: 67, weight: 53 },
  { word: "测试", count: 62, weight: 50 },
  { word: "咖啡", count: 55, weight: 46 },
  { word: "周末", count: 48, weight: 41 },
  { word: "火锅", count: 42, weight: 37 },
  { word: "性能优化", count: 38, weight: 34 },
  { word: "rust", count: 36, weight: 32 },
  { word: "tauri", count: 33, weight: 30 },
  { word: "早安", count: 31, weight: 28 },
  { word: "晚安", count: 29, weight: 26 },
  { word: "电影", count: 24, weight: 22 },
  { word: "笔记", count: 21, weight: 19 },
  { word: "导出", count: 19, weight: 17 },
];

const DEMO_EMOTICONS = [
  { word: "[微笑]", count: 92, weight: 100 },
  { word: "[捂脸]", count: 74, weight: 82 },
  { word: "[Doge]", count: 58, weight: 66 },
  { word: "[赞]", count: 46, weight: 54 },
  { word: "[吃瓜]", count: 33, weight: 41 },
  { word: "[笑哭]", count: 28, weight: 35 },
];

export const SYNTHETIC_STATS_SESSIONS = DEMO_CONTACTS.map((item) => ({
  session_id: item.session_id,
  title: item.title,
  is_group: item.is_group,
}));

export function buildSyntheticChatStats(
  accountId?: string | null,
  query?: ChatStatsQueryInput,
): ChatStatsReportDto {
  const selectedId = query?.session_ids?.[0] ?? null;
  const contacts = selectedId
    ? DEMO_CONTACTS.filter((c) => c.session_id === selectedId)
    : DEMO_CONTACTS;

  const scale = selectedId === "wxid_synthetic_alice" ? 0.5 : selectedId ? 0.32 : 1;
  const scaleNum = (val: number) => Math.max(0, Math.round(val * scale));

  const sent = contacts.reduce((acc, c) => acc + c.sent_messages, 0);
  const received = contacts.reduce((acc, c) => acc + c.received_messages, 0);
  const system = scaleNum(38);
  const total = sent + received + system;
  const heatmap = DEMO_HEATMAP.map((row) => row.map((v) => scaleNum(v)));
  const heatmapMax = Math.max(1, ...heatmap.flat());
  const hourlyTotals = Array.from({ length: 24 }, (_, hour) =>
    heatmap.reduce((acc, row) => acc + (row[hour] ?? 0), 0),
  );
  const weekdayTotals = heatmap.map((row) => row.reduce((acc, v) => acc + v, 0));

  const mediaRaw = [
    { kind_key: "text", label: "文本消息", count: Math.max(1, total - scaleNum(510)) },
    { kind_key: "image", label: "图片", count: scaleNum(245) },
    { kind_key: "emoji", label: "自定义表情", count: scaleNum(118) },
    { kind_key: "voice", label: "语音", count: scaleNum(64) },
    { kind_key: "file", label: "文件附件", count: scaleNum(39) },
    { kind_key: "quote", label: "引用回复", count: scaleNum(26) },
    { kind_key: "video", label: "视频", count: scaleNum(18) },
  ];
  const mediaTotal = Math.max(1, mediaRaw.reduce((acc, m) => acc + m.count, 0));

  return {
    account_id: accountId?.trim() || DEMO_ACCOUNT_ID,
    overview: {
      total_messages: total,
      sent_messages: sent,
      received_messages: received,
      system_messages: system,
      sent_ratio_x10: sent + received > 0 ? Math.round((sent * 1000) / (sent + received)) : 0,
      active_sessions: contacts.length,
      direct_sessions: contacts.filter((c) => !c.is_group).length,
      group_sessions: contacts.filter((c) => c.is_group).length,
      active_days: contacts.reduce((acc, c) => Math.max(acc, c.active_days), 0),
      total_text_chars: scaleNum(68420),
      first_timestamp: 1748707200,
      last_timestamp: 1764604000,
      first_date: "2025-06-01",
      last_date: "2025-12-01",
      peak_hour: 21,
      peak_weekday: 4,
    },
    streaks: {
      longest_streak_days: scaleNum(18) || 5,
      longest_streak_start: "2025-10-08",
      longest_streak_end: "2025-10-25",
      current_streak_days: scaleNum(9) || 3,
      current_streak_start: "2025-11-23",
      current_streak_end: "2025-12-01",
      busiest_day: {
        date: "2025-11-11",
        count: scaleNum(164),
      },
    },
    heatmap_24x7: heatmap,
    heatmap_max: heatmapMax,
    hourly_totals: hourlyTotals,
    weekday_totals: weekdayTotals,
    top_contacts: contacts,
    top_group_members:
      selectedId && !contacts[0]?.is_group
        ? []
        : [
            {
              session_id: "10001@chatroom",
              session_title: "ChatFolio 技术评审群（合成）",
              sender_id: "wxid_synthetic_alice",
              sender_name: "Alice（合成）",
              is_self: false,
              message_count: 468,
              text_chars: 11240,
              group_share_x10: 385,
            },
            {
              session_id: "10001@chatroom",
              session_title: "ChatFolio 技术评审群（合成）",
              sender_id: DEMO_ACCOUNT_ID,
              sender_name: "我（合成账号）",
              is_self: true,
              message_count: 348,
              text_chars: 8910,
              group_share_x10: 286,
            },
            {
              session_id: "10001@chatroom",
              session_title: "ChatFolio 技术评审群（合成）",
              sender_id: "wxid_synthetic_bob",
              sender_name: "Bob（合成）",
              is_self: false,
              message_count: 294,
              text_chars: 6430,
              group_share_x10: 242,
            },
          ],
    monthly_trend: [
      { month: "2025-07", total: scaleNum(410), sent: scaleNum(198), received: scaleNum(212) },
      { month: "2025-08", total: scaleNum(560), sent: scaleNum(272), received: scaleNum(288) },
      { month: "2025-09", total: scaleNum(690), sent: scaleNum(325), received: scaleNum(365) },
      { month: "2025-10", total: scaleNum(820), sent: scaleNum(392), received: scaleNum(428) },
      { month: "2025-11", total: scaleNum(940), sent: scaleNum(460), received: scaleNum(480) },
      { month: "2025-12", total: scaleNum(321), sent: scaleNum(158), received: scaleNum(163) },
    ],
    media_distribution: mediaRaw.map((m) => ({
      ...m,
      percent_x10: Math.round((m.count * 1000) / mediaTotal),
    })),
    word_cloud: DEMO_WORD_CLOUD.map((w) => ({ ...w, count: Math.max(1, scaleNum(w.count)) })),
    top_emoticons: DEMO_EMOTICONS.map((e) => ({ ...e, count: Math.max(1, scaleNum(e.count)) })),
    cancelled: false,
  };
}
