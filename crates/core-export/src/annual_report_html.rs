//! 纯 `file://` 单文件静态年度报告分享 HTML 导出器（零外链、零 DOM 字符串注入 API）。

use std::fs;
use std::path::PathBuf;

use chatfolio_core_db::{AnnualReportData, AnnualReportMode};
use serde::{Deserialize, Serialize};

use crate::assets::{validate_export_output_dir, write_bytes_atomic};
use crate::error::ExportError;
use crate::html::escape_json_for_script;
use crate::model::HtmlThemeDefault;

/// 单文件年度报告静态 HTML 导出请求参数。
#[derive(Debug, Clone)]
pub struct AnnualReportHtmlRequest {
    pub report: AnnualReportData,
    pub output_dir: PathBuf,
    pub protected_dirs: Vec<PathBuf>,
    pub theme_default: HtmlThemeDefault,
}

/// 单文件年度报告导出结果汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnualReportExportReport {
    pub output_dir: PathBuf,
    pub html_path: PathBuf,
    pub year: i32,
    pub mode: AnnualReportMode,
    pub total_messages: u64,
    pub byte_len: u64,
}

/// 导出可双击直开的纯离线单文件 `file://` 年度报告分享页（`annual-report-<year>-<personal|duo>.html`）。
pub fn export_annual_report_html(
    request: &AnnualReportHtmlRequest,
) -> Result<AnnualReportExportReport, ExportError> {
    validate_export_output_dir(&request.output_dir, &request.protected_dirs)?;

    let mode_slug = match request.report.mode {
        AnnualReportMode::Personal => "personal",
        AnnualReportMode::Duo => "duo",
    };
    let file_name = format!("annual-report-{}-{mode_slug}.html", request.report.year);
    let html_path = request.output_dir.join(file_name);

    let json = serde_json::to_string(&request.report)?;
    let escaped_json = escape_json_for_script(&json);
    let theme_str = match request.theme_default {
        HtmlThemeDefault::System => "system",
        HtmlThemeDefault::Light => "light",
        HtmlThemeDefault::Dark => "dark",
    };

    let html = render_annual_report_document(&escaped_json, theme_str);
    write_bytes_atomic(&html_path, html.as_bytes())?;
    let byte_len = fs::metadata(&html_path)
        .map_or_else(|_| u64::try_from(html.len()).unwrap_or(0), |m| m.len());

    Ok(AnnualReportExportReport {
        output_dir: request.output_dir.clone(),
        html_path,
        year: request.report.year,
        mode: request.report.mode,
        total_messages: request.report.total_messages,
        byte_len,
    })
}

fn render_annual_report_document(escaped_json: &str, theme_default: &str) -> String {
    [
        HTML_HEAD_PART_1,
        theme_default,
        HTML_HEAD_PART_2,
        HTML_BODY,
        "<script>\nwindow.__CHATFOLIO_ANNUAL_REPORT__ = ",
        escaped_json,
        ";\n</script>\n",
        ANNUAL_VIEWER_SCRIPT,
        "</body>\n</html>\n",
    ]
    .concat()
}

const HTML_HEAD_PART_1: &str = r#"<!DOCTYPE html>
<html lang="zh-CN" data-theme=""#;

const HTML_HEAD_PART_2: &str = r#"">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ChatFolio 年度聊天报告</title>
<style>
:root {
  color-scheme: light dark;
  --bg: #f6f4ef;
  --card: #ffffff;
  --card-alt: #faf9f6;
  --border: #e5e0d5;
  --text: #1c1917;
  --muted: #78716c;
  --accent: #0f766e;
  --accent-soft: #ccfbf1;
  --warm: #d97706;
  --warm-soft: #fef3c7;
  --shadow: 0 8px 28px rgba(28, 25, 23, 0.06);
}
@media (prefers-color-scheme: dark) {
  html[data-theme="system"] {
    --bg: #0f172a;
    --card: #1e293b;
    --card-alt: #0f172a;
    --border: #334155;
    --text: #f1f5f9;
    --muted: #94a3b8;
    --accent: #2dd4bf;
    --accent-soft: #134e4a;
    --warm: #fbbf24;
    --warm-soft: #451a03;
    --shadow: 0 8px 28px rgba(0, 0, 0, 0.35);
  }
}
html[data-theme="dark"] {
  color-scheme: dark;
  --bg: #0f172a;
  --card: #1e293b;
  --card-alt: #0f172a;
  --border: #334155;
  --text: #f1f5f9;
  --muted: #94a3b8;
  --accent: #2dd4bf;
  --accent-soft: #134e4a;
  --warm: #fbbf24;
  --warm-soft: #451a03;
  --shadow: 0 8px 28px rgba(0, 0, 0, 0.35);
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 24px 16px 48px;
  background: var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "Microsoft YaHei", sans-serif;
  font-size: 14px;
  line-height: 1.55;
}
.container { max-width: 960px; margin: 0 auto; display: flex; flex-direction: column; gap: 18px; }
.topbar { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; }
.topbar-actions { display: flex; gap: 8px; }
.btn {
  border: 1px solid var(--border);
  background: var(--card);
  color: var(--text);
  border-radius: 8px;
  padding: 6px 12px;
  cursor: pointer;
  font-size: 12px;
}
.btn:hover { border-color: var(--accent); }
.hero {
  background: linear-gradient(135deg, var(--card) 0%, var(--card-alt) 100%);
  border: 1px solid var(--border);
  border-radius: 16px;
  padding: 26px 24px;
  box-shadow: var(--shadow);
}
.hero-badge {
  display: inline-block;
  padding: 3px 10px;
  border-radius: 999px;
  background: var(--accent-soft);
  color: var(--accent);
  font-size: 12px;
  font-weight: 600;
}
.hero-title { font-size: 28px; font-weight: 800; margin: 10px 0 6px; }
.hero-sub { color: var(--muted); font-size: 14px; }
.persona-box {
  margin-top: 16px;
  padding: 12px 14px;
  border-left: 4px solid var(--accent);
  background: var(--card-alt);
  border-radius: 8px;
}
.persona-title { font-weight: 700; font-size: 15px; color: var(--accent); }
.grid-4 { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; }
.grid-2 { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px; }
.card {
  background: var(--card);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 16px 18px;
  box-shadow: var(--shadow);
}
.card-title { font-size: 14px; font-weight: 700; margin-bottom: 10px; }
.kpi-label { font-size: 12px; color: var(--muted); }
.kpi-val { font-size: 24px; font-weight: 800; margin: 4px 0; }
.kpi-sub { font-size: 12px; color: var(--muted); }
.bar-track { height: 8px; border-radius: 999px; background: var(--border); overflow: hidden; margin: 6px 0; display: flex; }
.bar-fill { background: var(--accent); height: 100%; }
.bar-fill-warm { background: var(--warm); height: 100%; }
.month-cols { display: grid; grid-template-columns: repeat(12, minmax(0, 1fr)); gap: 6px; align-items: end; height: 140px; padding-top: 12px; }
.month-col { display: flex; flex-direction: column; align-items: center; gap: 4px; height: 100%; justify-content: flex-end; }
.month-bar { width: 100%; border-radius: 4px 4px 0 0; background: var(--accent); min-height: 3px; }
.month-lbl { font-size: 11px; color: var(--muted); }
.month-cnt { font-size: 10px; color: var(--muted); }
.list { display: flex; flex-direction: column; gap: 8px; }
.list-row {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  padding: 7px 10px;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--card-alt);
  font-size: 13px;
}
.highlight-box {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border);
  background: var(--card-alt);
}
.highlight-meta { font-size: 11px; color: var(--muted); margin-bottom: 4px; }
.cloud-wrap { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.cloud-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: 1px solid var(--border);
  border-radius: 999px;
  background: var(--card-alt);
  padding: 4px 10px;
}
.wx-emoji { display: inline-block; margin: 0 1px; font-size: 1.1em; vertical-align: text-bottom; }
.footer-note { text-align: center; font-size: 12px; color: var(--muted); margin-top: 8px; }
@media (max-width: 760px) {
  .grid-4 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .grid-2 { grid-template-columns: 1fr; }
}
@media print {
  body { background: #ffffff; color: #000000; padding: 0; }
  .topbar-actions { display: none; }
  .card, .hero { box-shadow: none; break-inside: avoid; }
}
</style>
</head>
"#;

const HTML_BODY: &str = r#"<body>
<div class="container">
  <div class="topbar">
    <div class="kpi-sub" id="metaHeader">ChatFolio 纯离线年度报告 · file:// 可双击浏览</div>
    <div class="topbar-actions">
      <button type="button" class="btn" id="themeBtn">切换主题</button>
      <button type="button" class="btn" id="printBtn">打印 / 存为 PDF</button>
    </div>
  </div>
  <div id="reportRoot"></div>
  <div class="footer-note">由 ChatFolio 纯离线计算生成 · 全程零网络请求与零云端上传</div>
</div>
"#;

const ANNUAL_VIEWER_SCRIPT: &str = r##"<script>
"use strict";
(function () {
  var EMOJI_MAP = {
    "[微笑]": "🙂", "[撇嘴]": "😒", "[色]": "😍", "[发呆]": "😳", "[得意]": "😎",
    "[流泪]": "😭", "[害羞]": "😊", "[大哭]": "😭", "[尴尬]": "😅", "[呲牙]": "😁",
    "[偷笑]": "🤭", "[白眼]": "🙄", "[抓狂]": "😫", "[再见]": "👋", "[鼓掌]": "👏",
    "[坏笑]": "😏", "[委屈]": "🥺", "[亲亲]": "😘", "[爱心]": "❤️", "[玫瑰]": "🌹",
    "[强]": "👍", "[握手]": "🤝", "[胜利]": "✌️", "[抱拳]": "🙏", "[OK]": "👌",
    "[捂脸]": "🤦", "[奸笑]": "😏", "[机智]": "🤓", "[吃瓜]": "🍉", "[加油]": "💪",
    "[旺柴]": "🐶", "[Doge]": "🐶", "[好的]": "👌", "[哇]": "🤩", "[666]": "🤙",
    "[破涕为笑]": "😂", "[笑哭]": "😂", "[嘿哈]": "😆", "[赞]": "👍", "[思考]": "🤔",
    "[裂开]": "🫠", "[苦涩]": "🥲", "[叹气]": "😮‍💨", "[比心]": "🫶", "[庆祝]": "🎉",
    "[Smile]": "🙂", "[Facepalm]": "🤦", "[Lol]": "😂", "[Heart]": "❤️"
  };

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) node.className = cls;
    if (typeof text === "string") node.textContent = text;
    return node;
  }

  function appendRich(parent, raw) {
    if (!raw) return;
    if (raw.indexOf("[") === -1) {
      parent.appendChild(document.createTextNode(raw));
      return;
    }
    var parts = raw.split(/(\[[^[\]\r\n]{1,16}\])/g);
    for (var i = 0; i < parts.length; i++) {
      var p = parts[i];
      if (!p) continue;
      if (EMOJI_MAP[p]) {
        var sp = el("span", "wx-emoji", EMOJI_MAP[p]);
        sp.title = p;
        sp.setAttribute("aria-label", p);
        parent.appendChild(sp);
      } else {
        parent.appendChild(document.createTextNode(p));
      }
    }
  }

  var report = window.__CHATFOLIO_ANNUAL_REPORT__;
  var root = document.getElementById("reportRoot");
  var themeBtn = document.getElementById("themeBtn");
  var printBtn = document.getElementById("printBtn");

  themeBtn.addEventListener("click", function () {
    var cur = document.documentElement.getAttribute("data-theme") || "system";
    var next = cur === "system" ? "light" : cur === "light" ? "dark" : "system";
    document.documentElement.setAttribute("data-theme", next);
  });
  printBtn.addEventListener("click", function () { window.print(); });

  if (!report) {
    root.appendChild(el("div", "card", "未检测到年度报告数据。"));
    return;
  }

  var isDuo = report.mode === "duo";
  document.title = report.year + " ChatFolio 年度聊天报告";

  var hero = el("section", "hero");
  hero.appendChild(el("span", "hero-badge", (isDuo ? "双人对话年报" : "个人年度总览") + " · " + report.year));
  hero.appendChild(el("h1", "hero-title", isDuo ? ("我与 " + (report.peer_title || report.peer_session_id || "好友") + " 的 " + report.year) : ((report.self_display_name || report.account_id) + " 的 " + report.year + " 年度聊天报告")));
  hero.appendChild(el("div", "hero-sub", "统计账号：" + report.account_id + " · 活跃天数 " + report.active_days + " 天 · 共 " + report.total_messages + " 条消息"));
  if (report.persona) {
    var pbox = el("div", "persona-box");
    pbox.appendChild(el("div", "persona-title", "年度画像：" + report.persona.title));
    pbox.appendChild(el("div", "kpi-sub", report.persona.summary));
    hero.appendChild(pbox);
  }
  root.appendChild(hero);

  var kpis = el("section", "grid-4");
  function addKpi(label, val, sub) {
    var c = el("div", "card");
    c.appendChild(el("div", "kpi-label", label));
    c.appendChild(el("div", "kpi-val", String(val)));
    c.appendChild(el("div", "kpi-sub", sub));
    kpis.appendChild(c);
  }
  addKpi("年度消息总量", report.total_messages, "发出 " + report.sent_messages + " / 收到 " + report.received_messages);
  addKpi("个人发送占比", (report.sent_ratio_x10 / 10).toFixed(1) + "%", "累计约 " + report.total_text_chars + " 字符");
  addKpi("最长连续畅聊", report.longest_streak_days + " 天", report.longest_streak_start ? (report.longest_streak_start + " ~ " + report.longest_streak_end) : "暂无连续区间");
  addKpi("最忙的一天", report.busiest_day ? (report.busiest_day.count + " 条") : "0 条", report.busiest_day ? report.busiest_day.date : "暂无数据");
  root.appendChild(kpis);

  if (isDuo && report.duo_metrics) {
    var dm = report.duo_metrics;
    var duoCard = el("section", "card");
    duoCard.appendChild(el("div", "card-title", "双人互动默契指标"));
    var dGrid = el("div", "grid-4");
    function addDuoStat(l, v, s) {
      var box = el("div", "highlight-box");
      box.appendChild(el("div", "kpi-label", l));
      box.appendChild(el("div", "kpi-val", String(v)));
      box.appendChild(el("div", "kpi-sub", s));
      dGrid.appendChild(box);
    }
    addDuoStat("共同活跃天数", dm.mutual_active_days + " 天", "双方当日均有发言");
    addDuoStat("主动发起对比", dm.self_initiated_days + " vs " + dm.peer_initiated_days, "我发起 / TA 发起天数");
    addDuoStat("平均消息字数", dm.self_avg_chars + " vs " + dm.peer_avg_chars, "我 / TA 每条平均字数");
    addDuoStat("最高互动日", dm.longest_single_day_count + " 条", dm.longest_single_day_date || "");
    duoCard.appendChild(dGrid);
    root.appendChild(duoCard);
  }

  var monthCard = el("section", "card");
  monthCard.appendChild(el("div", "card-title", report.year + " 年 12 个月对话曲线"));
  var maxM = 1;
  (report.monthly_trend || []).forEach(function (m) { if (m.total > maxM) maxM = m.total; });
  var cols = el("div", "month-cols");
  (report.monthly_trend || []).forEach(function (m) {
    var col = el("div", "month-col");
    col.appendChild(el("div", "month-cnt", m.total > 0 ? String(m.total) : ""));
    var bar = el("div", "month-bar");
    bar.style.height = Math.max(3, Math.round((m.total / maxM) * 92)) + "px";
    bar.title = m.month + " 共 " + m.total + " 条（发 " + m.sent + " / 收 " + m.received + "）";
    col.appendChild(bar);
    col.appendChild(el("div", "month-lbl", m.month.slice(5) + "月"));
    cols.appendChild(col);
  });
  monthCard.appendChild(cols);
  root.appendChild(monthCard);

  var midGrid = el("section", "grid-2");
  var schedCard = el("div", "card");
  var sch = report.schedule || {};
  schedCard.appendChild(el("div", "card-title", "早晚作息画像 · " + (sch.chronotype_label || "")));
  schedCard.appendChild(el("div", "kpi-sub", sch.chronotype_desc || ""));
  var slots = [
    ["清晨 (06-11时)", sch.morning_count || 0],
    ["午后 (12-17时)", sch.afternoon_count || 0],
    ["晚间 (18-22时)", sch.evening_count || 0],
    ["深夜 (23-05时)", sch.late_night_count || 0]
  ];
  var slotList = el("div", "list");
  slotList.style.marginTop = "10px";
  slots.forEach(function (pair) {
    slotList.appendChild(el("div", "list-row", "")).appendChild(el("span", "", pair[0]));
    slotList.lastChild.appendChild(el("strong", "", pair[1] + " 条"));
  });
  schedCard.appendChild(slotList);
  [
    ["清晨最早一条", sch.earliest_message],
    ["深夜最晚一条", sch.latest_night_message]
  ].forEach(function (pair) {
    if (!pair[1]) return;
    var hb = el("div", "highlight-box");
    hb.style.marginTop = "10px";
    hb.appendChild(el("div", "highlight-meta", pair[0] + " · " + pair[1].date + " " + pair[1].time_hms + " · " + pair[1].sender_name));
    var tx = el("div");
    appendRich(tx, pair[1].snippet || "");
    hb.appendChild(tx);
    schedCard.appendChild(hb);
  });
  midGrid.appendChild(schedCard);

  var momentCard = el("div", "card");
  momentCard.appendChild(el("div", "card-title", "年度首末纪念与媒体偏好"));
  [
    ["年度第一条消息", report.first_message_of_year],
    ["年度最后一条消息", report.last_message_of_year]
  ].forEach(function (pair) {
    if (!pair[1]) return;
    var hb = el("div", "highlight-box");
    hb.style.marginBottom = "10px";
    hb.appendChild(el("div", "highlight-meta", pair[0] + " · " + pair[1].date + " " + pair[1].time_hms + " · " + pair[1].session_title));
    var tx = el("div");
    appendRich(tx, pair[1].snippet || "");
    hb.appendChild(tx);
    momentCard.appendChild(hb);
  });
  var mediaList = el("div", "list");
  (report.media_distribution || []).slice(0, 6).forEach(function (md) {
    var row = el("div", "list-row");
    row.appendChild(el("span", "", md.label));
    row.appendChild(el("span", "", md.count + " 条 (" + (md.percent_x10 / 10).toFixed(1) + "%)"));
    mediaList.appendChild(row);
  });
  momentCard.appendChild(mediaList);
  midGrid.appendChild(momentCard);
  root.appendChild(midGrid);

  var botGrid = el("section", "grid-2");
  var kwCard = el("div", "card");
  kwCard.appendChild(el("div", "card-title", "年度关键词词云"));
  var cloud = el("div", "cloud-wrap");
  (report.annual_keywords || []).forEach(function (kw) {
    var chip = el("span", "cloud-chip");
    chip.style.fontSize = Math.max(12, Math.min(20, 11 + Math.round(kw.weight / 11))) + "px";
    chip.appendChild(el("span", "", kw.word));
    chip.appendChild(el("span", "kpi-sub", String(kw.count)));
    cloud.appendChild(chip);
  });
  kwCard.appendChild(cloud);
  botGrid.appendChild(kwCard);

  var rightCard = el("div", "card");
  if (!isDuo && Array.isArray(report.top_contacts) && report.top_contacts.length) {
    rightCard.appendChild(el("div", "card-title", "年度互动好友排行 & 高频表情"));
    var cl = el("div", "list");
    report.top_contacts.slice(0, 5).forEach(function (ct, idx) {
      var r = el("div", "list-row");
      r.appendChild(el("span", "", "#" + (idx + 1) + " " + ct.title));
      r.appendChild(el("span", "", ct.total_messages + " 条 · " + ct.active_days + " 天"));
      cl.appendChild(r);
    });
    rightCard.appendChild(cl);
  } else {
    rightCard.appendChild(el("div", "card-title", "年度高频微信表情"));
  }
  var emoWrap = el("div", "cloud-wrap");
  emoWrap.style.marginTop = "12px";
  (report.top_emoticons || []).slice(0, 12).forEach(function (em) {
    var ec = el("span", "cloud-chip");
    appendRich(ec, em.word);
    ec.appendChild(el("span", "kpi-sub", em.word + " ×" + em.count));
    emoWrap.appendChild(ec);
  });
  rightCard.appendChild(emoWrap);
  botGrid.appendChild(rightCard);
  root.appendChild(botGrid);
})();
</script>
"##;
