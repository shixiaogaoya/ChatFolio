import type {
  AnnualReportDataDto,
  AnnualReportExportReportDto,
  AnnualReportQueryInput,
  ExportAnnualReportHtmlInput,
} from "@/lib/tauri";

const DEMO_ACCOUNT_ID = "wxid_synthetic_self_0001";

export function buildSyntheticAnnualReport(
  input: AnnualReportQueryInput = {},
): AnnualReportDataDto {
  const currentYear = new Date().getFullYear();
  const year = input.year ?? currentYear;
  const peerId = input.peer_session_id?.trim() || null;
  const isDuo = Boolean(peerId);

  const peerTitle =
    peerId === "wxid_synthetic_alice"
      ? "Alice（研发搭档 · 合成）"
      : peerId === "10001@chatroom"
        ? "ChatFolio 技术评审群（合成）"
        : peerId === "wxid_synthetic_bob"
          ? "Bob（产品设计 · 合成）"
          : peerId;

  const monthlyFactor =
    year === currentYear ? 1 : year === currentYear - 1 ? 0.85 : 0.72;
  const modeScale = isDuo ? 0.45 : 1;
  const s = (n: number) => Math.max(0, Math.round(n * monthlyFactor * modeScale));

  const monthCounts = [
    s(210),
    s(185),
    s(290),
    s(310),
    s(340),
    s(410),
    s(460),
    s(520),
    s(610),
    s(730),
    s(890),
    s(420),
  ];

  const monthlyTrend = monthCounts.map((tot, idx) => {
    const sent = Math.round(tot * (isDuo ? 0.52 : 0.48));
    return {
      month: `${year}-${String(idx + 1).padStart(2, "0")}`,
      total: tot,
      sent,
      received: Math.max(0, tot - sent),
    };
  });

  const total = monthlyTrend.reduce((acc, m) => acc + m.total, 0);
  const sent = monthlyTrend.reduce((acc, m) => acc + m.sent, 0);
  const received = monthlyTrend.reduce((acc, m) => acc + m.received, 0);

  return {
    mode: isDuo ? "duo" : "personal",
    year,
    available_years: [currentYear, currentYear - 1, currentYear - 2],
    account_id: input.account_id?.trim() || DEMO_ACCOUNT_ID,
    self_display_name: "我（合成账号）",
    peer_session_id: peerId,
    peer_title: peerTitle,
    peer_is_group: Boolean(peerId?.endsWith("@chatroom")),
    total_messages: total,
    sent_messages: sent,
    received_messages: received,
    system_messages: s(28),
    sent_ratio_x10: sent + received > 0 ? Math.round((sent * 1000) / (sent + received)) : 0,
    active_days: isDuo ? s(92) : s(168),
    total_text_chars: s(84200),
    active_sessions: isDuo ? 1 : 3,
    longest_streak_days: isDuo ? 14 : 21,
    longest_streak_start: `${year}-10-08`,
    longest_streak_end: `${year}-10-28`,
    busiest_day: {
      date: `${year}-11-11`,
      count: s(164),
    },
    busiest_month: monthlyTrend[10] ?? null,
    schedule: {
      earliest_message: {
        date: `${year}-07-19`,
        time_hms: "06:12:08",
        sender_name: isDuo ? (peerTitle ?? "Alice") : "Alice（研发搭档）",
        is_self: false,
        session_title: peerTitle ?? "Alice（研发搭档）",
        snippet: "早安 [微笑] 今天早上顺路买咖啡吗？",
      },
      latest_night_message: {
        date: `${year}-11-11`,
        time_hms: "02:18:45",
        sender_name: "我（合成账号）",
        is_self: true,
        session_title: peerTitle ?? "Alice（研发搭档）",
        snippet: "刚刚跑完离线导出全套测试，晚安 [Doge]",
      },
      morning_count: s(740),
      afternoon_count: s(1320),
      evening_count: s(1980),
      late_night_count: s(480),
      chronotype_label: "晚间陪伴型",
      chronotype_desc: "主要对话集中在 18:00–22:59，下班放学后的松弛时刻最爱畅聊。",
      hourly_totals: [
        18, 12, 8, 2, 1, 3, 14, 42, 128, 210, 260, 212, 175, 224, 290, 315, 286,
        245, 210, 295, 420, 485, 360, 140,
      ].map((n) => s(n)),
    },
    persona: {
      title: isDuo ? "长情默契拍档" : "高能社交观察家",
      summary: isDuo
        ? `${year} 年里与 ${peerTitle ?? "TA"} 共留下 ${total} 条对话，跨越 ${s(92)} 个活跃日，彼此主动开启对话节奏十分默契。`
        : `${year} 年累计交流 ${total} 条消息，最长连续沟通 ${isDuo ? 14 : 21} 天，作息倾向「晚间陪伴型」。`,
    },
    first_message_of_year: {
      date: `${year}-01-01`,
      time_hms: "08:30:12",
      sender_name: "我（合成账号）",
      is_self: true,
      session_title: peerTitle ?? "Alice（研发搭档）",
      snippet: "新年快乐 [庆祝] 新的一年继续一起做有趣的项目！",
    },
    last_message_of_year: {
      date: `${year}-12-01`,
      time_hms: "21:44:05",
      sender_name: isDuo ? (peerTitle ?? "Alice") : "Bob（产品设计）",
      is_self: false,
      session_title: peerTitle ?? "Bob（产品设计）",
      snippet: "这份年度报告效果很不错，周末见 [微笑]",
    },
    monthly_trend: monthlyTrend,
    top_contacts: isDuo
      ? []
      : [
          {
            session_id: "wxid_synthetic_alice",
            title: "Alice（研发搭档 · 合成）",
            is_group: false,
            total_messages: s(1842),
            sent_messages: s(936),
            received_messages: s(906),
            active_days: s(92),
            last_timestamp: 1764604000,
          },
          {
            session_id: "10001@chatroom",
            title: "ChatFolio 技术评审群（合成）",
            is_group: true,
            total_messages: s(1215),
            sent_messages: s(348),
            received_messages: s(867),
            active_days: s(64),
            last_timestamp: 1764598000,
          },
          {
            session_id: "wxid_synthetic_bob",
            title: "Bob（产品设计 · 合成）",
            is_group: false,
            total_messages: s(684),
            sent_messages: s(352),
            received_messages: s(332),
            active_days: s(48),
            last_timestamp: 1764500000,
          },
        ],
    media_distribution: [
      { kind_key: "text", label: "文本消息", count: Math.max(1, total - s(480)), percent_x10: 882 },
      { kind_key: "image", label: "图片", count: s(230), percent_x10: 61 },
      { kind_key: "emoji", label: "自定义表情", count: s(118), percent_x10: 31 },
      { kind_key: "voice", label: "语音", count: s(74), percent_x10: 15 },
      { kind_key: "file", label: "文件附件", count: s(58), percent_x10: 11 },
    ],
    annual_keywords: [
      { word: "数据备份", count: s(146), weight: 100 },
      { word: "项目进度", count: s(118), weight: 84 },
      { word: "周末", count: s(92), weight: 69 },
      { word: "前端开发", count: s(84), weight: 64 },
      { word: "咖啡", count: s(76), weight: 58 },
      { word: "架构", count: s(64), weight: 50 },
      { word: "测试", count: s(58), weight: 46 },
      { word: "火锅", count: s(49), weight: 40 },
    ],
    top_emoticons: [
      { word: "[微笑]", count: s(92), weight: 100 },
      { word: "[捂脸]", count: s(74), weight: 82 },
      { word: "[Doge]", count: s(58), weight: 66 },
      { word: "[赞]", count: s(46), weight: 54 },
      { word: "[笑哭]", count: s(33), weight: 40 },
    ],
    duo_metrics: isDuo
      ? {
          self_initiated_days: s(48),
          peer_initiated_days: s(44),
          mutual_active_days: s(78),
          self_avg_chars: 18,
          peer_avg_chars: 21,
          longest_single_day_count: s(164),
          longest_single_day_date: `${year}-11-11`,
        }
      : null,
    cancelled: false,
  };
}

export function runSyntheticAnnualReportExport(
  input: ExportAnnualReportHtmlInput,
): AnnualReportExportReportDto {
  const report = buildSyntheticAnnualReport(input);
  const modeSlug = report.mode === "duo" ? "duo" : "personal";
  const dir = input.output_dir.trim() || "D:\\ChatFolioExports\\annual-demo";
  return {
    output_dir: dir,
    html_path: `${dir.replace(/[\\/]+$/, "")}\\annual-report-${report.year}-${modeSlug}.html`,
    year: report.year,
    mode: report.mode,
    total_messages: report.total_messages,
    byte_len: 18_432,
  };
}
