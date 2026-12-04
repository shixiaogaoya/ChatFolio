//! 纯离线只读聊天记录统计分析引擎（收发比、24×7 热力图、连续天数、排行榜与本地中文词云）。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::DbError;
use crate::fts::{is_cjk_char, message_kind_key};
use crate::model::{MessageKind, ParsedContent, RichMessageRecord, SessionKind, TimelineCursor};
use crate::reader::AccountDb;

const STATS_PAGE_SIZE: usize = 500;
const DEFAULT_TOP_CONTACTS_LIMIT: usize = 15;
const DEFAULT_TOP_GROUP_MEMBERS_LIMIT: usize = 15;
const DEFAULT_TOP_WORDS_LIMIT: usize = 60;
const DEFAULT_TOP_EMOTICONS_LIMIT: usize = 24;
const MAX_RANK_LIMIT: usize = 200;

/// 聊天统计筛选条件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatStatsQuery {
    pub session_ids: Option<Vec<String>>,
    pub start_timestamp: Option<i64>,
    pub end_timestamp: Option<i64>,
    pub include_folded_groups: bool,
    pub top_contacts_limit: Option<usize>,
    pub top_words_limit: Option<usize>,
}

/// 账号或选定范围内聊天统计总览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatStatsOverview {
    pub total_messages: u64,
    pub sent_messages: u64,
    pub received_messages: u64,
    pub system_messages: u64,
    /// 自己发出消息占非系统消息合计的千分比（`0..=1000`，如 `523` 表示 `52.3%`）。
    pub sent_ratio_x10: u32,
    pub active_sessions: usize,
    pub direct_sessions: usize,
    pub group_sessions: usize,
    pub active_days: usize,
    pub total_text_chars: u64,
    pub first_timestamp: Option<i64>,
    pub last_timestamp: Option<i64>,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub peak_hour: Option<u8>,
    /// 峰值星期索引（`0` = 周一，`6` = 周日）。
    pub peak_weekday: Option<u8>,
}

/// 单日消息计数条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyMessageCount {
    pub date: String,
    pub count: u64,
}

/// 连续聊天天数与峰值日统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatStreakStats {
    pub longest_streak_days: u32,
    pub longest_streak_start: Option<String>,
    pub longest_streak_end: Option<String>,
    pub current_streak_days: u32,
    pub current_streak_start: Option<String>,
    pub current_streak_end: Option<String>,
    pub busiest_day: Option<DailyMessageCount>,
}

/// 联系人/会话互动排行条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactInteractionRank {
    pub session_id: String,
    pub title: String,
    pub is_group: bool,
    pub total_messages: u64,
    pub sent_messages: u64,
    pub received_messages: u64,
    pub active_days: usize,
    pub last_timestamp: i64,
}

/// 群成员发言排行条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMemberRank {
    pub session_id: String,
    pub session_title: String,
    pub sender_id: String,
    pub sender_name: String,
    pub is_self: bool,
    pub message_count: u64,
    pub text_chars: u64,
    /// 占该群全部非系统发言的千分比（`0..=1000`，如 `422` 表示 `42.2%`）。
    #[serde(default)]
    pub group_share_x10: u32,
}

/// 按自然月统计的消息收发趋势条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthlyMessageTrend {
    pub month: String,
    pub total: u64,
    pub sent: u64,
    pub received: u64,
}

/// 全 16 类消息/媒体分布条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaKindStat {
    pub kind_key: String,
    pub label: String,
    pub count: u64,
    /// 占总消息数的千分比（`0..=1000`）。
    pub percent_x10: u32,
}

/// 词云或高频表情统计条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordCloudEntry {
    pub word: String,
    pub count: u64,
    /// 归一化字号权重（`1..=100`）。
    pub weight: u8,
}

/// 完整离线聊天统计分析报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatStatsReport {
    pub account_id: String,
    pub overview: ChatStatsOverview,
    pub streaks: ChatStreakStats,
    /// 东八区（UTC+8）7 行（周一=0..周日=6）× 24 列（00..23 时）消息矩阵。
    pub heatmap_24x7: Vec<Vec<u64>>,
    pub heatmap_max: u64,
    pub hourly_totals: Vec<u64>,
    pub weekday_totals: Vec<u64>,
    pub top_contacts: Vec<ContactInteractionRank>,
    pub top_group_members: Vec<GroupMemberRank>,
    pub monthly_trend: Vec<MonthlyMessageTrend>,
    pub media_distribution: Vec<MediaKindStat>,
    pub word_cloud: Vec<WordCloudEntry>,
    pub top_emoticons: Vec<WordCloudEntry>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Utc8Parts {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) hour: usize,
    pub(crate) sec_of_day: usize,
    pub(crate) weekday_mon0: usize,
    pub(crate) days_since_epoch: i64,
}

impl Utc8Parts {
    pub(crate) fn date_ymd(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    pub(crate) fn year_month(self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    pub(crate) fn time_hms(self) -> String {
        let h = self.sec_of_day / 3600;
        let m = (self.sec_of_day % 3600) / 60;
        let s = self.sec_of_day % 60;
        format!("{h:02}:{m:02}:{s:02}")
    }
}

struct SessionAgg {
    session_id: String,
    title: String,
    is_group: bool,
    total: u64,
    sent: u64,
    received: u64,
    days: BTreeSet<i64>,
    last_timestamp: i64,
}

struct GroupMemberAgg {
    session_id: String,
    session_title: String,
    sender_id: String,
    sender_name: String,
    is_self: bool,
    count: u64,
    text_chars: u64,
}

#[derive(Default)]
struct MonthlyAgg {
    total: u64,
    sent: u64,
    received: u64,
}

struct StatsAccumulator {
    total_messages: u64,
    sent_messages: u64,
    received_messages: u64,
    system_messages: u64,
    total_text_chars: u64,
    first_ts: Option<i64>,
    last_ts: Option<i64>,
    first_date: Option<String>,
    last_date: Option<String>,
    heatmap: [[u64; 24]; 7],
    hourly_totals: [u64; 24],
    weekday_totals: [u64; 7],
    daily_counts: BTreeMap<i64, u64>,
    monthly: BTreeMap<String, MonthlyAgg>,
    kind_counts: HashMap<&'static str, u64>,
    word_counts: HashMap<String, u64>,
    emoticon_counts: HashMap<String, u64>,
    group_members: HashMap<(String, String), GroupMemberAgg>,
    session_ranks: Vec<SessionAgg>,
    direct_sessions: usize,
    group_sessions: usize,
}

impl StatsAccumulator {
    fn new() -> Self {
        Self {
            total_messages: 0,
            sent_messages: 0,
            received_messages: 0,
            system_messages: 0,
            total_text_chars: 0,
            first_ts: None,
            last_ts: None,
            first_date: None,
            last_date: None,
            heatmap: [[0; 24]; 7],
            hourly_totals: [0; 24],
            weekday_totals: [0; 7],
            daily_counts: BTreeMap::new(),
            monthly: BTreeMap::new(),
            kind_counts: HashMap::new(),
            word_counts: HashMap::new(),
            emoticon_counts: HashMap::new(),
            group_members: HashMap::new(),
            session_ranks: Vec::new(),
            direct_sessions: 0,
            group_sessions: 0,
        }
    }

    fn record_message(
        &mut self,
        rich: &RichMessageRecord,
        sess_agg: &mut SessionAgg,
        session_is_group: bool,
    ) {
        let rec = &rich.record;
        let is_system = matches!(rec.kind, MessageKind::System);

        self.total_messages += 1;
        sess_agg.total += 1;
        let ts = normalize_unix_secs(rec.timestamp);
        if ts > 0 && ts > sess_agg.last_timestamp {
            sess_agg.last_timestamp = ts;
        }

        if is_system {
            self.system_messages += 1;
        } else if rec.is_self {
            self.sent_messages += 1;
            sess_agg.sent += 1;
        } else {
            self.received_messages += 1;
            sess_agg.received += 1;
        }

        let kind_key = message_kind_key(rec.kind);
        *self.kind_counts.entry(kind_key).or_insert(0) += 1;

        let dt = split_utc8_parts(ts);
        let date_str = dt.map(Utc8Parts::date_ymd);
        self.update_time_bounds(ts, date_str.as_deref());

        if let Some(parts) = dt {
            self.heatmap[parts.weekday_mon0][parts.hour] += 1;
            self.hourly_totals[parts.hour] += 1;
            self.weekday_totals[parts.weekday_mon0] += 1;
            *self.daily_counts.entry(parts.days_since_epoch).or_insert(0) += 1;
            sess_agg.days.insert(parts.days_since_epoch);

            let month_entry = self.monthly.entry(parts.year_month()).or_default();
            month_entry.total += 1;
            if !is_system {
                if rec.is_self {
                    month_entry.sent += 1;
                } else {
                    month_entry.received += 1;
                }
            }
        }

        let clean_text = extract_clean_stats_text(rich);
        let char_count = u64::try_from(clean_text.chars().count()).unwrap_or(0);
        self.total_text_chars += char_count;

        for emo in extract_wechat_emoticon_tokens(&clean_text) {
            *self.emoticon_counts.entry(emo).or_insert(0) += 1;
        }
        for token in tokenize_for_wordcloud(&clean_text) {
            *self.word_counts.entry(token).or_insert(0) += 1;
        }

        if session_is_group && !is_system {
            let sender_key = if rec.sender_id.trim().is_empty() {
                rec.sender_name.clone()
            } else {
                rec.sender_id.clone()
            };
            let entry = self
                .group_members
                .entry((sess_agg.session_id.clone(), sender_key.clone()))
                .or_insert_with(|| GroupMemberAgg {
                    session_id: sess_agg.session_id.clone(),
                    session_title: sess_agg.title.clone(),
                    sender_id: sender_key,
                    sender_name: if rec.sender_name.trim().is_empty() {
                        rec.sender_id.clone()
                    } else {
                        rec.sender_name.clone()
                    },
                    is_self: rec.is_self,
                    count: 0,
                    text_chars: 0,
                });
            entry.count += 1;
            entry.text_chars += char_count;
        }
    }

    fn update_time_bounds(&mut self, ts: i64, date_str: Option<&str>) {
        if ts <= 0 {
            return;
        }
        if self.first_ts.is_none_or(|cur| ts < cur) {
            self.first_ts = Some(ts);
            if let Some(d) = date_str {
                self.first_date = Some(d.to_owned());
            }
        }
        if self.last_ts.is_none_or(|cur| ts > cur) {
            self.last_ts = Some(ts);
            if let Some(d) = date_str {
                self.last_date = Some(d.to_owned());
            }
        }
    }
}

/// 将统计报告序列化为格式化 JSON 字符串（供 CLI `--json` 与脚本消费）。
pub fn format_chat_stats_json(report: &ChatStatsReport) -> Result<String, DbError> {
    Ok(serde_json::to_string_pretty(report)?)
}

/// 在严格只读与零网络请求的前提下统计账号或指定会话/时间窗口内的离线洞察指标。
pub fn compute_chat_stats(
    db: &AccountDb,
    query: &ChatStatsQuery,
    cancel: Option<&AtomicBool>,
) -> Result<ChatStatsReport, DbError> {
    let norm_start = query.start_timestamp.map(normalize_unix_secs);
    let norm_end = query.end_timestamp.map(normalize_unix_secs);
    if let (Some(start), Some(end)) = (norm_start, norm_end)
        && start > end
    {
        return Err(DbError::InvalidArgument(format!(
            "开始时间戳 ({start}) 不能大于结束时间戳 ({end})"
        )));
    }

    let contacts_limit = query
        .top_contacts_limit
        .unwrap_or(DEFAULT_TOP_CONTACTS_LIMIT)
        .clamp(1, MAX_RANK_LIMIT);
    let words_limit = query
        .top_words_limit
        .unwrap_or(DEFAULT_TOP_WORDS_LIMIT)
        .clamp(1, MAX_RANK_LIMIT);

    let session_filter = normalize_session_filter(query.session_ids.as_deref());
    let sessions = db.list_sessions()?;
    let target_sessions: Vec<_> = sessions
        .into_iter()
        .filter(|s| {
            if let Some(filter) = session_filter.as_ref() {
                filter.contains(&s.session_id)
            } else {
                query.include_folded_groups
                    || (!s.is_folded && s.session_kind != SessionKind::FoldedGroup)
            }
        })
        .collect();

    let mut acc = StatsAccumulator::new();
    let mut cancelled = false;

    for sess in target_sessions {
        if is_cancelled(cancel) {
            cancelled = true;
            break;
        }
        let mut sess_agg = SessionAgg {
            session_id: sess.session_id.clone(),
            title: sess.title.clone(),
            is_group: sess.is_group,
            total: 0,
            sent: 0,
            received: 0,
            days: BTreeSet::new(),
            last_timestamp: sess.last_timestamp,
        };

        let mut after: Option<TimelineCursor> = None;
        loop {
            if is_cancelled(cancel) {
                cancelled = true;
                break;
            }
            let page = db.read_session_messages(&sess.session_id, after.clone(), STATS_PAGE_SIZE)?;
            if page.messages.is_empty() {
                break;
            }
            for rich in &page.messages {
                let ts = normalize_unix_secs(rich.record.timestamp);
                if norm_start.is_some_and(|start| ts < start) {
                    continue;
                }
                if norm_end.is_some_and(|end| ts > end) {
                    continue;
                }
                acc.record_message(rich, &mut sess_agg, sess.is_group);
            }
            if !page.has_more || page.next_cursor.is_none() {
                break;
            }
            after = page.next_cursor;
        }

        if sess_agg.total > 0 {
            if sess_agg.is_group {
                acc.group_sessions += 1;
            } else {
                acc.direct_sessions += 1;
            }
            acc.session_ranks.push(sess_agg);
        }
        if cancelled {
            break;
        }
    }

    Ok(finalize_report(
        db.binding().account_id.clone(),
        acc,
        contacts_limit,
        words_limit,
        cancelled,
    ))
}

fn finalize_report(
    account_id: String,
    mut acc: StatsAccumulator,
    contacts_limit: usize,
    words_limit: usize,
    cancelled: bool,
) -> ChatStatsReport {
    let direct_total = acc.sent_messages + acc.received_messages;
    let sent_ratio_x10 = compute_per_mille(acc.sent_messages, direct_total);
    let (peak_hour, peak_weekday) = compute_peaks(&acc.hourly_totals, &acc.weekday_totals);
    let streaks = compute_streaks(&acc.daily_counts);

    let active_sessions = acc.session_ranks.len();
    acc.session_ranks.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    let top_contacts = acc
        .session_ranks
        .into_iter()
        .take(contacts_limit)
        .map(|s| ContactInteractionRank {
            session_id: s.session_id,
            title: s.title,
            is_group: s.is_group,
            total_messages: s.total,
            sent_messages: s.sent,
            received_messages: s.received,
            active_days: s.days.len(),
            last_timestamp: s.last_timestamp,
        })
        .collect();

    let top_group_members = build_top_group_members(acc.group_members);

    let monthly_trend = acc
        .monthly
        .into_iter()
        .map(|(month, agg)| MonthlyMessageTrend {
            month,
            total: agg.total,
            sent: agg.sent,
            received: agg.received,
        })
        .collect();

    let media_distribution = build_media_distribution(&acc.kind_counts, acc.total_messages);
    let word_cloud = build_weighted_entries(acc.word_counts, words_limit);
    let top_emoticons = build_weighted_entries(acc.emoticon_counts, DEFAULT_TOP_EMOTICONS_LIMIT);

    let heatmap_24x7: Vec<Vec<u64>> = acc.heatmap.iter().map(|row| row.to_vec()).collect();
    let heatmap_max = acc
        .heatmap
        .iter()
        .flat_map(|row| row.iter())
        .copied()
        .max()
        .unwrap_or(0);

    ChatStatsReport {
        account_id,
        overview: ChatStatsOverview {
            total_messages: acc.total_messages,
            sent_messages: acc.sent_messages,
            received_messages: acc.received_messages,
            system_messages: acc.system_messages,
            sent_ratio_x10,
            active_sessions,
            direct_sessions: acc.direct_sessions,
            group_sessions: acc.group_sessions,
            active_days: acc.daily_counts.len(),
            total_text_chars: acc.total_text_chars,
            first_timestamp: acc.first_ts,
            last_timestamp: acc.last_ts,
            first_date: acc.first_date,
            last_date: acc.last_date,
            peak_hour,
            peak_weekday,
        },
        streaks,
        heatmap_24x7,
        heatmap_max,
        hourly_totals: acc.hourly_totals.to_vec(),
        weekday_totals: acc.weekday_totals.to_vec(),
        top_contacts,
        top_group_members,
        monthly_trend,
        media_distribution,
        word_cloud,
        top_emoticons,
        cancelled,
    }
}

fn build_top_group_members(
    group_members: HashMap<(String, String), GroupMemberAgg>,
) -> Vec<GroupMemberRank> {
    let mut group_totals: HashMap<String, u64> = HashMap::new();
    for m in group_members.values() {
        *group_totals.entry(m.session_id.clone()).or_insert(0) += m.count;
    }

    let mut members: Vec<GroupMemberAgg> = group_members.into_values().collect();
    members.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.text_chars.cmp(&a.text_chars))
            .then_with(|| a.sender_id.cmp(&b.sender_id))
    });
    members
        .into_iter()
        .take(DEFAULT_TOP_GROUP_MEMBERS_LIMIT)
        .map(|m| {
            let group_total = group_totals.get(&m.session_id).copied().unwrap_or(0);
            GroupMemberRank {
                session_id: m.session_id,
                session_title: m.session_title,
                sender_id: m.sender_id,
                sender_name: m.sender_name,
                is_self: m.is_self,
                message_count: m.count,
                text_chars: m.text_chars,
                group_share_x10: compute_per_mille(m.count, group_total),
            }
        })
        .collect()
}

pub(crate) fn compute_per_mille(part: u64, total: u64) -> u32 {
    if total == 0 || part == 0 {
        return 0;
    }
    let scaled = part.saturating_mul(1000).saturating_add(total / 2) / total;
    u32::try_from(scaled.min(1000)).unwrap_or(1000)
}

fn compute_peaks(hourly: &[u64; 24], weekday: &[u64; 7]) -> (Option<u8>, Option<u8>) {
    let peak_hour = hourly
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .max_by(|(idx_a, cnt_a), (idx_b, cnt_b)| cnt_a.cmp(cnt_b).then_with(|| idx_b.cmp(idx_a)))
        .and_then(|(idx, _)| u8::try_from(idx).ok());
    let peak_weekday = weekday
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .max_by(|(idx_a, cnt_a), (idx_b, cnt_b)| cnt_a.cmp(cnt_b).then_with(|| idx_b.cmp(idx_a)))
        .and_then(|(idx, _)| u8::try_from(idx).ok());
    (peak_hour, peak_weekday)
}

pub(crate) fn compute_streaks(daily_counts: &BTreeMap<i64, u64>) -> ChatStreakStats {
    if daily_counts.is_empty() {
        return ChatStreakStats {
            longest_streak_days: 0,
            longest_streak_start: None,
            longest_streak_end: None,
            current_streak_days: 0,
            current_streak_start: None,
            current_streak_end: None,
            busiest_day: None,
        };
    }

    let mut busiest_day_pair: Option<(i64, u64)> = None;
    let mut best_start = 0_i64;
    let mut best_end = 0_i64;
    let mut best_len = 0_u32;

    let mut cur_start = 0_i64;
    let mut cur_end = 0_i64;
    let mut cur_len = 0_u32;
    let mut prev_day: Option<i64> = None;

    for (&day_idx, &count) in daily_counts {
        if busiest_day_pair.is_none_or(|(b_day, b_cnt)| {
            count > b_cnt || (count == b_cnt && day_idx > b_day)
        }) {
            busiest_day_pair = Some((day_idx, count));
        }

        if let Some(prev) = prev_day
            && day_idx == prev + 1
        {
            cur_end = day_idx;
            cur_len += 1;
        } else {
            cur_start = day_idx;
            cur_end = day_idx;
            cur_len = 1;
        }
        prev_day = Some(day_idx);

        if cur_len > best_len || (cur_len == best_len && cur_end > best_end) {
            best_len = cur_len;
            best_start = cur_start;
            best_end = cur_end;
        }
    }

    ChatStreakStats {
        longest_streak_days: best_len,
        longest_streak_start: Some(format_days_since_epoch(best_start)),
        longest_streak_end: Some(format_days_since_epoch(best_end)),
        current_streak_days: cur_len,
        current_streak_start: Some(format_days_since_epoch(cur_start)),
        current_streak_end: Some(format_days_since_epoch(cur_end)),
        busiest_day: busiest_day_pair.map(|(d, count)| DailyMessageCount {
            date: format_days_since_epoch(d),
            count,
        }),
    }
}

pub(crate) fn build_media_distribution(
    kind_counts: &HashMap<&'static str, u64>,
    total_messages: u64,
) -> Vec<MediaKindStat> {
    let mut list: Vec<MediaKindStat> = kind_counts
        .iter()
        .map(|(&kind_key, &count)| MediaKindStat {
            kind_key: kind_key.to_owned(),
            label: kind_label_zh(kind_key).to_owned(),
            count,
            percent_x10: compute_per_mille(count, total_messages),
        })
        .collect();
    list.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.kind_key.cmp(&b.kind_key))
    });
    list
}

pub(crate) fn build_weighted_entries(counts: HashMap<String, u64>, limit: usize) -> Vec<WordCloudEntry> {
    let mut sorted: Vec<(String, u64)> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sorted.truncate(limit);

    let max_count = sorted.first().map_or(1, |(_, c)| (*c).max(1));
    sorted
        .into_iter()
        .map(|(word, count)| {
            let scaled = (count.saturating_mul(100) + max_count / 2) / max_count;
            let weight = u8::try_from(scaled.clamp(12, 100)).unwrap_or(100);
            WordCloudEntry {
                word,
                count,
                weight,
            }
        })
        .collect()
}

fn kind_label_zh(key: &str) -> &'static str {
    match key {
        "text" => "文本消息",
        "image" => "图片",
        "voice" => "语音",
        "video" => "视频",
        "file" => "文件附件",
        "link" => "链接卡片",
        "quote" => "引用回复",
        "merged_forward" => "合并转发",
        "system" => "系统通知",
        "emoji" => "自定义表情",
        "red_packet" => "红包",
        "transfer" => "转账",
        "call" => "音视频通话",
        "location" => "位置分享",
        "mini_program" => "小程序",
        _ => "其他/未知",
    }
}

pub(crate) fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn normalize_session_filter(session_ids: Option<&[String]>) -> Option<HashSet<String>> {
    let raw = session_ids?;
    let set: HashSet<String> = raw
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if set.is_empty() { None } else { Some(set) }
}

pub(crate) fn extract_clean_stats_text(rich: &RichMessageRecord) -> String {
    let raw = match &rich.content {
        ParsedContent::Text { text }
        | ParsedContent::Quote { text, .. }
        | ParsedContent::System { text } => text.as_str(),
        ParsedContent::Voice {
            transcript: Some(tr),
            ..
        } => tr.as_str(),
        ParsedContent::Link { title, .. } => title.as_str(),
        ParsedContent::Unknown { summary, .. } => summary.as_str(),
        ParsedContent::Image { .. }
        | ParsedContent::Voice {
            transcript: None, ..
        }
        | ParsedContent::Video { .. }
        | ParsedContent::File { .. }
        | ParsedContent::MergedForward { .. }
        | ParsedContent::Emoji { .. }
        | ParsedContent::Card(_) => "",
    };
    if contains_sensitive_xml_or_key(raw) {
        String::new()
    } else {
        raw.to_owned()
    }
}

fn contains_sensitive_xml_or_key(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("<msg")
        || lower.contains("</msg>")
        || lower.contains("<?xml")
        || lower.contains("<appmsg")
        || lower.contains("<refermsg")
        || lower.contains("aeskey")
        || lower.contains("cdnthumbaeskey")
        || lower.contains("aes_key")
}

/// 从自然文本中提取微信内置 `[表情]` 令牌（如 `[微笑]`、`[捂脸]`、`[Doge]`）。
#[must_use]
pub fn extract_wechat_emoticon_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            break;
        };
        let inner = &after_open[..close];
        if let Some(nested_open) = inner.find('[') {
            rest = &after_open[nested_open..];
            continue;
        }
        let char_len = inner.chars().count();
        if (1..=12).contains(&char_len)
            && !inner.contains('\n')
            && !inner.contains('\r')
            && !inner.contains('/')
            && !inner.contains(':')
            && !is_non_emoticon_media_tag(inner)
        {
            out.push(format!("[{inner}]"));
        }
        rest = &after_open[close + 1..];
    }
    out
}

fn is_non_emoticon_media_tag(inner: &str) -> bool {
    matches!(
        inner.trim(),
        "图片" | "语音" | "视频" | "文件" | "链接" | "位置" | "红包" | "转账" | "表情" | "动画表情" | "合并转发"
    )
}

/// 纯本地离线中文分词与高频英文/数字词提取，供词云统计使用。
#[must_use]
pub fn tokenize_for_wordcloud(text: &str) -> Vec<String> {
    if text.trim().is_empty() || contains_sensitive_xml_or_key(text) {
        return Vec::new();
    }
    let stripped = strip_urls_and_brackets(text);
    let mut tokens = Vec::new();
    let mut han_buf: Vec<char> = Vec::new();
    let mut latin_buf = String::new();

    for ch in stripped.chars() {
        if is_han_char(ch) {
            flush_latin_token(&mut latin_buf, &mut tokens);
            han_buf.push(ch);
        } else if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            flush_han_tokens(&mut han_buf, &mut tokens);
            latin_buf.push(ch.to_ascii_lowercase());
        } else {
            flush_han_tokens(&mut han_buf, &mut tokens);
            flush_latin_token(&mut latin_buf, &mut tokens);
        }
    }
    flush_han_tokens(&mut han_buf, &mut tokens);
    flush_latin_token(&mut latin_buf, &mut tokens);
    tokens
}

fn strip_urls_and_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut idx = 0_usize;

    while idx < bytes.len() {
        let rest = &bytes[idx..];
        let is_url = (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
            || (rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://"));
        if is_url {
            out.push(' ');
            while idx < bytes.len() {
                let b = bytes[idx];
                if b.is_ascii_whitespace()
                    || b > 0x7F
                    || matches!(b, b'"' | b'\'' | b'<' | b'>' | b')' | b']')
                {
                    break;
                }
                idx += 1;
            }
            continue;
        }
        if bytes[idx] == b'[' {
            let mut probe = idx + 1;
            let mut chars_seen = 0_usize;
            let mut matched_close = None;
            while probe < text.len() && chars_seen < 24 {
                let Some(ch) = text[probe..].chars().next() else {
                    break;
                };
                if ch == ']' {
                    matched_close = Some(probe);
                    break;
                }
                if ch == '[' || ch == '\n' || ch == '\r' {
                    break;
                }
                chars_seen += 1;
                probe += ch.len_utf8();
            }
            if let Some(close_pos) = matched_close {
                out.push(' ');
                idx = close_pos + 1;
                continue;
            }
        }
        let Some(ch) = text[idx..].chars().next() else {
            break;
        };
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn is_han_char(ch: char) -> bool {
    let _ = is_cjk_char(ch);
    matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)
}

fn flush_latin_token(buf: &mut String, out: &mut Vec<String>) {
    if buf.is_empty() {
        return;
    }
    let tok = std::mem::take(buf);
    let trimmed = tok.trim_matches(['_', '-']);
    let len = trimmed.len();
    if (2..=24).contains(&len)
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
        && !is_english_stopword(trimmed)
    {
        out.push(trimmed.to_owned());
    }
}

fn flush_han_tokens(buf: &mut Vec<char>, out: &mut Vec<String>) {
    if buf.is_empty() {
        return;
    }
    let chars = std::mem::take(buf);
    let n = chars.len();
    if n < 2 {
        return;
    }

    let mut i = 0_usize;
    let mut fallback_chunk: Vec<char> = Vec::new();
    while i < n {
        if is_zh_stop_char(chars[i]) {
            emit_fallback_han_chunk(&mut fallback_chunk, out);
            i += 1;
            continue;
        }

        let mut matched_len = 0_usize;
        for cand_len in [4_usize, 3, 2] {
            if i + cand_len <= n {
                let slice: String = chars[i..i + cand_len].iter().collect();
                if is_builtin_zh_lexicon_word(&slice) {
                    matched_len = cand_len;
                    break;
                }
            }
        }

        if matched_len > 0 {
            emit_fallback_han_chunk(&mut fallback_chunk, out);
            let word: String = chars[i..i + matched_len].iter().collect();
            if !is_zh_stopword(&word) {
                out.push(word);
            }
            i += matched_len;
        } else {
            fallback_chunk.push(chars[i]);
            i += 1;
        }
    }
    emit_fallback_han_chunk(&mut fallback_chunk, out);
}

fn emit_fallback_han_chunk(chunk: &mut Vec<char>, out: &mut Vec<String>) {
    if chunk.len() < 2 {
        chunk.clear();
        return;
    }
    let chars = std::mem::take(chunk);
    if chars.len() <= 3 {
        let word: String = chars.iter().collect();
        if !is_zh_stopword(&word) {
            out.push(word);
        }
        return;
    }
    let mut idx = 0_usize;
    while idx + 2 <= chars.len() {
        let take = if chars.len() - idx == 3 { 3 } else { 2 };
        let word: String = chars[idx..idx + take].iter().collect();
        if !is_zh_stopword(&word) {
            out.push(word);
        }
        idx += take;
    }
}

fn is_zh_stop_char(ch: char) -> bool {
    matches!(
        ch,
        '的' | '了' | '在' | '是' | '我' | '有' | '和' | '就' | '不' | '人' | '都' | '一'
            | '上' | '也' | '很' | '到' | '说' | '要' | '去' | '你' | '会' | '着' | '看'
            | '好' | '这' | '那' | '吗' | '呢' | '吧' | '啊' | '哦' | '嗯' | '呀' | '哇'
            | '哈' | '嘿' | '还' | '个' | '把' | '被' | '让' | '给' | '但' | '又' | '才'
            | '跟' | '与' | '及' | '其' | '之' | '里' | '后' | '前' | '下' | '中' | '来'
    )
}

fn is_zh_stopword(word: &str) -> bool {
    matches!(
        word,
        "什么"
            | "怎么"
            | "为什么"
            | "可以"
            | "不是"
            | "没有"
            | "我们"
            | "你们"
            | "他们"
            | "她们"
            | "自己"
            | "这个"
            | "那个"
            | "这里"
            | "那里"
            | "现在"
            | "已经"
            | "因为"
            | "所以"
            | "如果"
            | "就是"
            | "还是"
            | "或者"
            | "哈哈"
            | "哈哈哈"
            | "呵呵"
            | "好的"
            | "收到"
            | "知道"
            | "觉得"
            | "一下"
            | "一点"
            | "一些"
            | "这么"
            | "那么"
            | "怎样"
            | "虽然"
            | "但是"
            | "然后"
            | "应该"
            | "不会"
            | "不能"
            | "不要"
            | "可能"
            | "时候"
            | "大家"
            | "比较"
            | "非常"
            | "其实"
            | "直接"
            | "今天"
            | "明天"
            | "昨天"
            | "系统消息"
            | "消息"
            | "微信"
    )
}

fn is_english_stopword(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "that"
            | "this"
            | "with"
            | "you"
            | "are"
            | "was"
            | "were"
            | "have"
            | "has"
            | "had"
            | "not"
            | "but"
            | "from"
            | "your"
            | "just"
            | "can"
            | "will"
            | "ok"
            | "yes"
            | "no"
            | "hi"
            | "hello"
            | "com"
            | "www"
            | "http"
            | "https"
    )
}

const BUILTIN_ZH_LEXICON: &[&str] = &[
    "聊天记录", "项目进度", "人工智能", "机器学习", "深度学习", "数据备份", "数据分析",
    "产品经理", "前端开发", "后端开发", "需求评审", "代码审查", "测试用例", "数据库", "版本号",
    "会议纪要", "周末愉快", "新年快乐", "生日快乐", "早点休息", "注意安全", "一起吃饭",
    "工作日报", "工作日", "周末", "早安", "晚安", "午饭", "晚饭", "早餐", "咖啡", "奶茶",
    "火锅", "加班", "上班", "下班", "请假", "出差", "报销", "发工资", "汇报", "开会",
    "讨论", "评审", "上线", "部署", "发布", "测试", "验证", "修复", "重构", "优化",
    "性能", "内存", "安全", "隐私", "解密", "导出", "同步", "备份", "文档", "方案",
    "架构", "接口", "协议", "模块", "依赖", "问题", "办法", "结果", "数据", "文件",
    "视频", "语音", "图片", "表情", "电影", "音乐", "游戏", "运动", "跑步", "健身",
    "旅游", "机票", "高铁", "酒店", "天气", "下雨", "太阳", "学习", "读书", "笔记",
    "论文", "实验", "谢谢", "抱歉", "加油", "开心", "快乐", "幸福", "朋友", "同事",
    "同学", "家人", "父母", "宝宝", "猫咪", "小狗", "礼物", "红包", "转账", "外卖",
    "快递", "超市", "购物", "手机", "电脑", "键盘", "屏幕",
];

fn is_builtin_zh_lexicon_word(word: &str) -> bool {
    BUILTIN_ZH_LEXICON.contains(&word)
}

pub(crate) const fn normalize_unix_secs(timestamp: i64) -> i64 {
    if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp
    }
}

pub(crate) fn split_utc8_parts(timestamp: i64) -> Option<Utc8Parts> {
    if timestamp <= 0 {
        return None;
    }
    let secs = normalize_unix_secs(timestamp);
    let local_secs = secs.checked_add(8 * 3600)?;
    let days = local_secs.div_euclid(86_400);
    let sec_of_day = usize::try_from(local_secs.rem_euclid(86_400)).ok()?;
    let (year, month, day) = civil_ymd_from_days(days);
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let hour = sec_of_day / 3600;
    // 1970-01-01 为周四；周一=0 .. 周日=6
    let weekday_mon0 = usize::try_from((days + 3).rem_euclid(7)).ok()?;
    Some(Utc8Parts {
        year,
        month,
        day,
        hour: hour.min(23),
        sec_of_day,
        weekday_mon0: weekday_mon0.min(6),
        days_since_epoch: days,
    })
}

pub(crate) fn format_days_since_epoch(days: i64) -> String {
    let (year, month, day) = civil_ymd_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_ymd_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    let day = u32::try_from(d).unwrap_or(1);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_tokenization_and_emoticon_edge_cases() {
        assert_eq!(
            extract_wechat_emoticon_tokens("试试 [未闭合[微笑] 还有[捂脸]"),
            vec!["[微笑]".to_owned(), "[捂脸]".to_owned()]
        );

        let tokens = tokenize_for_wordcloud("先看 [未闭合 后面的项目进度 https://example.invalid中文分词测试");
        assert!(tokens.iter().any(|t| t == "项目进度" || t == "中文"));

        let mut acc = StatsAccumulator::new();
        acc.update_time_bounds(0, Some("1970-01-01"));
        assert_eq!(acc.first_ts, None);
        acc.update_time_bounds(1_764_316_800, Some("2025-11-28"));
        assert_eq!(acc.first_ts, Some(1_764_316_800));
    }

    #[test]
    fn group_member_share_uses_full_group_denominator_before_top_truncation() {
        let mut acc = StatsAccumulator::new();
        // 群内共 20 名成员：前 1 名发 50 条，其余 19 名合计发 150 条（全群 200 条）
        acc.group_members.insert(
            ("g1@chatroom".to_owned(), "u0".to_owned()),
            GroupMemberAgg {
                session_id: "g1@chatroom".to_owned(),
                session_title: "测试群".to_owned(),
                sender_id: "u0".to_owned(),
                sender_name: "核心成员".to_owned(),
                is_self: false,
                count: 50,
                text_chars: 500,
            },
        );
        for idx in 1..=19 {
            let sid = format!("u{idx:02}");
            let cnt = if idx <= 14 { 10 } else { 2 };
            acc.group_members.insert(
                ("g1@chatroom".to_owned(), sid.clone()),
                GroupMemberAgg {
                    session_id: "g1@chatroom".to_owned(),
                    session_title: "测试群".to_owned(),
                    sender_id: sid.clone(),
                    sender_name: sid,
                    is_self: false,
                    count: cnt,
                    text_chars: cnt * 10,
                },
            );
        }
        // 全群总计：50 + 14*10 + 5*2 = 200；50 / 200 = 250 千分比（25.0%）
        let report = finalize_report("acc".to_owned(), acc, 15, 20, false);
        assert_eq!(report.top_group_members.len(), 15);
        assert_eq!(report.top_group_members[0].sender_id, "u0");
        assert_eq!(report.top_group_members[0].group_share_x10, 250);
    }
}
