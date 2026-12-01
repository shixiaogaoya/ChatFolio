//! 纯 `file://` 协议离线 HTML 静态模板（零外链、零 DOM 字符串注入 API）。

/// 组装静态 HTML5 单页浏览宿主模板字节。
#[must_use]
pub(crate) fn render_index_html() -> String {
    [
        HTML_HEAD_AND_CSS,
        HTML_BODY,
        WECHAT_EMOTICON_SCRIPT,
        VIEWER_SCRIPT,
        HTML_TAIL,
    ]
    .concat()
}

const HTML_HEAD_AND_CSS: &str = r#"<!DOCTYPE html>
<html lang="zh-CN" data-theme="system">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ChatFolio 离线聊天归档</title>
<style>
:root {
  color-scheme: light dark;
  --bg: #f4f5f7;
  --panel: #ffffff;
  --panel-alt: #f8fafc;
  --border: #e2e8f0;
  --text: #0f172a;
  --muted: #64748b;
  --accent: #07c160;
  --accent-weak: #e8f8ef;
  --bubble-self: #95ec69;
  --bubble-self-text: #0f172a;
  --bubble-peer: #ffffff;
  --bubble-peer-text: #0f172a;
  --card-bg: #f8fafc;
  --warn-bg: #fef3c7;
  --warn-text: #92400e;
  --danger-bg: #fee2e2;
  --danger-text: #991b1b;
  --highlight-ring: #f59e0b;
  --mark-bg: #fde047;
  --mark-text: #0f172a;
  --shadow: 0 2px 10px rgba(15, 23, 42, 0.06);
}
@media (prefers-color-scheme: dark) {
  html[data-theme="system"] {
    --bg: #0f172a;
    --panel: #1e293b;
    --panel-alt: #0f172a;
    --border: #334155;
    --text: #f1f5f9;
    --muted: #94a3b8;
    --accent: #10b981;
    --accent-weak: #064e3b;
    --bubble-self: #166534;
    --bubble-self-text: #f0fdf4;
    --bubble-peer: #334155;
    --bubble-peer-text: #f8fafc;
    --card-bg: #0f172a;
    --warn-bg: #451a03;
    --warn-text: #fde68a;
    --danger-bg: #450a0a;
    --danger-text: #fecaca;
    --highlight-ring: #fbbf24;
    --mark-bg: #854d0e;
    --mark-text: #fef08a;
    --shadow: 0 2px 12px rgba(0, 0, 0, 0.35);
  }
}
html[data-theme="dark"] {
  color-scheme: dark;
  --bg: #0f172a;
  --panel: #1e293b;
  --panel-alt: #0f172a;
  --border: #334155;
  --text: #f1f5f9;
  --muted: #94a3b8;
  --accent: #10b981;
  --accent-weak: #064e3b;
  --bubble-self: #166534;
  --bubble-self-text: #f0fdf4;
  --bubble-peer: #334155;
  --bubble-peer-text: #f8fafc;
  --card-bg: #0f172a;
  --warn-bg: #451a03;
  --warn-text: #fde68a;
  --danger-bg: #450a0a;
  --danger-text: #fecaca;
  --highlight-ring: #fbbf24;
  --mark-bg: #854d0e;
  --mark-text: #fef08a;
  --shadow: 0 2px 12px rgba(0, 0, 0, 0.35);
}
* { box-sizing: border-box; }
html, body {
  margin: 0;
  padding: 0;
  height: 100%;
  background: var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "Microsoft YaHei", sans-serif;
  font-size: 14px;
}
.app {
  display: grid;
  grid-template-columns: 310px 1fr;
  height: 100vh;
}
.sidebar {
  background: var(--panel);
  border-right: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.brand {
  padding: 14px 16px;
  border-bottom: 1px solid var(--border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.brand-title { font-weight: 700; font-size: 15px; }
.brand-sub { font-size: 12px; color: var(--muted); }
.btn {
  border: 1px solid var(--border);
  background: var(--panel-alt);
  color: var(--text);
  border-radius: 6px;
  padding: 5px 10px;
  cursor: pointer;
  font-size: 12px;
  white-space: nowrap;
  flex-shrink: 0;
}
.btn:hover { border-color: var(--accent); }
.btn.active {
  background: var(--accent);
  border-color: var(--accent);
  color: #ffffff;
}
.btn-xs {
  padding: 2px 7px;
  font-size: 11px;
}
.sidebar-controls {
  padding: 10px 12px;
  border-bottom: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.input, .select {
  width: 100%;
  padding: 7px 10px;
  border-radius: 6px;
  border: 1px solid var(--border);
  background: var(--panel-alt);
  color: var(--text);
  font-size: 13px;
}
.stats-strip {
  padding: 8px 12px;
  font-size: 12px;
  color: var(--muted);
  border-bottom: 1px solid var(--border);
  background: var(--panel-alt);
}
.session-list {
  flex: 1;
  overflow-y: auto;
  padding: 6px;
}
.session-item {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px;
  border-radius: 8px;
  cursor: pointer;
  border: 1px solid transparent;
}
.session-item:hover { background: var(--panel-alt); }
.session-item.active {
  background: var(--accent-weak);
  border-color: var(--accent);
}
.avatar {
  width: 36px;
  height: 36px;
  border-radius: 8px;
  object-fit: cover;
  flex-shrink: 0;
  background: var(--border);
}
.avatar-fallback {
  width: 36px;
  height: 36px;
  border-radius: 8px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  font-size: 14px;
  background: var(--border);
  color: var(--text);
}
.session-meta { min-width: 0; flex: 1; }
.session-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.session-title {
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.session-count { font-size: 11px; color: var(--muted); flex-shrink: 0; }
.session-sub {
  font-size: 12px;
  color: var(--muted);
  margin-top: 2px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.main {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}
.chat-header {
  background: var(--panel);
  border-bottom: 1px solid var(--border);
  padding: 12px 18px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.chat-title-wrap { min-width: 0; }
.chat-title { font-size: 16px; font-weight: 700; }
.chat-sub { font-size: 12px; color: var(--muted); margin-top: 2px; }
.chat-search-wrap {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  width: min(560px, 100%);
}
.chat-search-wrap .select {
  width: auto;
  min-width: 124px;
  padding: 6px 8px;
  font-size: 12px;
}
.chat-search-wrap .input {
  flex: 1;
  min-width: 140px;
  width: auto;
}
.month-bar {
  background: var(--panel);
  border-bottom: 1px solid var(--border);
  padding: 8px 16px;
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  align-items: center;
  justify-content: space-between;
}
.month-pills-wrap {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  align-items: center;
  min-width: 0;
}
.month-pill {
  padding: 4px 10px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--panel-alt);
  color: var(--text);
  cursor: pointer;
  font-size: 12px;
}
.month-pill.active {
  background: var(--accent);
  border-color: var(--accent);
  color: #ffffff;
}
.day-strip {
  background: var(--panel-alt);
  border-bottom: 1px solid var(--border);
  padding: 5px 16px;
  display: none;
  flex-wrap: nowrap;
  overflow-x: auto;
  gap: 6px;
  align-items: center;
}
.day-strip.open { display: flex; }
.day-strip-label {
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  flex-shrink: 0;
}
.day-pill {
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--panel);
  color: var(--text);
  cursor: pointer;
  font-size: 11px;
  white-space: nowrap;
  flex-shrink: 0;
}
.day-pill:hover { border-color: var(--accent); }
.calendar-panel {
  display: none;
  background: var(--panel);
  border-bottom: 1px solid var(--border);
  padding: 12px 16px;
  gap: 12px;
  flex-direction: column;
}
.calendar-panel.open { display: flex; }
.calendar-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
}
.calendar-title { font-size: 13px; font-weight: 700; }
.calendar-grid {
  display: grid;
  grid-template-columns: repeat(7, minmax(36px, 1fr));
  gap: 5px;
  max-width: 480px;
}
.cal-weekday {
  text-align: center;
  font-size: 11px;
  color: var(--muted);
  padding: 2px 0;
}
.cal-cell {
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 4px 2px;
  text-align: center;
  background: var(--panel-alt);
  color: var(--muted);
  font-size: 11px;
  min-height: 40px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
}
.cal-cell.empty {
  border-color: transparent;
  background: transparent;
}
.cal-cell.has-msg {
  cursor: pointer;
  color: var(--text);
  background: var(--accent-weak);
  border-color: var(--accent);
}
.cal-cell.has-msg:hover { filter: brightness(0.96); }
.cal-day-num { font-weight: 600; font-size: 12px; }
.cal-day-cnt { font-size: 10px; color: var(--accent); }
.search-panel {
  display: none;
  background: var(--panel);
  border-bottom: 1px solid var(--border);
  max-height: 280px;
  flex-direction: column;
}
.search-panel.open { display: flex; }
.search-panel-head {
  padding: 8px 16px;
  border-bottom: 1px solid var(--border);
  background: var(--panel-alt);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
}
.search-panel-actions {
  display: flex;
  align-items: center;
  gap: 6px;
}
.search-panel-list {
  overflow-y: auto;
  padding: 8px 16px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.search-hit-item {
  border: 1px solid var(--border);
  background: var(--panel-alt);
  border-radius: 8px;
  padding: 8px 10px;
  cursor: pointer;
  display: flex;
  flex-direction: column;
  gap: 3px;
  text-align: left;
}
.search-hit-item:hover { border-color: var(--accent); }
.search-hit-meta {
  font-size: 11px;
  color: var(--muted);
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.search-hit-text {
  font-size: 13px;
  line-height: 1.45;
  word-break: break-word;
}
.search-hit {
  background: var(--mark-bg);
  color: var(--mark-text);
  border-radius: 3px;
  padding: 0 2px;
}
.jump-back-bar {
  display: none;
  background: var(--accent-weak);
  border-bottom: 1px solid var(--accent);
  padding: 6px 16px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
}
.jump-back-bar.open { display: flex; }
.notice-banner {
  margin: 10px 18px 0;
  padding: 8px 12px;
  border-radius: 8px;
  background: var(--warn-bg);
  color: var(--warn-text);
  font-size: 12px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.error-banner {
  margin: 12px 18px 0;
  padding: 10px 14px;
  border-radius: 8px;
  background: var(--danger-bg);
  color: var(--danger-text);
  font-size: 13px;
}
.message-viewport {
  flex: 1;
  overflow-y: auto;
  padding: 18px;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.date-divider {
  align-self: center;
  padding: 3px 12px;
  border-radius: 999px;
  background: var(--panel);
  border: 1px solid var(--border);
  color: var(--muted);
  font-size: 11px;
  font-weight: 600;
  margin-top: 4px;
}
.date-divider.msg-highlight {
  border-color: var(--highlight-ring);
  box-shadow: 0 0 0 2px var(--highlight-ring);
}
.empty-state {
  margin: auto;
  text-align: center;
  color: var(--muted);
  max-width: 420px;
  line-height: 1.6;
}
.msg-system {
  align-self: center;
  background: var(--panel);
  border: 1px solid var(--border);
  color: var(--muted);
  border-radius: 999px;
  padding: 4px 12px;
  font-size: 12px;
  max-width: 85%;
  text-align: center;
}
.msg-row {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  max-width: 82%;
  border-radius: 10px;
  transition: box-shadow 0.25s ease;
}
.msg-row.self {
  align-self: flex-end;
  flex-direction: row-reverse;
}
.msg-row.msg-highlight .bubble,
.msg-system.msg-highlight {
  outline: 2px solid var(--highlight-ring);
  box-shadow: 0 0 0 4px rgba(245, 158, 11, 0.22);
}
.msg-col {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}
.msg-row.self .msg-col { align-items: flex-end; }
.msg-meta {
  font-size: 11px;
  color: var(--muted);
  display: flex;
  gap: 8px;
}
.bubble {
  padding: 10px 13px;
  border-radius: 10px;
  background: var(--bubble-peer);
  color: var(--bubble-peer-text);
  box-shadow: var(--shadow);
  border: 1px solid var(--border);
  max-width: 100%;
  word-break: break-word;
}
.msg-row.self .bubble {
  background: var(--bubble-self);
  color: var(--bubble-self-text);
}
.text-body {
  white-space: pre-wrap;
  line-height: 1.5;
}
.wx-emoji {
  display: inline-block;
  margin: 0 1px;
  font-size: 1.12em;
  line-height: 1;
  vertical-align: text-bottom;
}
.quote-box {
  margin-top: 8px;
  padding: 8px 10px;
  border-left: 3px solid var(--accent);
  background: var(--card-bg);
  border-radius: 6px;
  font-size: 12px;
  color: var(--muted);
}
.quote-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 3px;
}
.quote-sender { font-weight: 600; color: var(--text); }
.card {
  background: var(--card-bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 10px 12px;
  min-width: 220px;
  max-width: 380px;
}
.card-badge {
  display: inline-block;
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 4px;
  background: var(--accent-weak);
  color: var(--accent);
  margin-bottom: 5px;
  font-weight: 600;
}
.card-title { font-weight: 600; margin-bottom: 4px; }
.card-sub { font-size: 12px; color: var(--muted); margin-bottom: 6px; }
.card-details {
  display: flex;
  flex-direction: column;
  gap: 3px;
  font-size: 12px;
  color: var(--muted);
}
.card-link {
  display: inline-block;
  margin-top: 6px;
  margin-right: 10px;
  color: var(--accent);
  text-decoration: underline;
  word-break: break-all;
  font-size: 12px;
}
.media-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-top: 6px;
}
.media-img {
  max-width: 280px;
  max-height: 280px;
  border-radius: 8px;
  cursor: zoom-in;
  display: block;
}
.emoji-img {
  max-width: 140px;
  max-height: 140px;
  border-radius: 6px;
  cursor: zoom-in;
  display: block;
}
.media-note {
  margin-top: 6px;
  padding: 4px 8px;
  border-radius: 6px;
  background: var(--warn-bg);
  color: var(--warn-text);
  font-size: 12px;
}
.media-video {
  display: block;
  max-width: 320px;
  max-height: 260px;
  width: 100%;
  border-radius: 8px;
  margin-top: 6px;
  background: #000000;
}
.voice-player {
  width: 250px;
  max-width: 100%;
  margin-top: 6px;
}
.modal-backdrop {
  position: fixed;
  inset: 0;
  background: rgba(15, 23, 42, 0.78);
  display: none;
  align-items: center;
  justify-content: center;
  padding: 20px;
  z-index: 1000;
}
.modal-backdrop.open { display: flex; }
.modal-card {
  background: var(--panel);
  color: var(--text);
  border: 1px solid var(--border);
  border-radius: 12px;
  max-width: 740px;
  width: 100%;
  max-height: 86vh;
  display: flex;
  flex-direction: column;
  box-shadow: var(--shadow);
}
.modal-header {
  padding: 12px 16px;
  border-bottom: 1px solid var(--border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-weight: 700;
}
.modal-body {
  padding: 14px 16px;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.forward-node {
  border-left: 2px solid var(--border);
  padding-left: 10px;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.forward-head { font-size: 12px; color: var(--muted); }
.forward-summary { white-space: pre-wrap; line-height: 1.45; }
.lightbox-shell {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
  max-width: 94vw;
  max-height: 92vh;
}
.lightbox-bar {
  display: flex;
  align-items: center;
  justify-content: center;
  flex-wrap: wrap;
  gap: 8px;
  color: #f8fafc;
  font-size: 12px;
}
.lightbox-img {
  max-width: 92vw;
  max-height: 80vh;
  border-radius: 8px;
  background: #000000;
}
.lightbox-video {
  max-width: 92vw;
  max-height: 80vh;
  border-radius: 8px;
  background: #000000;
}
@media (max-width: 820px) {
  .app { grid-template-columns: 1fr; grid-template-rows: 270px 1fr; }
  .sidebar { border-right: none; border-bottom: 1px solid var(--border); }
  .msg-row { max-width: 94%; }
}
</style>
</head>
"#;

const HTML_BODY: &str = r#"<body>
<div class="app">
  <aside class="sidebar">
    <div class="brand">
      <div>
        <div class="brand-title">ChatFolio 离线归档</div>
        <div class="brand-sub" id="archiveSubtitle">正在加载索引...</div>
      </div>
      <button type="button" class="btn" id="themeToggleBtn">主题: 跟随系统</button>
    </div>
    <div class="sidebar-controls">
      <select class="select" id="accountSelect" aria-label="选择账号"></select>
      <input class="input" id="sessionSearchInput" type="search" placeholder="搜索会话名称或 ID...">
    </div>
    <div class="stats-strip" id="statsStrip">等待 manifest.js...</div>
    <div class="session-list" id="sessionList"></div>
  </aside>

  <main class="main">
    <div class="chat-header">
      <div class="chat-title-wrap">
        <div class="chat-title" id="chatTitle">请选择会话</div>
        <div class="chat-sub" id="chatSubtitle">纯离线 file:// JSONP 分片浏览</div>
      </div>
      <div class="chat-search-wrap">
        <select class="select" id="searchScopeSelect" aria-label="检索范围">
          <option value="month">仅当前月份</option>
          <option value="session">当前会话跨月</option>
          <option value="account">当前账号全会话</option>
        </select>
        <input class="input" id="msgSearchInput" type="search" placeholder="检索关键字（跨月/全会话按回车搜索）...">
        <button type="button" class="btn" id="msgSearchRunBtn">搜索</button>
        <button type="button" class="btn" id="msgSearchClearBtn">清空</button>
      </div>
    </div>
    <div class="month-bar">
      <div class="month-pills-wrap" id="monthBar"></div>
      <button type="button" class="btn" id="calendarToggleBtn">日历跳转</button>
    </div>
    <div class="day-strip" id="dayStrip"></div>
    <div class="calendar-panel" id="calendarPanel"></div>
    <div class="search-panel" id="searchResultsPanel">
      <div class="search-panel-head">
        <span id="searchResultsStatus">检索就绪</span>
        <div class="search-panel-actions">
          <button type="button" class="btn btn-xs" id="searchStopBtn" style="display:none;">停止检索</button>
          <button type="button" class="btn btn-xs" id="searchPanelCloseBtn">收起</button>
        </div>
      </div>
      <div class="search-panel-list" id="searchResultsList"></div>
    </div>
    <div class="jump-back-bar" id="jumpBackBar">
      <span id="jumpBackLabel">已定位到引用原文</span>
      <button type="button" class="btn btn-xs" id="jumpBackBtn">返回引用位置</button>
    </div>
    <div class="notice-banner" id="noticeBanner" style="display:none;"></div>
    <div class="error-banner" id="errorBanner" style="display:none;"></div>
    <div class="message-viewport" id="messageViewport">
      <div class="empty-state">请从左侧选择会话与月份开始浏览。</div>
    </div>
  </main>
</div>

<div class="modal-backdrop" id="forwardModal">
  <div class="modal-card">
    <div class="modal-header">
      <span id="forwardModalTitle">合并转发内容</span>
      <button type="button" class="btn" id="forwardModalCloseBtn">关闭</button>
    </div>
    <div class="modal-body" id="forwardModalBody"></div>
  </div>
</div>

<div class="modal-backdrop" id="lightboxModal">
  <div class="lightbox-shell" id="lightboxShell">
    <img class="lightbox-img" id="lightboxImg" alt="媒体预览" style="display:none;">
    <video class="lightbox-video" id="lightboxVideo" controls style="display:none;"></video>
    <div class="lightbox-bar">
      <button type="button" class="btn" id="lightboxPrevBtn">上一项</button>
      <span id="lightboxCaption">媒体预览</span>
      <button type="button" class="btn" id="lightboxNextBtn">下一项</button>
      <a class="btn" id="lightboxDownloadLink" download style="text-decoration:none;display:none;">保存文件</a>
      <button type="button" class="btn" id="lightboxCloseBtn">关闭</button>
    </div>
  </div>
</div>
"#;

const WECHAT_EMOTICON_SCRIPT: &str = r#"<script>
"use strict";
(function () {
  var WECHAT_EMOTICON_MAP = {
    "[微笑]": "🙂", "[撇嘴]": "😒", "[色]": "😍", "[发呆]": "😳", "[得意]": "😎",
    "[流泪]": "😭", "[害羞]": "😊", "[闭嘴]": "🤐", "[睡]": "😴", "[大哭]": "😭",
    "[尴尬]": "😅", "[发怒]": "😠", "[调皮]": "😜", "[呲牙]": "😁", "[惊讶]": "😮",
    "[难过]": "😔", "[囧]": "😓", "[抓狂]": "😫", "[吐]": "🤮", "[偷笑]": "🤭",
    "[愉快]": "😄", "[白眼]": "🙄", "[傲慢]": "😤", "[困]": "😪", "[惊恐]": "😱",
    "[流汗]": "😰", "[憨笑]": "😄", "[悠闲]": "😌", "[奋斗]": "😤", "[咒骂]": "🤬",
    "[疑问]": "❓", "[嘘]": "🤫", "[晕]": "😵", "[衰]": "😞", "[骷髅]": "💀",
    "[敲打]": "🤕", "[再见]": "👋", "[擦汗]": "😅", "[抠鼻]": "🤪", "[鼓掌]": "👏",
    "[坏笑]": "😏", "[左哼哼]": "😤", "[右哼哼]": "😤", "[哈欠]": "🥱", "[鄙视]": "😒",
    "[委屈]": "🥺", "[快哭了]": "😢", "[阴险]": "😏", "[亲亲]": "😘", "[可怜]": "🥺",
    "[菜刀]": "🔪", "[西瓜]": "🍉", "[啤酒]": "🍺", "[咖啡]": "☕", "[猪头]": "🐷",
    "[玫瑰]": "🌹", "[凋谢]": "🥀", "[嘴唇]": "💋", "[爱心]": "❤️", "[心碎]": "💔",
    "[蛋糕]": "🎂", "[炸弹]": "💣", "[便便]": "💩", "[月亮]": "🌙", "[太阳]": "☀️",
    "[拥抱]": "🤗", "[强]": "👍", "[弱]": "👎", "[握手]": "🤝", "[胜利]": "✌️",
    "[抱拳]": "🙏", "[勾引]": "😏", "[拳头]": "✊", "[OK]": "👌", "[跳跳]": "😄",
    "[发抖]": "🥶", "[怄火]": "😡", "[转圈]": "💫", "[磕头]": "🙇", "[回头]": "👀",
    "[跳绳]": "🏃", "[投降]": "🏳️", "[捂脸]": "🤦", "[奸笑]": "😏", "[机智]": "🤓",
    "[皱眉]": "😟", "[耶]": "✌️", "[吃瓜]": "🍉", "[加油]": "💪", "[汗]": "💦",
    "[天啊]": "😱", "[Emm]": "🤔", "[社会社会]": "😎", "[旺柴]": "🐶", "[好的]": "👌",
    "[打脸]": "🤦", "[哇]": "🤩", "[翻白眼]": "🙄", "[666]": "🤙", "[让我看看]": "👀",
    "[叹气]": "😮‍💨", "[苦涩]": "🥲", "[裂开]": "🫠", "[破涕为笑]": "😂", "[笑哭]": "😂",
    "[嘿哈]": "😆", "[鸡]": "🐔", "[红包]": "🧧", "[發]": "🀄", "[福]": "🧧",
    "[庆祝]": "🎉", "[烟花]": "🎆", "[爆竹]": "🧨", "[合十]": "🙏", "[比心]": "🫶",
    "[礼物]": "🎁", "[锦鲤]": "🐟", "[星星]": "⭐", "[鲜花]": "💐", "[干杯]": "🍻",
    "[赞]": "👍", "[踩]": "👎", "[爱你]": "🥰", "[飞吻]": "😘", "[晕了]": "😵‍💫",
    "[思考]": "🤔", "[无语]": "😑", "[微笑着哭]": "🥲",
    "[Smile]": "🙂", "[Grimace]": "😬", "[Drool]": "🤤", "[Scowl]": "😳", "[Chill]": "😎",
    "[Sob]": "😭", "[Shy]": "😊", "[Silent]": "🤐", "[Sleep]": "😴", "[Cry]": "😭",
    "[Awkward]": "😅", "[Angry]": "😠", "[Tongue]": "😜", "[Grin]": "😁", "[Surprise]": "😮",
    "[Frown]": "😔", "[Blush]": "😊", "[Scream]": "😫", "[Puke]": "🤮", "[Chuckle]": "🤭",
    "[Joyful]": "😄", "[Slight]": "🙄", "[Smug]": "😤", "[Drowsy]": "😪", "[Panic]": "😱",
    "[Sweat]": "😰", "[Laugh]": "😄", "[Commando]": "😌", "[Determined]": "😤", "[Scold]": "🤬",
    "[Shocked]": "🤯", "[Shhh]": "🤫", "[Dizzy]": "😵", "[Toasted]": "😞", "[Skull]": "💀",
    "[Hammer]": "🤕", "[Wave]": "👋", "[Speechless]": "😅", "[NosePick]": "🤪", "[Clap]": "👏",
    "[Trick]": "😏", "[Bah！L]": "😤", "[Bah！R]": "😤", "[Yawn]": "🥱", "[Pooh-pooh]": "😒",
    "[Shrunken]": "🥺", "[TearingUp]": "😢", "[Sly]": "😏", "[Kiss]": "😘", "[Whimper]": "🥺",
    "[Cleaver]": "🔪", "[Watermelon]": "🍉", "[Beer]": "🍺", "[Coffee]": "☕", "[Pig]": "🐷",
    "[Rose]": "🌹", "[Wilt]": "🥀", "[Lips]": "💋", "[Heart]": "❤️", "[BrokenHeart]": "💔",
    "[Cake]": "🎂", "[Bomb]": "💣", "[Poop]": "💩", "[Moon]": "🌙", "[Sun]": "☀️",
    "[Hug]": "🤗", "[ThumbsUp]": "👍", "[ThumbsDown]": "👎", "[Shake]": "🤝", "[Peace]": "✌️",
    "[Fight]": "🙏", "[Beckon]": "😏", "[Fist]": "✊", "[Facepalm]": "🤦", "[Smirk]": "😏",
    "[Smart]": "🤓", "[Concerned]": "😟", "[Hey]": "😆", "[Doge]": "🐶", "[LetMeSee]": "👀",
    "[Sigh]": "😮‍💨", "[Hurt]": "🥲", "[Broken]": "🫠", "[Lol]": "😂", "[Wow]": "🤩",
    "[Sweats]": "💦", "[Packet]": "🧧", "[Party]": "🎉", "[Blessing]": "🧧"
  };
  var EMOTICON_REGEX = /(\[[^[\]\r\n]{1,16}\])/g;
  window.__CHATFOLIO_APPEND_RICH_TEXT__ = function (parent, text, query) {
    if (!text) return;
    var q = typeof query === "string" ? query.trim().toLowerCase() : "";
    function appendHighlighted(target, segment) {
      if (!segment) return;
      if (!q) {
        target.appendChild(document.createTextNode(segment));
        return;
      }
      var lower = segment.toLowerCase();
      var start = 0;
      while (start < segment.length) {
        var idx = lower.indexOf(q, start);
        if (idx === -1) {
          target.appendChild(document.createTextNode(segment.slice(start)));
          break;
        }
        if (idx > start) {
          target.appendChild(document.createTextNode(segment.slice(start, idx)));
        }
        var mk = document.createElement("mark");
        mk.className = "search-hit";
        mk.textContent = segment.slice(idx, idx + q.length);
        target.appendChild(mk);
        start = idx + q.length;
      }
    }
    if (text.indexOf("[") === -1) {
      appendHighlighted(parent, text);
      return;
    }
    var parts = text.split(EMOTICON_REGEX);
    for (var i = 0; i < parts.length; i++) {
      var part = parts[i];
      if (!part) continue;
      if (part.charAt(0) === "[" && part.charAt(part.length - 1) === "]") {
        var glyph = WECHAT_EMOTICON_MAP[part];
        if (glyph) {
          var sp = document.createElement("span");
          sp.className = "wx-emoji";
          sp.setAttribute("role", "img");
          sp.setAttribute("aria-label", part);
          sp.title = part;
          sp.textContent = glyph;
          parent.appendChild(sp);
          continue;
        }
      }
      appendHighlighted(parent, part);
    }
  };
})();
</script>
"#;

const VIEWER_SCRIPT: &str = r#"<script>
"use strict";
(function () {
  var manifestData = null;
  var loadedChunks = Object.create(null);
  var inFlightWaiters = Object.create(null);
  var chunkQueue = [];
  var activeScriptLoading = false;
  var searchRunCounter = 0;
  var galleryItems = [];
  var galleryIndex = -1;
  var highlightTimer = null;

  var state = {
    accountKey: null,
    sessionHash: null,
    month: null,
    sessionQuery: "",
    msgQuery: "",
    searchScope: "month",
    calendarOpen: false,
    theme: "system",
    lastJumpOrigin: null
  };

  var elAccountSelect = document.getElementById("accountSelect");
  var elSessionSearch = document.getElementById("sessionSearchInput");
  var elSessionList = document.getElementById("sessionList");
  var elStatsStrip = document.getElementById("statsStrip");
  var elArchiveSub = document.getElementById("archiveSubtitle");
  var elChatTitle = document.getElementById("chatTitle");
  var elChatSub = document.getElementById("chatSubtitle");
  var elMonthBar = document.getElementById("monthBar");
  var elDayStrip = document.getElementById("dayStrip");
  var elCalendarToggle = document.getElementById("calendarToggleBtn");
  var elCalendarPanel = document.getElementById("calendarPanel");
  var elSearchScope = document.getElementById("searchScopeSelect");
  var elMsgSearch = document.getElementById("msgSearchInput");
  var elMsgSearchRun = document.getElementById("msgSearchRunBtn");
  var elMsgClear = document.getElementById("msgSearchClearBtn");
  var elSearchPanel = document.getElementById("searchResultsPanel");
  var elSearchStatus = document.getElementById("searchResultsStatus");
  var elSearchStop = document.getElementById("searchStopBtn");
  var elSearchClose = document.getElementById("searchPanelCloseBtn");
  var elSearchList = document.getElementById("searchResultsList");
  var elJumpBackBar = document.getElementById("jumpBackBar");
  var elJumpBackLabel = document.getElementById("jumpBackLabel");
  var elJumpBackBtn = document.getElementById("jumpBackBtn");
  var elNoticeBanner = document.getElementById("noticeBanner");
  var elViewport = document.getElementById("messageViewport");
  var elErrorBanner = document.getElementById("errorBanner");
  var elThemeBtn = document.getElementById("themeToggleBtn");
  var elForwardModal = document.getElementById("forwardModal");
  var elForwardTitle = document.getElementById("forwardModalTitle");
  var elForwardBody = document.getElementById("forwardModalBody");
  var elForwardClose = document.getElementById("forwardModalCloseBtn");
  var elLightbox = document.getElementById("lightboxModal");
  var elLightboxImg = document.getElementById("lightboxImg");
  var elLightboxVideo = document.getElementById("lightboxVideo");
  var elLightboxCaption = document.getElementById("lightboxCaption");
  var elLightboxPrev = document.getElementById("lightboxPrevBtn");
  var elLightboxNext = document.getElementById("lightboxNextBtn");
  var elLightboxDownload = document.getElementById("lightboxDownloadLink");
  var elLightboxClose = document.getElementById("lightboxCloseBtn");

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (typeof text === "string") node.textContent = text;
    return node;
  }

  function clearChildren(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  function appendRichText(parent, text, query) {
    if (window.__CHATFOLIO_APPEND_RICH_TEXT__) {
      window.__CHATFOLIO_APPEND_RICH_TEXT__(parent, text, query);
    } else if (text) {
      parent.appendChild(document.createTextNode(text));
    }
  }

  function showError(msg) {
    if (!msg) {
      elErrorBanner.style.display = "none";
      elErrorBanner.textContent = "";
      return;
    }
    elErrorBanner.style.display = "block";
    elErrorBanner.textContent = msg;
  }

  function showNotice(msg) {
    clearChildren(elNoticeBanner);
    if (!msg) {
      elNoticeBanner.style.display = "none";
      return;
    }
    elNoticeBanner.style.display = "flex";
    elNoticeBanner.appendChild(el("span", "", msg));
    var closeBtn = el("button", "btn btn-xs", "知道了");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", function () { showNotice(""); });
    elNoticeBanner.appendChild(closeBtn);
  }

  function isSafeAssetPath(rel) {
    return typeof rel === "string" && /^assets\/[0-9a-f]{64}\.[a-z0-9]+$/i.test(rel);
  }

  function isSafeChunkPath(rel) {
    return typeof rel === "string" &&
      /^data\/accounts\/[A-Za-z0-9_-]+\/sessions\/[0-9a-f]+\/(?:[0-9]{4}-[0-9]{2}|unknown-date)\.js$/.test(rel);
  }

  function isSafeHttpUrl(raw) {
    return typeof raw === "string" && /^https?:\/\//i.test(raw.trim());
  }

  function isAnimatedAsset(rel, mime) {
    var m = typeof mime === "string" ? mime.toLowerCase() : "";
    if (m === "image/gif" || m === "image/webp") return true;
    return typeof rel === "string" && /\.(gif|webp)$/i.test(rel);
  }

  function formatBytes(bytes) {
    if (typeof bytes !== "number" || bytes < 0) return "";
    if (bytes < 1024) return bytes + " B";
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
    return (bytes / (1024 * 1024)).toFixed(2) + " MB";
  }

  function extractMsgDate(msg) {
    var lbl = (msg && typeof msg.time_label === "string") ? msg.time_label : "";
    var match = /^([0-9]{4}-[0-9]{2}-[0-9]{2})/.exec(lbl);
    return match ? match[1] : "unknown-date";
  }

  function applyTheme(theme) {
    state.theme = theme;
    document.documentElement.setAttribute("data-theme", theme);
    var label = theme === "light" ? "主题: 浅色" : theme === "dark" ? "主题: 深色" : "主题: 跟随系统";
    elThemeBtn.textContent = label;
  }

  elThemeBtn.addEventListener("click", function () {
    var next = state.theme === "system" ? "light" : state.theme === "light" ? "dark" : "system";
    applyTheme(next);
  });

  function chunkCacheKey(accountKey, sessionHash, month) {
    return accountKey + "/" + sessionHash + "/" + month;
  }

  function findAccount(accountKey) {
    if (!manifestData || !Array.isArray(manifestData.accounts)) return null;
    for (var i = 0; i < manifestData.accounts.length; i++) {
      if (manifestData.accounts[i].account_key === accountKey) return manifestData.accounts[i];
    }
    return null;
  }

  function getActiveAccount() {
    return findAccount(state.accountKey) || (manifestData && manifestData.accounts && manifestData.accounts[0]) || null;
  }

  function findSession(account, sessionHash) {
    if (!account || !Array.isArray(account.sessions)) return null;
    for (var i = 0; i < account.sessions.length; i++) {
      if (account.sessions[i].session_hash === sessionHash) return account.sessions[i];
    }
    return null;
  }

  function getActiveSession(account) {
    return findSession(account, state.sessionHash) || (account && account.sessions && account.sessions[0]) || null;
  }

  function findMonthEntry(sess, month) {
    if (!sess || !Array.isArray(sess.months)) return null;
    for (var i = 0; i < sess.months.length; i++) {
      if (sess.months[i].month === month) return sess.months[i];
    }
    return null;
  }

  function pumpChunkQueue() {
    if (activeScriptLoading || !chunkQueue.length) return;
    var job = chunkQueue.shift();
    if (loadedChunks[job.key]) {
      finishChunkWaiters(job.key, true);
      pumpChunkQueue();
      return;
    }
    activeScriptLoading = true;
    var script = document.createElement("script");
    script.setAttribute("data-chunk-key", job.key);
    script.src = job.scriptPath;
    function settle(ok, errText) {
      activeScriptLoading = false;
      if (script.parentNode) script.parentNode.removeChild(script);
      finishChunkWaiters(job.key, ok, errText);
      pumpChunkQueue();
    }
    script.onload = function () {
      if (loadedChunks[job.key]) {
        settle(true);
      } else {
        settle(false, "分片脚本未注册有效消息数据：" + job.scriptPath);
      }
    };
    script.onerror = function () {
      settle(false, "读取分片文件失败（file:// 路径缺失或被拦截）：" + job.scriptPath);
    };
    document.body.appendChild(script);
  }

  function finishChunkWaiters(key, ok, errText) {
    var waiters = inFlightWaiters[key];
    delete inFlightWaiters[key];
    if (!waiters || !waiters.length) return;
    waiters.forEach(function (cb) {
      try {
        cb(ok, loadedChunks[key] || [], errText);
      } catch (_e) {
        // 忽略单个回调异常，避免阻断队列
      }
    });
  }

  function ensureChunkLoaded(accountKey, sessionHash, monthEntry, onDone) {
    var key = chunkCacheKey(accountKey, sessionHash, monthEntry.month);
    if (loadedChunks[key]) {
      onDone(true, loadedChunks[key]);
      return;
    }
    if (!isSafeChunkPath(monthEntry.script_path)) {
      onDone(false, [], "分片路径校验失败：" + monthEntry.script_path);
      return;
    }
    if (inFlightWaiters[key]) {
      inFlightWaiters[key].push(onDone);
      return;
    }
    inFlightWaiters[key] = [onDone];
    chunkQueue.push({ key: key, scriptPath: monthEntry.script_path });
    pumpChunkQueue();
  }

  function renderAccountSelect() {
    clearChildren(elAccountSelect);
    if (!manifestData || !manifestData.accounts.length) return;
    manifestData.accounts.forEach(function (acc) {
      var opt = document.createElement("option");
      opt.value = acc.account_key;
      opt.textContent = acc.display_name + " (" + acc.wxid + ")";
      if (acc.account_key === state.accountKey) opt.selected = true;
      elAccountSelect.appendChild(opt);
    });
  }

  function renderAvatar(srcPath, fallbackLabel) {
    var ch = (fallbackLabel || "?").trim().charAt(0) || "?";
    if (isSafeAssetPath(srcPath)) {
      var img = el("img", "avatar");
      img.alt = fallbackLabel || "头像";
      img.loading = "lazy";
      img.addEventListener("error", function () {
        if (img.parentNode) {
          img.parentNode.replaceChild(el("div", "avatar-fallback", ch.toUpperCase()), img);
        }
      });
      img.src = srcPath;
      return img;
    }
    return el("div", "avatar-fallback", ch.toUpperCase());
  }

  function renderSessionList() {
    clearChildren(elSessionList);
    var acc = getActiveAccount();
    if (!acc || !acc.sessions.length) {
      elSessionList.appendChild(el("div", "empty-state", "当前账号暂无符合筛选条件的导出会话。"));
      return;
    }
    var q = state.sessionQuery.trim().toLowerCase();
    var matched = acc.sessions.filter(function (s) {
      if (!q) return true;
      return s.title.toLowerCase().indexOf(q) !== -1 || s.session_id.toLowerCase().indexOf(q) !== -1;
    });
    if (!matched.length) {
      elSessionList.appendChild(el("div", "empty-state", "没有匹配的会话。"));
      return;
    }
    matched.forEach(function (sess) {
      var item = el("div", "session-item" + (sess.session_hash === state.sessionHash ? " active" : ""));
      item.appendChild(renderAvatar(sess.avatar_path, sess.title));
      var meta = el("div", "session-meta");
      var top = el("div", "session-top");
      top.appendChild(el("span", "session-title", sess.title));
      top.appendChild(el("span", "session-count", sess.total_messages + " 条"));
      meta.appendChild(top);
      meta.appendChild(el("div", "session-sub", (sess.is_group ? "[群聊] " : "") + sess.session_id));
      item.appendChild(meta);
      item.addEventListener("click", function () { selectSession(sess); });
      elSessionList.appendChild(item);
    });
  }

  function renderMonthBar(sess) {
    clearChildren(elMonthBar);
    if (!sess || !sess.months.length) return;
    sess.months.forEach(function (m) {
      var btn = el("button", "month-pill" + (m.month === state.month ? " active" : ""), m.month + " (" + m.message_count + ")");
      btn.type = "button";
      btn.addEventListener("click", function () { selectMonth(sess, m); });
      elMonthBar.appendChild(btn);
    });
  }

  function renderDayStrip(sess) {
    clearChildren(elDayStrip);
    var monthEntry = findMonthEntry(sess, state.month);
    if (!monthEntry || !Array.isArray(monthEntry.days) || !monthEntry.days.length) {
      elDayStrip.classList.remove("open");
      return;
    }
    elDayStrip.classList.add("open");
    elDayStrip.appendChild(el("span", "day-strip-label", "当月日期:"));
    monthEntry.days.forEach(function (d) {
      var shortDate = d.date.indexOf("-") !== -1 ? d.date.slice(5) : d.date;
      var pill = el("button", "day-pill", shortDate + " (" + d.count + ")");
      pill.type = "button";
      pill.title = "跳转到 " + d.date;
      pill.addEventListener("click", function () {
        jumpToDate(state.accountKey, sess.session_hash, monthEntry.month, d.date);
      });
      elDayStrip.appendChild(pill);
    });
  }

  function renderCalendarPanel(sess) {
    clearChildren(elCalendarPanel);
    if (!state.calendarOpen) {
      elCalendarPanel.classList.remove("open");
      elCalendarToggle.classList.remove("active");
      return;
    }
    elCalendarPanel.classList.add("open");
    elCalendarToggle.classList.add("active");
    if (!sess || !sess.months.length) {
      elCalendarPanel.appendChild(el("div", "brand-sub", "当前会话暂无可用日历索引。"));
      return;
    }
    var monthEntry = findMonthEntry(sess, state.month) || sess.months[sess.months.length - 1];
    var head = el("div", "calendar-head");
    head.appendChild(el("div", "calendar-title", "日历快捷跳转 · " + monthEntry.month + "（共 " + monthEntry.message_count + " 条）"));
    var closeBtn = el("button", "btn btn-xs", "收起日历");
    closeBtn.type = "button";
    closeBtn.addEventListener("click", function () {
      state.calendarOpen = false;
      renderCalendarPanel(sess);
    });
    head.appendChild(closeBtn);
    elCalendarPanel.appendChild(head);

    var ymMatch = /^([0-9]{4})-([0-9]{2})$/.exec(monthEntry.month);
    if (!ymMatch) {
      var extraDays = Array.isArray(monthEntry.days) ? monthEntry.days : [];
      var wrap = el("div", "month-pills-wrap");
      extraDays.forEach(function (d) {
        var b = el("button", "day-pill", d.date + " (" + d.count + ")");
        b.type = "button";
        b.addEventListener("click", function () {
          jumpToDate(state.accountKey, sess.session_hash, monthEntry.month, d.date);
        });
        wrap.appendChild(b);
      });
      elCalendarPanel.appendChild(wrap);
      return;
    }

    var yearNum = parseInt(ymMatch[1], 10);
    var monthNum = parseInt(ymMatch[2], 10);
    var dayCountMap = Object.create(null);
    if (Array.isArray(monthEntry.days)) {
      monthEntry.days.forEach(function (d) {
        dayCountMap[d.date] = d.count;
      });
    }

    var grid = el("div", "calendar-grid");
    ["日", "一", "二", "三", "四", "五", "六"].forEach(function (wd) {
      grid.appendChild(el("div", "cal-weekday", wd));
    });
    var firstDow = new Date(yearNum, monthNum - 1, 1).getDay();
    var daysInMonth = new Date(yearNum, monthNum, 0).getDate();
    for (var blank = 0; blank < firstDow; blank++) {
      grid.appendChild(el("div", "cal-cell empty"));
    }
    for (var day = 1; day <= daysInMonth; day++) {
      var mmStr = monthNum < 10 ? "0" + monthNum : String(monthNum);
      var ddStr = day < 10 ? "0" + day : String(day);
      var ymd = yearNum + "-" + mmStr + "-" + ddStr;
      var cnt = dayCountMap[ymd] || 0;
      if (cnt > 0) {
        var cellBtn = el("button", "cal-cell has-msg");
        cellBtn.type = "button";
        cellBtn.appendChild(el("span", "cal-day-num", String(day)));
        cellBtn.appendChild(el("span", "cal-day-cnt", cnt + "条"));
        cellBtn.title = ymd + " 共 " + cnt + " 条消息";
        (function (targetDate) {
          cellBtn.addEventListener("click", function () {
            jumpToDate(state.accountKey, sess.session_hash, monthEntry.month, targetDate);
          });
        })(ymd);
        grid.appendChild(cellBtn);
      } else {
        var emptyDay = el("div", "cal-cell");
        emptyDay.appendChild(el("span", "cal-day-num", String(day)));
        grid.appendChild(emptyDay);
      }
    }
    elCalendarPanel.appendChild(grid);
  }

  function updateJumpBackBar() {
    if (!state.lastJumpOrigin) {
      elJumpBackBar.classList.remove("open");
      return;
    }
    elJumpBackBar.classList.add("open");
    elJumpBackLabel.textContent = "已跳转查看原文（来源：" + state.lastJumpOrigin.month + "）";
  }

  function selectAccount(accountKey) {
    state.accountKey = accountKey;
    state.lastJumpOrigin = null;
    updateJumpBackBar();
    closeSearchPanel();
    var acc = getActiveAccount();
    state.sessionHash = acc && acc.sessions.length ? acc.sessions[0].session_hash : null;
    var sess = getActiveSession(acc);
    state.month = sess && sess.months.length ? sess.months[sess.months.length - 1].month : null;
    renderAccountSelect();
    renderSessionList();
    renderActiveSessionAndMonth();
  }

  function selectSession(sess) {
    if (state.searchScope === "session") {
      closeSearchPanel();
    }
    state.sessionHash = sess.session_hash;
    state.month = sess.months.length ? sess.months[sess.months.length - 1].month : null;
    renderSessionList();
    renderActiveSessionAndMonth();
  }

  function selectMonth(sess, monthEntry, afterRender) {
    state.month = monthEntry.month;
    renderMonthBar(sess);
    renderDayStrip(sess);
    renderCalendarPanel(sess);
    loadAndRenderChunk(state.accountKey, sess, monthEntry, afterRender);
  }

  function renderActiveSessionAndMonth(afterRender) {
    var acc = getActiveAccount();
    var sess = getActiveSession(acc);
    if (!acc || !sess) {
      elChatTitle.textContent = "无可浏览会话";
      elChatSub.textContent = "当前账号没有已导出的消息分片";
      clearChildren(elMonthBar);
      renderDayStrip(null);
      renderCalendarPanel(null);
      clearChildren(elViewport);
      elViewport.appendChild(el("div", "empty-state", "暂无可展示消息。"));
      return;
    }
    elChatTitle.textContent = sess.title;
    elChatSub.textContent = acc.display_name + " · " + sess.session_id + " · 共 " + sess.total_messages + " 条消息";
    renderMonthBar(sess);
    var targetMonth = findMonthEntry(sess, state.month);
    if (!targetMonth && sess.months.length) {
      targetMonth = sess.months[sess.months.length - 1];
      state.month = targetMonth.month;
      renderMonthBar(sess);
    }
    renderDayStrip(sess);
    renderCalendarPanel(sess);
    if (targetMonth) {
      loadAndRenderChunk(acc.account_key, sess, targetMonth, afterRender);
    }
  }

  function loadAndRenderChunk(accountKey, sess, monthEntry, afterRender) {
    showError("");
    var key = chunkCacheKey(accountKey, sess.session_hash, monthEntry.month);
    if (loadedChunks[key]) {
      renderMessages(loadedChunks[key]);
      if (typeof afterRender === "function") afterRender();
      return;
    }
    clearChildren(elViewport);
    elViewport.appendChild(el("div", "empty-state", "正在加载分片 " + monthEntry.month + " ..."));
    ensureChunkLoaded(accountKey, sess.session_hash, monthEntry, function (ok, msgs, errText) {
      if (!ok) {
        showError(errText || ("无法加载分片脚本：" + monthEntry.script_path));
        clearChildren(elViewport);
        elViewport.appendChild(el("div", "empty-state", "分片加载失败，请确认 data/ 目录完整。"));
        return;
      }
      if (state.accountKey === accountKey && state.sessionHash === sess.session_hash && state.month === monthEntry.month) {
        renderMessages(msgs || []);
        if (typeof afterRender === "function") afterRender();
      }
    });
  }

  function flashHighlight(node) {
    if (!node) return;
    var old = elViewport.querySelector(".msg-highlight");
    if (old) old.classList.remove("msg-highlight");
    node.classList.add("msg-highlight");
    try {
      node.scrollIntoView({ behavior: "smooth", block: "center" });
    } catch (_e) {
      node.scrollIntoView();
    }
    if (highlightTimer) clearTimeout(highlightTimer);
    highlightTimer = setTimeout(function () {
      node.classList.remove("msg-highlight");
    }, 3200);
  }

  function highlightSelectorInViewport(selector, fallbackNotice) {
    var target = elViewport.querySelector(selector);
    if (target) {
      flashHighlight(target);
      return true;
    }
    if (state.searchScope === "month" && state.msgQuery.trim()) {
      state.msgQuery = "";
      elMsgSearch.value = "";
      var acc = getActiveAccount();
      var sess = getActiveSession(acc);
      if (acc && sess && state.month) {
        var key = chunkCacheKey(acc.account_key, sess.session_hash, state.month);
        if (loadedChunks[key]) {
          renderMessages(loadedChunks[key]);
          target = elViewport.querySelector(selector);
          if (target) {
            flashHighlight(target);
            showNotice("已自动清空当前月筛选以便定位目标消息。");
            return true;
          }
        }
      }
    }
    if (fallbackNotice) showNotice(fallbackNotice);
    return false;
  }

  function jumpToDate(accountKey, sessionHash, month, dateStr) {
    showNotice("");
    var acc = findAccount(accountKey);
    var sess = findSession(acc, sessionHash);
    var monthEntry = findMonthEntry(sess, month);
    if (!acc || !sess || !monthEntry) return;
    var sel = ".date-divider[data-date='" + dateStr + "']";
    if (state.accountKey === accountKey && state.sessionHash === sessionHash && state.month === month) {
      highlightSelectorInViewport(sel, "当前筛选条件下未显示日期 " + dateStr + "。");
      return;
    }
    state.accountKey = accountKey;
    state.sessionHash = sessionHash;
    state.month = month;
    renderAccountSelect();
    renderSessionList();
    renderActiveSessionAndMonth(function () {
      highlightSelectorInViewport(sel, "目标日期 " + dateStr + " 暂无可见消息。");
    });
  }

  function resolveMsgServerId(m) {
    if (!m) return "";
    if (typeof m.server_id_str === "string" && m.server_id_str) return m.server_id_str;
    return m.server_id && Number(m.server_id) > 0 ? String(m.server_id) : "";
  }

  function resolveQuotedServerId(m, c) {
    if (m && typeof m.quoted_server_id_str === "string" && m.quoted_server_id_str) {
      return m.quoted_server_id_str;
    }
    return c && c.quoted_server_id && Number(c.quoted_server_id) > 0 ? String(c.quoted_server_id) : "";
  }

  function jumpToMessage(accountKey, sessionHash, month, localId, serverId) {
    showNotice("");
    var acc = findAccount(accountKey);
    var sess = findSession(acc, sessionHash);
    var monthEntry = findMonthEntry(sess, month);
    if (!acc || !sess || !monthEntry) {
      showNotice("无法定位目标会话或月份分片。");
      return;
    }
    var sidStr = serverId != null ? String(serverId).trim() : "";
    var selector = sidStr && sidStr !== "0"
      ? "[data-server-id='" + sidStr + "']"
      : "[data-local-id='" + String(localId) + "']";
    if (state.accountKey === accountKey && state.sessionHash === sessionHash && state.month === month) {
      highlightSelectorInViewport(selector, "目标消息在当前视图中未找到（可能不在导出范围内）。");
      return;
    }
    state.accountKey = accountKey;
    state.sessionHash = sessionHash;
    state.month = month;
    renderAccountSelect();
    renderSessionList();
    renderActiveSessionAndMonth(function () {
      highlightSelectorInViewport(selector, "目标消息已从索引切换，但未在分片中找到对应记录。");
    });
  }

  function handleQuoteJump(sourceMsg, quotedServerId) {
    showNotice("");
    var acc = getActiveAccount();
    var sess = getActiveSession(acc);
    if (!acc || !sess) return;
    var qidKey = quotedServerId != null ? String(quotedServerId).trim() : "";
    if (!qidKey || qidKey === "0") {
      showNotice("该引用消息缺少服务端 ID，无法精确跳转原文。");
      return;
    }
    var sourceSid = resolveMsgServerId(sourceMsg);
    var inCurrentSelector = "[data-server-id='" + qidKey + "']";
    if (elViewport.querySelector(inCurrentSelector)) {
      state.lastJumpOrigin = {
        accountKey: acc.account_key,
        sessionHash: sess.session_hash,
        month: state.month,
        localId: sourceMsg.local_id,
        serverId: sourceSid
      };
      updateJumpBackBar();
      flashHighlight(elViewport.querySelector(inCurrentSelector));
      return;
    }
    var qMap = sess.quote_target_months || Object.create(null);
    var targetMonth = qMap[qidKey];
    if (!targetMonth) {
      showNotice("被引用的原消息（ID " + qidKey + "）不在本次导出范围内或已缺失。");
      return;
    }
    state.lastJumpOrigin = {
      accountKey: acc.account_key,
      sessionHash: sess.session_hash,
      month: state.month,
      localId: sourceMsg.local_id,
      serverId: sourceSid
    };
    updateJumpBackBar();
    jumpToMessage(acc.account_key, sess.session_hash, targetMonth, 0, qidKey);
  }

  elJumpBackBtn.addEventListener("click", function () {
    var origin = state.lastJumpOrigin;
    state.lastJumpOrigin = null;
    updateJumpBackBar();
    if (origin) {
      jumpToMessage(origin.accountKey, origin.sessionHash, origin.month, origin.localId, origin.serverId);
    }
  });

  function collectForwardText(items) {
    var out = [];
    items.forEach(function (item) {
      out.push(item.sender_name || "", item.summary || "");
      if (Array.isArray(item.children) && item.children.length) {
        out.push(collectForwardText(item.children));
      }
    });
    return out.join(" ");
  }

  function messageSearchHaystack(msg) {
    var parts = [msg.sender_name || "", msg.text || ""];
    var c = msg.content || {};
    if (c.text) parts.push(c.text);
    if (c.transcript) parts.push(c.transcript);
    if (c.title) parts.push(c.title);
    if (c.description) parts.push(c.description);
    if (c.file_name) parts.push(c.file_name);
    if (c.quoted_content) parts.push(c.quoted_content);
    if (c.quoted_sender) parts.push(c.quoted_sender);
    if (c.summary) parts.push(c.summary);
    if (c.card) {
      if (c.card.title) parts.push(c.card.title);
      if (c.card.subtitle) parts.push(c.card.subtitle);
      if (Array.isArray(c.card.details)) {
        c.card.details.forEach(function (pair) {
          if (Array.isArray(pair)) parts.push(String(pair[0] || "") + " " + String(pair[1] || ""));
        });
      }
    }
    if (Array.isArray(c.items)) {
      parts.push(collectForwardText(c.items));
    }
    return parts.join("\n");
  }

  function messageMatchesQuery(msg, q) {
    if (!q) return true;
    return messageSearchHaystack(msg).toLowerCase().indexOf(q) !== -1;
  }

  function buildSearchSnippet(msg, q) {
    var hay = messageSearchHaystack(msg).replace(/\s+/g, " ").trim();
    if (!hay) return msg.text || "";
    var idx = hay.toLowerCase().indexOf(q);
    if (idx === -1) return hay.slice(0, 120);
    var start = Math.max(0, idx - 24);
    var end = Math.min(hay.length, idx + q.length + 76);
    var prefix = start > 0 ? "..." : "";
    var suffix = end < hay.length ? "..." : "";
    return prefix + hay.slice(start, end) + suffix;
  }

  function closeSearchPanel() {
    searchRunCounter += 1;
    elSearchPanel.classList.remove("open");
    elSearchStop.style.display = "none";
  }

  function runCrossChunkSearch() {
    var qRaw = state.msgQuery.trim();
    var q = qRaw.toLowerCase();
    var acc = getActiveAccount();
    if (!acc) return;
    if (!q) {
      closeSearchPanel();
      return;
    }
    var targets = [];
    if (state.searchScope === "session") {
      var activeSess = getActiveSession(acc);
      if (activeSess) {
        activeSess.months.forEach(function (m) {
          targets.push({ accountKey: acc.account_key, sess: activeSess, monthEntry: m });
        });
      }
    } else if (state.searchScope === "account") {
      acc.sessions.forEach(function (s) {
        s.months.forEach(function (m) {
          targets.push({ accountKey: acc.account_key, sess: s, monthEntry: m });
        });
      });
    }
    if (!targets.length) return;

    searchRunCounter += 1;
    var runId = searchRunCounter;
    clearChildren(elSearchList);
    elSearchPanel.classList.add("open");
    elSearchStop.style.display = "inline-block";

    var total = targets.length;
    var scanned = 0;
    var hits = 0;
    var maxHits = 200;

    function scanChunkAndAdvance(idx, budgetLeft) {
      var item = targets[idx];
      elSearchStatus.textContent = "正在检索第 " + (idx + 1) + " / " + total + " 个分片（" + item.sess.title + " · " + item.monthEntry.month + "），已命中 " + hits + " 条...";
      var syncReturned = false;
      var syncHandled = false;
      ensureChunkLoaded(item.accountKey, item.sess.session_hash, item.monthEntry, function (ok, msgs) {
        if (runId !== searchRunCounter) return;
        scanned += 1;
        if (ok && Array.isArray(msgs)) {
          for (var i = 0; i < msgs.length; i++) {
            var m = msgs[i];
            if (messageMatchesQuery(m, q)) {
              hits += 1;
              appendSearchHitRow(item.accountKey, item.sess, item.monthEntry.month, m, qRaw);
              if (hits >= maxHits) break;
            }
          }
        }
        if (!syncReturned) {
          syncHandled = true;
          return;
        }
        window.setTimeout(function () { step(idx + 1); }, 0);
      });
      syncReturned = true;
      if (syncHandled) {
        if (idx + 1 >= total || hits >= maxHits) {
          step(idx + 1);
          return true;
        }
        if (budgetLeft > 1) {
          return false;
        }
        window.setTimeout(function () { step(idx + 1); }, 0);
      }
      return true;
    }

    function step(startIdx) {
      var idx = startIdx;
      var budget = 8;
      while (runId === searchRunCounter) {
        if (idx >= total || hits >= maxHits) {
          elSearchStop.style.display = "none";
          var limitNote = hits >= maxHits ? "（已达单次最多展示 " + maxHits + " 条上限）" : "";
          elSearchStatus.textContent = "检索完成：扫描 " + scanned + " / " + total + " 个分片，命中 " + hits + " 条消息" + limitNote;
          if (hits === 0) {
            elSearchList.appendChild(el("div", "empty-state", "未检索到包含 \"" + qRaw + "\" 的消息。"));
          }
          return;
        }
        var yielded = scanChunkAndAdvance(idx, budget);
        if (yielded) {
          return;
        }
        idx += 1;
        budget -= 1;
      }
    }
    step(0);
  }

  function appendSearchHitRow(accountKey, sess, month, msg, qRaw) {
    var row = el("button", "search-hit-item");
    row.type = "button";
    var meta = el("div", "search-hit-meta");
    meta.appendChild(el("span", "", sess.title));
    meta.appendChild(el("span", "", month));
    meta.appendChild(el("span", "", msg.sender_name || msg.sender_id || "未知"));
    meta.appendChild(el("span", "", msg.time_label || ""));
    row.appendChild(meta);
    var textBox = el("div", "search-hit-text");
    appendRichText(textBox, buildSearchSnippet(msg, qRaw.toLowerCase()), qRaw);
    row.appendChild(textBox);
    row.addEventListener("click", function () {
      jumpToMessage(accountKey, sess.session_hash, month, msg.local_id, resolveMsgServerId(msg));
    });
    elSearchList.appendChild(row);
  }

  function openMediaLightbox(mode, src, caption, poster) {
    if (!isSafeAssetPath(src)) return;
    stopLightboxMedia();
    galleryIndex = -1;
    for (var i = 0; i < galleryItems.length; i++) {
      if (galleryItems[i].src === src && galleryItems[i].mode === mode) {
        galleryIndex = i;
        break;
      }
    }
    showLightboxEntry({ mode: mode, src: src, caption: caption || "媒体预览", poster: poster });
  }

  function stopLightboxMedia() {
    try { elLightboxVideo.pause(); } catch (_e) {}
    elLightboxVideo.removeAttribute("src");
    elLightboxVideo.removeAttribute("poster");
    elLightboxImg.removeAttribute("src");
  }

  function showLightboxEntry(entry) {
    if (!entry || !isSafeAssetPath(entry.src)) return;
    stopLightboxMedia();
    if (entry.mode === "video") {
      elLightboxImg.style.display = "none";
      elLightboxVideo.style.display = "block";
      if (isSafeAssetPath(entry.poster)) elLightboxVideo.poster = entry.poster;
      elLightboxVideo.src = entry.src;
    } else {
      elLightboxVideo.style.display = "none";
      elLightboxImg.style.display = "block";
      elLightboxImg.src = entry.src;
    }
    var pos = galleryItems.length > 1 && galleryIndex >= 0
      ? " (" + (galleryIndex + 1) + "/" + galleryItems.length + ")"
      : "";
    elLightboxCaption.textContent = (entry.caption || "媒体预览") + pos;
    elLightboxDownload.href = entry.src;
    elLightboxDownload.style.display = "inline-block";
    var showNav = galleryItems.length > 1 && galleryIndex >= 0;
    elLightboxPrev.style.display = showNav ? "inline-block" : "none";
    elLightboxNext.style.display = showNav ? "inline-block" : "none";
    elLightbox.classList.add("open");
  }

  function stepGallery(delta) {
    if (!galleryItems.length || galleryIndex < 0) return;
    galleryIndex = (galleryIndex + delta + galleryItems.length) % galleryItems.length;
    showLightboxEntry(galleryItems[galleryIndex]);
  }

  function closeLightbox() {
    elLightbox.classList.remove("open");
    stopLightboxMedia();
  }

  function renderInfoCard(badgeText, card, extraUrl) {
    var box = el("div", "card");
    box.appendChild(el("div", "card-badge", badgeText));
    if (card && card.title) box.appendChild(el("div", "card-title", card.title));
    if (card && card.subtitle) box.appendChild(el("div", "card-sub", card.subtitle));
    if (card && Array.isArray(card.details) && card.details.length) {
      var details = el("div", "card-details");
      card.details.forEach(function (pair) {
        if (!Array.isArray(pair) || pair.length < 2) return;
        details.appendChild(el("div", "", pair[0] + "：" + pair[1]));
      });
      box.appendChild(details);
    }
    if (isSafeHttpUrl(extraUrl)) {
      var a = el("a", "card-link", extraUrl.trim());
      a.href = extraUrl.trim();
      a.target = "_blank";
      a.rel = "noopener noreferrer";
      box.appendChild(a);
    }
    return box;
  }

  function renderForwardedMediaNode(item) {
    var fm = item.media;
    if (!fm) return null;
    var box = el("div");
    if (isSafeAssetPath(fm.asset_path)) {
      if (item.kind === "video" && fm.status === "decoded") {
        var vid = el("video", "media-video");
        vid.controls = true;
        vid.preload = "metadata";
        if (isSafeAssetPath(fm.poster_path)) vid.poster = fm.poster_path;
        vid.src = fm.asset_path;
        box.appendChild(vid);
        var vdl = el("a", "card-link", "下载子视频");
        vdl.href = fm.asset_path;
        vdl.setAttribute("download", "");
        box.appendChild(vdl);
      } else if (item.kind === "file") {
        var fl = el("a", "card-link", "下载合并转发附件：" + (item.summary || "attachment"));
        fl.href = fm.asset_path;
        fl.setAttribute("download", item.summary || "attachment");
        box.appendChild(fl);
      } else {
        var isAnim = isAnimatedAsset(fm.asset_path, fm.mime_type);
        var img = el("img", item.kind === "emoji" ? "emoji-img" : "media-img");
        img.src = fm.asset_path;
        img.alt = item.summary || "合并转发媒体";
        img.loading = "lazy";
        img.addEventListener("click", function () {
          openMediaLightbox("image", fm.asset_path, item.summary || (isAnim ? "动图表情" : "转发图片"));
        });
        box.appendChild(img);
        if (isAnim) box.appendChild(el("div", "card-badge", "动图"));
      }
    }
    if (fm.reason) box.appendChild(el("div", "media-note", fm.reason));
    return box;
  }

  function renderForwardItems(container, items) {
    items.forEach(function (item) {
      var node = el("div", "forward-node");
      var metaParts = [item.sender_name || "未知", item.timestamp_label || "", "[" + (item.kind || "unknown") + "]"];
      if (typeof item.file_size === "number" && item.file_size > 0) metaParts.push(formatBytes(item.file_size));
      if (item.media_ext) metaParts.push(String(item.media_ext));
      node.appendChild(el("div", "forward-head", metaParts.filter(Boolean).join(" · ")));
      var summaryNode = el("div", "forward-summary");
      appendRichText(summaryNode, item.summary || "");
      node.appendChild(summaryNode);
      var mediaNode = renderForwardedMediaNode(item);
      if (mediaNode) node.appendChild(mediaNode);
      if (Array.isArray(item.children) && item.children.length) {
        renderForwardItems(node, item.children);
      }
      container.appendChild(node);
    });
  }

  function openForwardModal(title, items, truncated) {
    elForwardTitle.textContent = title || "合并转发记录";
    clearChildren(elForwardBody);
    if (!items || !items.length) {
      elForwardBody.appendChild(el("div", "empty-state", "暂无子消息条目。"));
    } else {
      renderForwardItems(elForwardBody, items);
    }
    if (truncated) {
      elForwardBody.appendChild(el("div", "media-note", "嵌套层级较深，部分更深层转发内容已按安全深度限制截断。"));
    }
    elForwardModal.classList.add("open");
  }

  function renderContentNode(msg, activeQuery) {
    var c = msg.content || { type: "unknown", raw_type: msg.raw_type, summary: msg.text };
    switch (c.type) {
      case "text": {
        var tb = el("div", "text-body");
        appendRichText(tb, c.text || "", activeQuery);
        return tb;
      }
      case "quote": {
        var wrap = el("div");
        var qText = el("div", "text-body");
        appendRichText(qText, c.text || "", activeQuery);
        wrap.appendChild(qText);
        var qBox = el("div", "quote-box");
        var qHead = el("div", "quote-head");
        qHead.appendChild(el("span", "quote-sender", c.quoted_sender || "引用消息"));
        var quotedSid = resolveQuotedServerId(msg, c);
        if (quotedSid) {
          var acc = getActiveAccount();
          var sess = getActiveSession(acc);
          var qMap = (sess && sess.quote_target_months) || Object.create(null);
          var targetMonth = qMap[quotedSid];
          var btnLabel = targetMonth && targetMonth !== state.month
            ? "定位原文 (" + targetMonth + ")"
            : "定位原文";
          var jumpBtn = el("button", "btn btn-xs", btnLabel);
          jumpBtn.type = "button";
          jumpBtn.addEventListener("click", function () {
            handleQuoteJump(msg, quotedSid);
          });
          qHead.appendChild(jumpBtn);
        }
        qBox.appendChild(qHead);
        var qBody = el("div");
        appendRichText(qBody, c.quoted_content || "", activeQuery);
        qBox.appendChild(qBody);
        wrap.appendChild(qBox);
        return wrap;
      }
      case "link":
        return renderInfoCard(c.source_name || "链接卡片", {
          title: c.title,
          subtitle: c.description,
          details: (c.card && c.card.details) || []
        }, c.url);
      case "image": {
        var imgWrap = el("div");
        var m = c.media || {};
        if (isSafeAssetPath(m.asset_path)) {
          galleryItems.push({ mode: "image", src: m.asset_path, caption: "聊天图片 (" + (msg.time_label || "") + ")" });
          var img = el("img", "media-img");
          img.src = m.asset_path;
          img.alt = "聊天图片";
          img.loading = "lazy";
          img.addEventListener("click", function () {
            openMediaLightbox("image", m.asset_path, "聊天图片 (" + (msg.time_label || "") + ")");
          });
          imgWrap.appendChild(img);
        } else {
          imgWrap.appendChild(el("div", "card-title", "[图片未内嵌]"));
        }
        if (m.reason) imgWrap.appendChild(el("div", "media-note", m.reason));
        return imgWrap;
      }
      case "emoji": {
        var emWrap = el("div");
        var em = c.media || {};
        if (isSafeAssetPath(em.asset_path)) {
          var isAnim = isAnimatedAsset(em.asset_path, em.mime_type);
          var emTitle = (c.card && c.card.title) || (isAnim ? "动图表情" : "自定义表情");
          galleryItems.push({ mode: "image", src: em.asset_path, caption: emTitle });
          var eimg = el("img", "emoji-img");
          eimg.src = em.asset_path;
          eimg.alt = emTitle;
          eimg.loading = "lazy";
          eimg.addEventListener("click", function () {
            openMediaLightbox("image", em.asset_path, emTitle);
          });
          emWrap.appendChild(eimg);
          if (isAnim) {
            var actions = el("div", "media-actions");
            actions.appendChild(el("span", "card-badge", "动图"));
            var edl = el("a", "card-link", "保存动图");
            edl.href = em.asset_path;
            edl.setAttribute("download", "");
            actions.appendChild(edl);
            emWrap.appendChild(actions);
          }
        } else {
          emWrap.appendChild(renderInfoCard("本地表情", c.card || { title: "[表情]", details: [] }));
        }
        if (em.reason) emWrap.appendChild(el("div", "media-note", em.reason));
        return emWrap;
      }
      case "voice": {
        var vWrap = el("div", "card");
        vWrap.appendChild(el("div", "card-badge", "语音"));
        var sec = typeof c.length_ms === "number" ? (c.length_ms / 1000).toFixed(1) + " 秒" : "未知时长";
        vWrap.appendChild(el("div", "card-title", "语音消息 (" + sec + ")"));
        var vm = c.media || {};
        if (isSafeAssetPath(vm.asset_path)) {
          var audio = el("audio", "voice-player");
          audio.controls = true;
          audio.preload = "none";
          audio.src = vm.asset_path;
          vWrap.appendChild(audio);
        } else if (vm.reason) {
          vWrap.appendChild(el("div", "media-note", vm.reason));
        }
        if (typeof c.transcript === "string" && c.transcript.trim()) {
          var trDiv = el("div", "card-sub");
          appendRichText(trDiv, "转文字：" + c.transcript, activeQuery);
          vWrap.appendChild(trDiv);
        }
        return vWrap;
      }
      case "video": {
        var vidCard = el("div", "card");
        vidCard.appendChild(el("div", "card-badge", "视频"));
        var dur = typeof c.play_length_sec === "number" ? c.play_length_sec + " 秒" : "未知时长";
        var sz = typeof c.length === "number" ? " · " + formatBytes(c.length) : "";
        vidCard.appendChild(el("div", "card-title", "视频消息 (" + dur + sz + ")"));
        var vidm = c.media || {};
        if (vidm.status === "decoded" && isSafeAssetPath(vidm.asset_path)) {
          var poster = isSafeAssetPath(vidm.poster_path) ? vidm.poster_path : null;
          galleryItems.push({ mode: "video", src: vidm.asset_path, poster: poster, caption: "离线视频 (" + (msg.time_label || "") + ")" });
          var video = el("video", "media-video");
          video.controls = true;
          video.preload = "metadata";
          if (poster) video.poster = poster;
          video.src = vidm.asset_path;
          vidCard.appendChild(video);
          var vActions = el("div", "media-actions");
          var cinemaBtn = el("button", "btn btn-xs", "影院灯箱播放");
          cinemaBtn.type = "button";
          cinemaBtn.addEventListener("click", function () {
            openMediaLightbox("video", vidm.asset_path, "离线视频 (" + (msg.time_label || "") + ")", poster);
          });
          vActions.appendChild(cinemaBtn);
          var dl = el("a", "card-link", "下载或打开离线视频");
          dl.href = vidm.asset_path;
          dl.setAttribute("download", "");
          vActions.appendChild(dl);
          vidCard.appendChild(vActions);
        } else if (isSafeAssetPath(vidm.asset_path)) {
          galleryItems.push({ mode: "image", src: vidm.asset_path, caption: "视频缩略图 (" + (msg.time_label || "") + ")" });
          vidCard.appendChild(el("div", "card-sub", "视频缩略图预览"));
          var thumb = el("img", "media-img");
          thumb.src = vidm.asset_path;
          thumb.alt = "视频缩略图";
          thumb.loading = "lazy";
          thumb.addEventListener("click", function () {
            openMediaLightbox("image", vidm.asset_path, "视频缩略图 (" + (msg.time_label || "") + ")");
          });
          vidCard.appendChild(thumb);
        }
        if (vidm.reason) vidCard.appendChild(el("div", "media-note", vidm.reason));
        return vidCard;
      }
      case "file": {
        var details = [];
        if (typeof c.size_bytes === "number") details.push(["大小", formatBytes(c.size_bytes)]);
        if (c.ext) details.push(["类型", c.ext]);
        if (c.md5) details.push(["MD5", c.md5]);
        var fm = c.media || {};
        details.push(["离线状态", fm.status === "decoded" && isSafeAssetPath(fm.asset_path) ? "已打包离线附件" : "未内嵌原文件"]);
        var fileCard = renderInfoCard("文件", { title: c.file_name || "未命名文件", details: details });
        if (fm.status === "decoded" && isSafeAssetPath(fm.asset_path)) {
          var fl = el("a", "card-link", "下载或打开离线附件：" + (c.file_name || "未命名文件"));
          fl.href = fm.asset_path;
          fl.setAttribute("download", c.file_name || "attachment");
          fileCard.appendChild(fl);
          if (/\.(png|jpe?g|gif|webp)$/i.test(fm.asset_path)) {
            var pvBtn = el("button", "btn btn-xs", "预览图片");
            pvBtn.type = "button";
            pvBtn.addEventListener("click", function () {
              openMediaLightbox("image", fm.asset_path, c.file_name || "图片附件");
            });
            fileCard.appendChild(pvBtn);
          }
        } else if (fm.reason) {
          fileCard.appendChild(el("div", "media-note", fm.reason));
        }
        return fileCard;
      }
      case "merged_forward": {
        var mf = el("div", "card");
        mf.appendChild(el("div", "card-badge", "合并转发"));
        mf.appendChild(el("div", "card-title", c.title || "聊天记录"));
        var items = Array.isArray(c.items) ? c.items : [];
        var mediaCount = 0;
        items.forEach(function (it) {
          if (it && it.media && isSafeAssetPath(it.media.asset_path)) mediaCount += 1;
        });
        var subText = "包含 " + items.length + " 条顶层转发记录" + (mediaCount > 0 ? " · 含 " + mediaCount + " 个离线子媒体" : "");
        mf.appendChild(el("div", "card-sub", subText));
        var openBtn = el("button", "btn", "展开查看合并转发内容");
        openBtn.type = "button";
        openBtn.addEventListener("click", function () {
          openForwardModal(c.title, items, !!c.truncated_by_depth);
        });
        mf.appendChild(openBtn);
        return mf;
      }
      case "red_packet":
        return renderInfoCard("红包", c.card);
      case "transfer":
        return renderInfoCard("转账", c.card);
      case "call":
        return renderInfoCard("音视频通话", c.card);
      case "location":
        return renderInfoCard("位置分享", c.card);
      case "mini_program":
        return renderInfoCard("小程序", c.card);
      default:
        return renderInfoCard("未知类型 (" + (c.raw_type != null ? c.raw_type : msg.raw_type) + ")", {
          title: c.summary || msg.text || "[暂不支持解析的消息]"
        });
    }
  }

  function renderMessages(messages) {
    clearChildren(elViewport);
    galleryItems = [];
    galleryIndex = -1;
    var activeQuery = state.searchScope === "month" ? state.msgQuery.trim() : "";
    var q = activeQuery.toLowerCase();
    var filtered = (messages || []).filter(function (m) { return messageMatchesQuery(m, q); });
    if (!filtered.length) {
      elViewport.appendChild(el("div", "empty-state", q ? "当前月份中没有匹配关键字的消息。" : "该月份分片没有消息记录。"));
      return;
    }
    var frag = document.createDocumentFragment();
    var lastDate = null;
    filtered.forEach(function (msg) {
      var msgDate = extractMsgDate(msg);
      if (msgDate !== lastDate) {
        lastDate = msgDate;
        var divider = el("div", "date-divider", msgDate);
        divider.setAttribute("data-date", msgDate);
        frag.appendChild(divider);
      }
      var msgSidAttr = resolveMsgServerId(msg) || String(msg.server_id);
      if (msg.kind === "system" || (msg.content && msg.content.type === "system")) {
        var sysText = (msg.content && msg.content.text) || msg.text || "[系统消息]";
        var sysEl = el("div", "msg-system");
        sysEl.setAttribute("data-local-id", String(msg.local_id));
        sysEl.setAttribute("data-server-id", msgSidAttr);
        sysEl.setAttribute("data-msg-date", msgDate);
        appendRichText(sysEl, (msg.time_label || "") + " · " + sysText, activeQuery);
        frag.appendChild(sysEl);
        return;
      }
      var row = el("div", "msg-row" + (msg.is_self ? " self" : ""));
      row.setAttribute("data-local-id", String(msg.local_id));
      row.setAttribute("data-server-id", msgSidAttr);
      row.setAttribute("data-msg-date", msgDate);
      row.appendChild(renderAvatar(msg.sender_avatar, msg.sender_name));
      var col = el("div", "msg-col");
      var meta = el("div", "msg-meta");
      meta.appendChild(el("span", "", msg.sender_name || msg.sender_id));
      meta.appendChild(el("span", "", msg.time_label || ""));
      col.appendChild(meta);
      var bubble = el("div", "bubble");
      bubble.appendChild(renderContentNode(msg, activeQuery));
      col.appendChild(bubble);
      row.appendChild(col);
      frag.appendChild(row);
    });
    elViewport.appendChild(frag);
  }

  elAccountSelect.addEventListener("change", function () {
    selectAccount(elAccountSelect.value);
  });
  elSessionSearch.addEventListener("input", function () {
    state.sessionQuery = elSessionSearch.value;
    renderSessionList();
  });
  elSearchScope.addEventListener("change", function () {
    state.searchScope = elSearchScope.value;
    var acc = getActiveAccount();
    var sess = getActiveSession(acc);
    if (acc && sess && state.month) {
      var key = chunkCacheKey(acc.account_key, sess.session_hash, state.month);
      if (loadedChunks[key]) renderMessages(loadedChunks[key]);
    }
    if (state.searchScope === "month") {
      closeSearchPanel();
    } else if (state.msgQuery.trim()) {
      runCrossChunkSearch();
    }
  });
  elMsgSearch.addEventListener("input", function () {
    state.msgQuery = elMsgSearch.value;
    if (state.searchScope === "month") {
      var acc = getActiveAccount();
      var sess = getActiveSession(acc);
      if (acc && sess && state.month) {
        var key = chunkCacheKey(acc.account_key, sess.session_hash, state.month);
        if (loadedChunks[key]) renderMessages(loadedChunks[key]);
      }
    }
  });
  elMsgSearch.addEventListener("keydown", function (ev) {
    if (ev.key === "Enter" && state.searchScope !== "month") {
      runCrossChunkSearch();
    }
  });
  elMsgSearchRun.addEventListener("click", function () {
    state.msgQuery = elMsgSearch.value;
    if (state.searchScope === "month") {
      elMsgSearch.dispatchEvent(new Event("input"));
    } else {
      runCrossChunkSearch();
    }
  });
  elMsgClear.addEventListener("click", function () {
    elMsgSearch.value = "";
    state.msgQuery = "";
    closeSearchPanel();
    elMsgSearch.dispatchEvent(new Event("input"));
  });
  elSearchStop.addEventListener("click", function () {
    searchRunCounter += 1;
    elSearchStop.style.display = "none";
    elSearchStatus.textContent = "已手动停止检索";
  });
  elSearchClose.addEventListener("click", closeSearchPanel);
  elCalendarToggle.addEventListener("click", function () {
    state.calendarOpen = !state.calendarOpen;
    renderCalendarPanel(getActiveSession(getActiveAccount()));
  });

  elForwardClose.addEventListener("click", function () { elForwardModal.classList.remove("open"); });
  elForwardModal.addEventListener("click", function (ev) {
    if (ev.target === elForwardModal) elForwardModal.classList.remove("open");
  });
  elLightboxPrev.addEventListener("click", function (ev) {
    ev.stopPropagation();
    stepGallery(-1);
  });
  elLightboxNext.addEventListener("click", function (ev) {
    ev.stopPropagation();
    stepGallery(1);
  });
  elLightboxClose.addEventListener("click", closeLightbox);
  elLightbox.addEventListener("click", function (ev) {
    if (ev.target === elLightbox) closeLightbox();
  });
  document.addEventListener("keydown", function (ev) {
    if (ev.key === "Escape") {
      elForwardModal.classList.remove("open");
      closeLightbox();
    } else if (ev.key === "ArrowLeft" && elLightbox.classList.contains("open")) {
      stepGallery(-1);
    } else if (ev.key === "ArrowRight" && elLightbox.classList.contains("open")) {
      stepGallery(1);
    }
  });

  window.__CHATFOLIO_REGISTER_MANIFEST__ = function (payload) {
    manifestData = payload;
    applyTheme((payload && payload.theme_default) || "system");
    var s = (payload && payload.stats) || {};
    elArchiveSub.textContent = (s.account_count || 0) + " 账号 · " + (s.session_count || 0) + " 会话";
    elStatsStrip.textContent =
      "消息 " + (s.total_messages || 0) +
      " | 资产 " + (s.assets_written || 0) + " (复用 " + (s.assets_deduplicated || 0) + ")" +
      " | 媒体 已解 " + (s.decoded_media || 0) + " / 降级 " + (s.fallback_media || 0) + " / 缺失 " + (s.missing_media || 0);
    if (payload && Array.isArray(payload.accounts) && payload.accounts.length) {
      selectAccount(payload.accounts[0].account_key);
    } else {
      renderAccountSelect();
      renderSessionList();
      renderActiveSessionAndMonth();
    }
  };

  window.__CHATFOLIO_REGISTER_CHUNK__ = function (payload) {
    if (!payload) return;
    var key = chunkCacheKey(payload.account_key, payload.session_hash, payload.month);
    loadedChunks[key] = Array.isArray(payload.messages) ? payload.messages : [];
  };
})();
</script>
"#;

const HTML_TAIL: &str = r#"<script src="data/manifest.js"></script>
</body>
</html>
"#;
