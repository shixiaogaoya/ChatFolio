//! 纯离线个人与双人年度报告生成引擎（东八区作息画像、年度关键词、12 月趋势与互动指标）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};

use crate::analytics::{
    ContactInteractionRank, DailyMessageCount, MediaKindStat, MonthlyMessageTrend, Utc8Parts,
    WordCloudEntry, build_media_distribution, build_weighted_entries, compute_per_mille,
    compute_streaks, extract_clean_stats_text, extract_wechat_emoticon_tokens,
    format_days_since_epoch, is_cancelled, split_utc8_parts, tokenize_for_wordcloud,
};
use crate::error::DbError;
use crate::fts::message_kind_key;
use crate::model::{ChatSession, MessageKind, RichMessageRecord, SessionKind, TimelineCursor};
use crate::reader::AccountDb;

const ANNUAL_PAGE_SIZE: usize = 500;
const ANNUAL_TOP_CONTACTS: usize = 10;
const ANNUAL_TOP_WORDS: usize = 40;
const ANNUAL_TOP_EMOTICONS: usize = 16;
const MAX_SNIPPET_CHARS: usize = 80;

/// 年度报告模式（个人全量汇总 / 双人或指定会话互动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnualReportMode {
    #[default]
    Personal,
    Duo,
}

/// 年度报告查询参数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnualReportQuery {
    pub year: Option<i32>,
    pub peer_session_id: Option<String>,
    pub include_folded_groups: bool,
}

/// 年度代表性高光消息摘要（严格脱敏并截断）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnualHighlightMessage {
    pub date: String,
    pub time_hms: String,
    pub sender_name: String,
    pub is_self: bool,
    pub session_title: String,
    pub snippet: String,
}

/// 东八区早晚聊天作息画像。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleProfile {
    pub earliest_message: Option<AnnualHighlightMessage>,
    pub latest_night_message: Option<AnnualHighlightMessage>,
    pub morning_count: u64,
    pub afternoon_count: u64,
    pub evening_count: u64,
    pub late_night_count: u64,
    pub chronotype_label: String,
    pub chronotype_desc: String,
    pub hourly_totals: Vec<u64>,
}

/// 年度互动人格画像。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionPersona {
    pub title: String,
    pub summary: String,
}

/// 双人年度互动专项统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuoInteractionMetrics {
    pub self_initiated_days: u32,
    pub peer_initiated_days: u32,
    pub mutual_active_days: u32,
    pub self_avg_chars: u32,
    pub peer_avg_chars: u32,
    pub longest_single_day_count: u64,
    pub longest_single_day_date: Option<String>,
}

/// 完整离线年度报告 DTO（可直接用于前端渲染与静态 HTML 分享导出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnualReportData {
    pub mode: AnnualReportMode,
    pub year: i32,
    pub available_years: Vec<i32>,
    pub account_id: String,
    pub self_display_name: String,
    pub peer_session_id: Option<String>,
    pub peer_title: Option<String>,
    pub peer_is_group: bool,
    pub total_messages: u64,
    pub sent_messages: u64,
    pub received_messages: u64,
    pub system_messages: u64,
    pub sent_ratio_x10: u32,
    pub active_days: usize,
    pub total_text_chars: u64,
    pub active_sessions: usize,
    pub longest_streak_days: u32,
    pub longest_streak_start: Option<String>,
    pub longest_streak_end: Option<String>,
    pub busiest_day: Option<DailyMessageCount>,
    pub busiest_month: Option<MonthlyMessageTrend>,
    pub schedule: ScheduleProfile,
    pub persona: InteractionPersona,
    pub first_message_of_year: Option<AnnualHighlightMessage>,
    pub last_message_of_year: Option<AnnualHighlightMessage>,
    pub monthly_trend: Vec<MonthlyMessageTrend>,
    pub top_contacts: Vec<ContactInteractionRank>,
    pub media_distribution: Vec<MediaKindStat>,
    pub annual_keywords: Vec<WordCloudEntry>,
    pub top_emoticons: Vec<WordCloudEntry>,
    pub duo_metrics: Option<DuoInteractionMetrics>,
    pub cancelled: bool,
}

#[derive(Default)]
struct DayInitiatorTracker {
    first_ts: i64,
    first_is_self: bool,
    has_self: bool,
    has_peer: bool,
    total_non_sys: u64,
}

struct SessionYearAgg {
    session_id: String,
    title: String,
    is_group: bool,
    total: u64,
    sent: u64,
    received: u64,
    days: BTreeSet<i64>,
    last_ts: i64,
}

struct AnnualAccumulator {
    total_messages: u64,
    sent_messages: u64,
    received_messages: u64,
    system_messages: u64,
    total_text_chars: u64,
    self_text_chars: u64,
    peer_text_chars: u64,
    hourly: [u64; 24],
    morning_count: u64,
    afternoon_count: u64,
    evening_count: u64,
    late_night_count: u64,
    daily_counts: BTreeMap<i64, u64>,
    day_trackers: BTreeMap<i64, DayInitiatorTracker>,
    monthly: [MonthlyAcc; 12],
    kind_counts: HashMap<&'static str, u64>,
    word_counts: HashMap<String, u64>,
    emoticon_counts: HashMap<String, u64>,
    session_ranks: Vec<SessionYearAgg>,
    earliest_cand: Option<(usize, i64, AnnualHighlightMessage)>,
    latest_cand: Option<(usize, i64, AnnualHighlightMessage)>,
    first_msg: Option<(i64, i64, AnnualHighlightMessage)>,
    last_msg: Option<(i64, i64, AnnualHighlightMessage)>,
}

#[derive(Default, Clone, Copy)]
struct MonthlyAcc {
    total: u64,
    sent: u64,
    received: u64,
}

impl AnnualAccumulator {
    fn new() -> Self {
        Self {
            total_messages: 0,
            sent_messages: 0,
            received_messages: 0,
            system_messages: 0,
            total_text_chars: 0,
            self_text_chars: 0,
            peer_text_chars: 0,
            hourly: [0; 24],
            morning_count: 0,
            afternoon_count: 0,
            evening_count: 0,
            late_night_count: 0,
            daily_counts: BTreeMap::new(),
            day_trackers: BTreeMap::new(),
            monthly: [MonthlyAcc::default(); 12],
            kind_counts: HashMap::new(),
            word_counts: HashMap::new(),
            emoticon_counts: HashMap::new(),
            session_ranks: Vec::new(),
            earliest_cand: None,
            latest_cand: None,
            first_msg: None,
            last_msg: None,
        }
    }

    fn ingest(
        &mut self,
        rich: &RichMessageRecord,
        parts: Utc8Parts,
        sess_agg: &mut SessionYearAgg,
        session_title: &str,
    ) {
        let rec = &rich.record;
        let is_system = matches!(rec.kind, MessageKind::System);

        self.total_messages += 1;
        sess_agg.total += 1;
        if rec.timestamp > sess_agg.last_ts {
            sess_agg.last_ts = rec.timestamp;
        }
        sess_agg.days.insert(parts.days_since_epoch);
        *self.daily_counts.entry(parts.days_since_epoch).or_insert(0) += 1;
        *self.kind_counts.entry(message_kind_key(rec.kind)).or_insert(0) += 1;

        self.hourly[parts.hour] += 1;
        match parts.hour {
            6..=11 => self.morning_count += 1,
            12..=17 => self.afternoon_count += 1,
            18..=22 => self.evening_count += 1,
            _ => self.late_night_count += 1,
        }

        let month_idx = usize::try_from(parts.month.saturating_sub(1)).unwrap_or(0).min(11);
        self.monthly[month_idx].total += 1;

        let clean_text = extract_clean_stats_text(rich);
        let char_len = u64::try_from(clean_text.chars().count()).unwrap_or(0);
        self.total_text_chars += char_len;

        if is_system {
            self.system_messages += 1;
        } else if rec.is_self {
            self.sent_messages += 1;
            sess_agg.sent += 1;
            self.self_text_chars += char_len;
            self.monthly[month_idx].sent += 1;
        } else {
            self.received_messages += 1;
            sess_agg.received += 1;
            self.peer_text_chars += char_len;
            self.monthly[month_idx].received += 1;
        }

        for emo in extract_wechat_emoticon_tokens(&clean_text) {
            *self.emoticon_counts.entry(emo).or_insert(0) += 1;
        }
        for tok in tokenize_for_wordcloud(&clean_text) {
            *self.word_counts.entry(tok).or_insert(0) += 1;
        }

        if !is_system {
            self.update_highlights(rich, parts, session_title, &clean_text);
            self.update_day_tracker(parts.days_since_epoch, rec.timestamp, rec.is_self);
        }
    }

    fn update_highlights(
        &mut self,
        rich: &RichMessageRecord,
        parts: Utc8Parts,
        session_title: &str,
        clean_text: &str,
    ) {
        let rec = &rich.record;
        let highlight = build_highlight(rich, parts, session_title, clean_text);
        if self.first_msg.as_ref().is_none_or(|(ts, lid, _)| {
            (rec.timestamp, rec.local_id) < (*ts, *lid)
        }) {
            self.first_msg = Some((rec.timestamp, rec.local_id, highlight.clone()));
        }
        if self.last_msg.as_ref().is_none_or(|(ts, lid, _)| {
            (rec.timestamp, rec.local_id) > (*ts, *lid)
        }) {
            self.last_msg = Some((rec.timestamp, rec.local_id, highlight.clone()));
        }

        // 清晨最早消息：05:00..=11:59
        if (5..12).contains(&parts.hour)
            && self
                .earliest_cand
                .as_ref()
                .is_none_or(|(best_sec, best_ts, _)| {
                    (parts.sec_of_day, rec.timestamp) < (*best_sec, *best_ts)
                })
        {
            self.earliest_cand = Some((parts.sec_of_day, rec.timestamp, highlight.clone()));
        }

        // 深夜最晚消息：22:00..=04:59，以 05:00 为睡眠日切分点
        if parts.hour >= 22 || parts.hour < 5 {
            let night_order = (parts.sec_of_day + 86_400 - 5 * 3600) % 86_400;
            if self
                .latest_cand
                .as_ref()
                .is_none_or(|(best_ord, best_ts, _)| {
                    (night_order, rec.timestamp) > (*best_ord, *best_ts)
                })
            {
                self.latest_cand = Some((night_order, rec.timestamp, highlight));
            }
        }
    }

    fn update_day_tracker(&mut self, day_idx: i64, ts: i64, is_self: bool) {
        let entry = self.day_trackers.entry(day_idx).or_insert(DayInitiatorTracker {
            first_ts: ts,
            first_is_self: is_self,
            has_self: false,
            has_peer: false,
            total_non_sys: 0,
        });
        if ts < entry.first_ts {
            entry.first_ts = ts;
            entry.first_is_self = is_self;
        }
        if is_self {
            entry.has_self = true;
        } else {
            entry.has_peer = true;
        }
        entry.total_non_sys += 1;
    }
}

/// 将年度报告序列化为格式化 JSON 字符串（供 CLI `--json` 使用）。
pub fn format_annual_report_json(report: &AnnualReportData) -> Result<String, DbError> {
    Ok(serde_json::to_string_pretty(report)?)
}

fn current_utc8_year() -> i32 {
    let Ok(dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return 2026;
    };
    let Ok(secs) = i64::try_from(dur.as_secs()) else {
        return 2026;
    };
    split_utc8_parts(secs)
        .and_then(|parts| i32::try_from(parts.year).ok())
        .unwrap_or(2026)
}

/// 在严格只读与零网络请求的前提下生成个人（全账号）或双人（指定对象）年度报告。
pub fn compute_annual_report(
    db: &AccountDb,
    query: &AnnualReportQuery,
    cancel: Option<&AtomicBool>,
) -> Result<AnnualReportData, DbError> {
    if let Some(y) = query.year
        && !(1970..=9999).contains(&y)
    {
        return Err(DbError::InvalidArgument(format!(
            "年份 `{y}` 超出支持范围 (1970..=9999)"
        )));
    }

    let peer_trimmed = query
        .peer_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mode = if peer_trimmed.is_some() {
        AnnualReportMode::Duo
    } else {
        AnnualReportMode::Personal
    };

    let all_sessions = db.list_sessions()?;
    let target_sessions = filter_target_sessions(&all_sessions, peer_trimmed, query.include_folded_groups)?;
    let (available_years, scan_cancelled) = collect_available_years(db, &target_sessions, cancel)?;

    let target_year = query
        .year
        .or_else(|| available_years.first().copied())
        .unwrap_or_else(current_utc8_year);

    if scan_cancelled {
        return Ok(build_empty_cancelled_report(
            db,
            mode,
            target_year,
            available_years,
            peer_trimmed,
            &target_sessions,
        ));
    }

    let mut acc = AnnualAccumulator::new();
    let mut cancelled = false;

    for sess in &target_sessions {
        if is_cancelled(cancel) {
            cancelled = true;
            break;
        }
        let mut sess_agg = SessionYearAgg {
            session_id: sess.session_id.clone(),
            title: sess.title.clone(),
            is_group: sess.is_group,
            total: 0,
            sent: 0,
            received: 0,
            days: BTreeSet::new(),
            last_ts: 0,
        };
        let mut after: Option<TimelineCursor> = None;
        loop {
            if is_cancelled(cancel) {
                cancelled = true;
                break;
            }
            let page = db.read_session_messages(&sess.session_id, after.clone(), ANNUAL_PAGE_SIZE)?;
            if page.messages.is_empty() {
                break;
            }
            for rich in &page.messages {
                if let Some(parts) = split_utc8_parts(rich.record.timestamp)
                    && i32::try_from(parts.year).ok() == Some(target_year)
                {
                    acc.ingest(rich, parts, &mut sess_agg, &sess.title);
                }
            }
            if !page.has_more || page.next_cursor.is_none() {
                break;
            }
            after = page.next_cursor;
        }
        if sess_agg.total > 0 {
            acc.session_ranks.push(sess_agg);
        }
        if cancelled {
            break;
        }
    }

    Ok(finalize_annual_report(
        db,
        mode,
        target_year,
        available_years,
        peer_trimmed,
        &target_sessions,
        acc,
        cancelled,
    ))
}

fn filter_target_sessions(
    all_sessions: &[ChatSession],
    peer_id: Option<&str>,
    include_folded_groups: bool,
) -> Result<Vec<ChatSession>, DbError> {
    if let Some(pid) = peer_id {
        let matched: Vec<ChatSession> = all_sessions
            .iter()
            .filter(|s| s.session_id == pid)
            .cloned()
            .collect();
        if matched.is_empty() {
            return Err(DbError::InvalidArgument(format!(
                "未在当前账号会话列表中找到对象 `{pid}`"
            )));
        }
        return Ok(matched);
    }

    Ok(all_sessions
        .iter()
        .filter(|s| {
            include_folded_groups || (!s.is_folded && s.session_kind != SessionKind::FoldedGroup)
        })
        .cloned()
        .collect())
}

fn collect_available_years(
    db: &AccountDb,
    sessions: &[ChatSession],
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<i32>, bool), DbError> {
    let mut years = BTreeSet::new();
    for sess in sessions {
        if is_cancelled(cancel) {
            let mut list: Vec<i32> = years.into_iter().collect();
            list.sort_by(|a, b| b.cmp(a));
            return Ok((list, true));
        }
        for ts in db.collect_session_timestamps(&sess.session_id)? {
            if let Some(parts) = split_utc8_parts(ts)
                && let Ok(y) = i32::try_from(parts.year)
            {
                years.insert(y);
            }
        }
    }
    let mut list: Vec<i32> = years.into_iter().collect();
    list.sort_by(|a, b| b.cmp(a));
    Ok((list, false))
}

#[allow(clippy::too_many_arguments)]
fn finalize_annual_report(
    db: &AccountDb,
    mode: AnnualReportMode,
    year: i32,
    available_years: Vec<i32>,
    peer_id: Option<&str>,
    target_sessions: &[ChatSession],
    mut acc: AnnualAccumulator,
    cancelled: bool,
) -> AnnualReportData {
    let binding = db.binding();
    let self_display_name = if binding.display_name.trim().is_empty() {
        binding.wxid.clone()
    } else {
        binding.display_name.clone()
    };
    let peer_sess = peer_id.and_then(|pid| target_sessions.iter().find(|s| s.session_id == pid));

    let direct_total = acc.sent_messages + acc.received_messages;
    let sent_ratio_x10 = compute_per_mille(acc.sent_messages, direct_total);
    let streaks = compute_streaks(&acc.daily_counts);
    let (monthly_trend, busiest_month) = build_annual_months(year, &acc.monthly);
    let active_sessions = acc.session_ranks.len();
    let top_contacts = take_top_annual_contacts(&mut acc.session_ranks);
    let schedule = build_schedule_profile(&mut acc);

    let duo_metrics = (mode == AnnualReportMode::Duo).then(|| {
        compute_duo_metrics(
            &acc.day_trackers,
            acc.sent_messages,
            acc.received_messages,
            acc.self_text_chars,
            acc.peer_text_chars,
        )
    });

    let persona = build_interaction_persona(
        mode,
        acc.total_messages,
        sent_ratio_x10,
        streaks.longest_streak_days,
        &schedule.chronotype_label,
        acc.daily_counts.len(),
    );

    AnnualReportData {
        mode,
        year,
        available_years,
        account_id: binding.account_id.clone(),
        self_display_name,
        peer_session_id: peer_id.map(ToOwned::to_owned),
        peer_title: peer_sess.map(|s| s.title.clone()),
        peer_is_group: peer_sess.is_some_and(|s| s.is_group),
        total_messages: acc.total_messages,
        sent_messages: acc.sent_messages,
        received_messages: acc.received_messages,
        system_messages: acc.system_messages,
        sent_ratio_x10,
        active_days: acc.daily_counts.len(),
        total_text_chars: acc.total_text_chars,
        active_sessions,
        longest_streak_days: streaks.longest_streak_days,
        longest_streak_start: streaks.longest_streak_start,
        longest_streak_end: streaks.longest_streak_end,
        busiest_day: streaks.busiest_day,
        busiest_month,
        schedule,
        persona,
        first_message_of_year: acc.first_msg.map(|(_, _, m)| m),
        last_message_of_year: acc.last_msg.map(|(_, _, m)| m),
        monthly_trend,
        top_contacts,
        media_distribution: build_media_distribution(&acc.kind_counts, acc.total_messages),
        annual_keywords: build_weighted_entries(acc.word_counts, ANNUAL_TOP_WORDS),
        top_emoticons: build_weighted_entries(acc.emoticon_counts, ANNUAL_TOP_EMOTICONS),
        duo_metrics,
        cancelled,
    }
}

fn build_annual_months(
    year: i32,
    monthly: &[MonthlyAcc; 12],
) -> (Vec<MonthlyMessageTrend>, Option<MonthlyMessageTrend>) {
    let monthly_trend: Vec<MonthlyMessageTrend> = (1_u32..=12_u32)
        .map(|m| {
            let slot = monthly[usize::try_from(m - 1).unwrap_or(0)];
            MonthlyMessageTrend {
                month: format!("{year:04}-{m:02}"),
                total: slot.total,
                sent: slot.sent,
                received: slot.received,
            }
        })
        .collect();
    let busiest = monthly_trend
        .iter()
        .filter(|m| m.total > 0)
        .max_by(|a, b| a.total.cmp(&b.total).then_with(|| b.month.cmp(&a.month)))
        .cloned();
    (monthly_trend, busiest)
}

fn take_top_annual_contacts(ranks: &mut Vec<SessionYearAgg>) -> Vec<ContactInteractionRank> {
    ranks.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.session_id.cmp(&b.session_id)));
    std::mem::take(ranks)
        .into_iter()
        .take(ANNUAL_TOP_CONTACTS)
        .map(|s| ContactInteractionRank {
            session_id: s.session_id,
            title: s.title,
            is_group: s.is_group,
            total_messages: s.total,
            sent_messages: s.sent,
            received_messages: s.received,
            active_days: s.days.len(),
            last_timestamp: s.last_ts,
        })
        .collect()
}

fn build_schedule_profile(acc: &mut AnnualAccumulator) -> ScheduleProfile {
    let (chronotype_label, chronotype_desc) = classify_chronotype(
        acc.morning_count,
        acc.afternoon_count,
        acc.evening_count,
        acc.late_night_count,
    );
    ScheduleProfile {
        earliest_message: acc.earliest_cand.take().map(|(_, _, msg)| msg),
        latest_night_message: acc.latest_cand.take().map(|(_, _, msg)| msg),
        morning_count: acc.morning_count,
        afternoon_count: acc.afternoon_count,
        evening_count: acc.evening_count,
        late_night_count: acc.late_night_count,
        chronotype_label,
        chronotype_desc,
        hourly_totals: acc.hourly.to_vec(),
    }
}

fn compute_duo_metrics(
    trackers: &BTreeMap<i64, DayInitiatorTracker>,
    sent_messages: u64,
    received_messages: u64,
    self_chars: u64,
    peer_chars: u64,
) -> DuoInteractionMetrics {
    let mut self_initiated_days = 0_u32;
    let mut peer_initiated_days = 0_u32;
    let mut mutual_active_days = 0_u32;
    let mut best_day: Option<(i64, u64)> = None;

    for (&day_idx, item) in trackers {
        if item.total_non_sys == 0 {
            continue;
        }
        if item.first_is_self {
            self_initiated_days += 1;
        } else {
            peer_initiated_days += 1;
        }
        if item.has_self && item.has_peer {
            mutual_active_days += 1;
        }
        if best_day.is_none_or(|(bd, bc)| item.total_non_sys > bc || (item.total_non_sys == bc && day_idx > bd)) {
            best_day = Some((day_idx, item.total_non_sys));
        }
    }

    let self_avg_chars = self_chars
        .checked_div(sent_messages)
        .and_then(|v| u32::try_from(v.min(u64::from(u32::MAX))).ok())
        .unwrap_or(0);
    let peer_avg_chars = peer_chars
        .checked_div(received_messages)
        .and_then(|v| u32::try_from(v.min(u64::from(u32::MAX))).ok())
        .unwrap_or(0);

    let longest_single_day_date = best_day.map(|(day_idx, _)| format_days_since_epoch(day_idx));

    DuoInteractionMetrics {
        self_initiated_days,
        peer_initiated_days,
        mutual_active_days,
        self_avg_chars,
        peer_avg_chars,
        longest_single_day_count: best_day.map_or(0, |(_, cnt)| cnt),
        longest_single_day_date,
    }
}

fn classify_chronotype(morning: u64, afternoon: u64, evening: u64, late_night: u64) -> (String, String) {
    let total = morning + afternoon + evening + late_night;
    if total == 0 {
        return ("静默记录".to_owned(), "当年暂无足够时段样本用于作息画像。".to_owned());
    }
    let slots = [
        ("清晨早鸟型", "聊天主要集中在 06:00–11:59，习惯以早间沟通开启一天。", morning),
        ("日间高效型", "消息高峰出现在 12:00–17:59，午后协作与日常交流最密集。", afternoon),
        ("晚间陪伴型", "主要对话集中在 18:00–22:59，下班放学后的松弛时刻最爱畅聊。", evening),
        ("深夜守夜人", "在 23:00–05:59 尤为活跃，很多重要对话发生在夜深人静之时。", late_night),
    ];
    let best = slots.into_iter().max_by_key(|item| item.2).unwrap_or(slots[2]);
    (best.0.to_owned(), best.1.to_owned())
}

fn build_interaction_persona(
    mode: AnnualReportMode,
    total_messages: u64,
    sent_ratio_x10: u32,
    longest_streak: u32,
    chronotype_label: &str,
    active_days: usize,
) -> InteractionPersona {
    if total_messages == 0 {
        return InteractionPersona {
            title: "年度留白".to_owned(),
            summary: "这一年在当前范围内暂无聊天记录。".to_owned(),
        };
    }
    let title = if mode == AnnualReportMode::Duo {
        if longest_streak >= 30 {
            "长情默契拍档"
        } else if sent_ratio_x10 >= 600 {
            "主动热忱分享官"
        } else if sent_ratio_x10 <= 400 {
            "稳重倾听回响者"
        } else {
            "势均力敌对话体"
        }
    } else if total_messages >= 5000 {
        "高能社交观察家"
    } else if longest_streak >= 14 {
        "细水长流记录者"
    } else {
        "从容精选表达者"
    };
    let ratio_str = format!("{}.{}%", sent_ratio_x10 / 10, sent_ratio_x10 % 10);
    let summary = format!(
        "全年共留下 {total_messages} 条对话、跨越 {active_days} 个活跃日（最长连续 {longest_streak} 天），个人发送占比 {ratio_str}，作息倾向「{chronotype_label}」。"
    );
    InteractionPersona {
        title: title.to_owned(),
        summary,
    }
}

fn build_highlight(
    rich: &RichMessageRecord,
    parts: Utc8Parts,
    session_title: &str,
    clean_text: &str,
) -> AnnualHighlightMessage {
    let trimmed = clean_text.trim();
    let snippet_raw = if trimmed.is_empty() {
        match rich.record.kind {
            MessageKind::Image => "[图片]".to_owned(),
            MessageKind::Voice => "[语音]".to_owned(),
            MessageKind::Video => "[视频]".to_owned(),
            MessageKind::File => "[文件]".to_owned(),
            MessageKind::Emoji => "[表情]".to_owned(),
            MessageKind::RedPacket => "[红包]".to_owned(),
            MessageKind::Transfer => "[转账]".to_owned(),
            MessageKind::Call => "[音视频通话]".to_owned(),
            MessageKind::Location => "[位置分享]".to_owned(),
            MessageKind::MiniProgram => "[小程序]".to_owned(),
            MessageKind::MergedForward => "[合并转发]".to_owned(),
            _ => "[消息]".to_owned(),
        }
    } else {
        trimmed.to_owned()
    };

    let mut snippet = String::new();
    for (idx, ch) in snippet_raw.replace(['\r', '\n'], " ").chars().enumerate() {
        if idx >= MAX_SNIPPET_CHARS {
            snippet.push_str("...");
            break;
        }
        snippet.push(ch);
    }

    AnnualHighlightMessage {
        date: parts.date_ymd(),
        time_hms: parts.time_hms(),
        sender_name: rich.record.sender_name.clone(),
        is_self: rich.record.is_self,
        session_title: session_title.to_owned(),
        snippet,
    }
}

fn build_empty_cancelled_report(
    db: &AccountDb,
    mode: AnnualReportMode,
    year: i32,
    available_years: Vec<i32>,
    peer_id: Option<&str>,
    target_sessions: &[ChatSession],
) -> AnnualReportData {
    let acc = AnnualAccumulator::new();
    finalize_annual_report(
        db,
        mode,
        year,
        available_years,
        peer_id,
        target_sessions,
        acc,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_utc8_year_is_at_least_2026_and_empty_db_uses_current_year() {
        let now_year = current_utc8_year();
        assert!(now_year >= 2026);

        let dir = std::env::temp_dir().join(format!(
            "chatfolio_annual_empty_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let db = match AccountDb::open_db_dir(&dir, "wxid_synthetic_empty", None) {
            Ok(db) => db,
            Err(err) => panic!("打开空目录失败: {err}"),
        };
        let report = match compute_annual_report(&db, &AnnualReportQuery::default(), None) {
            Ok(r) => r,
            Err(err) => panic!("空库年度报告计算失败: {err}"),
        };
        assert_eq!(report.year, now_year);
        assert_eq!(report.available_years, Vec::<i32>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
