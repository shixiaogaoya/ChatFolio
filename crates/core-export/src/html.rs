//! 纯 `file://` 协议按月 JSONP 分片离线 HTML 导出引擎。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Serialize;

use crate::assets::{
    AccountMediaResolver, ExportAssetStore, validate_export_output_dir, write_bytes_atomic,
};
use crate::common::{
    ExportRunTotals, MANIFEST_SCHEMA_VERSION, SessionCollectOptions, collect_protected_dirs,
    collect_session_messages_filtered, collect_target_sessions, current_unix_secs, emit_progress,
    is_cancelled, normalize_session_filter, sanitize_path_segment, validate_accounts_and_range,
};
use crate::error::ExportError;
use crate::model::{
    ExportAccountSource, ExportMessageRecord, ExportProgress, HtmlExportReport, HtmlExportRequest,
    HtmlThemeDefault, MediaExportOptions, year_month_from_timestamp,
};

#[derive(Debug, Serialize)]
struct ManifestFilter {
    session_ids: Option<Vec<String>>,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    media: MediaExportOptions,
}

#[derive(Debug, Serialize)]
struct ManifestStats {
    account_count: usize,
    session_count: usize,
    chunk_count: usize,
    total_messages: usize,
    assets_written: usize,
    assets_deduplicated: usize,
    asset_bytes: u64,
    decoded_media: usize,
    fallback_media: usize,
    missing_media: usize,
}

#[derive(Debug, Serialize)]
struct ManifestMonthEntry {
    month: String,
    script_path: String,
    message_count: usize,
}

#[derive(Debug, Serialize)]
struct ManifestSessionEntry {
    session_id: String,
    session_hash: String,
    title: String,
    is_group: bool,
    last_timestamp: i64,
    total_messages: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_path: Option<String>,
    months: Vec<ManifestMonthEntry>,
}

#[derive(Debug, Serialize)]
struct ManifestAccountEntry {
    account_key: String,
    account_id: String,
    wxid: String,
    display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_path: Option<String>,
    sessions: Vec<ManifestSessionEntry>,
}

#[derive(Debug, Serialize)]
struct ManifestPayload {
    schema_version: u32,
    generated_at_unix: u64,
    theme_default: HtmlThemeDefault,
    filter: ManifestFilter,
    stats: ManifestStats,
    accounts: Vec<ManifestAccountEntry>,
}

#[derive(Debug, Serialize)]
struct ChunkPayload {
    account_key: String,
    session_id: String,
    session_hash: String,
    month: String,
    messages: Vec<ExportMessageRecord>,
}

fn totals_into_html_report(
    totals: ExportRunTotals,
    output_dir: PathBuf,
    index_html_path: PathBuf,
    store: &ExportAssetStore,
    cancelled: bool,
) -> HtmlExportReport {
    HtmlExportReport {
        output_dir,
        index_html_path,
        account_count: totals.account_count,
        session_count: totals.session_count,
        chunk_count: totals.chunk_count,
        total_messages: totals.total_messages,
        assets_written: store.assets_written(),
        assets_deduplicated: store.assets_deduplicated(),
        asset_bytes: store.asset_bytes(),
        decoded_media: totals.decoded_media,
        fallback_media: totals.fallback_media,
        missing_media: totals.missing_media,
        cancelled,
        warnings: totals.warnings,
    }
}

/// 执行纯 `file://` 按月 JSONP 分片离线 HTML 导出。
///
/// - 在写入任何产物前严格校验 `<output_dir>` 不得与微信源目录或工作区 `db/` 目录重叠；
/// - 跨账号、跨会话共享 [`ExportAssetStore`] 按内容 `SHA-256` 去重写入 `assets/`；
/// - 支持会话筛选、`start_timestamp` / `end_timestamp` 时间区间、协作式取消与进度回调。
#[allow(clippy::too_many_lines)]
pub fn export_accounts_html(
    request: &HtmlExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<HtmlExportReport, ExportError> {
    validate_accounts_and_range(
        &request.accounts,
        request.start_timestamp,
        request.end_timestamp,
    )?;

    let protected_dirs = collect_protected_dirs(&request.accounts);
    validate_export_output_dir(&request.output_dir, &protected_dirs)?;

    let output_dir = request.output_dir.clone();
    let index_html_path = output_dir.join("index.html");
    let mut store = ExportAssetStore::new(&output_dir);
    let mut totals = ExportRunTotals::new();

    if is_cancelled(cancel) {
        emit_progress(
            on_progress,
            "cancelled",
            "",
            None,
            &totals,
            &store,
        );
        return Ok(totals_into_html_report(
            totals,
            output_dir,
            index_html_path,
            &store,
            true,
        ));
    }

    emit_progress(
        on_progress,
        "preparing",
        &request.accounts[0].account_id,
        None,
        &totals,
        &store,
    );

    let session_filter = normalize_session_filter(request.session_ids.as_deref());
    let mut used_account_keys = HashSet::new();
    let mut manifest_accounts = Vec::with_capacity(request.accounts.len());

    for account in &request.accounts {
        if is_cancelled(cancel) {
            emit_progress(
                on_progress,
                "cancelled",
                &account.account_id,
                None,
                &totals,
                &store,
            );
            return Ok(totals_into_html_report(
                totals,
                output_dir,
                index_html_path,
                &store,
                true,
            ));
        }

        let account_key = sanitize_account_key(&account.account_id, &mut used_account_keys);
        let mut resolver = AccountMediaResolver::new(account);
        let self_avatar = resolver.resolve_sender_avatar(
            &mut store,
            &account.wxid,
            request.media.include_avatars,
        );

        emit_progress(
            on_progress,
            "scanning_sessions",
            &account.account_id,
            None,
            &totals,
            &store,
        );

        let sessions = collect_target_sessions(account, session_filter.as_ref())?;
        let mut manifest_sessions = Vec::new();

        for session in sessions {
            if is_cancelled(cancel) {
                totals.merge_resolver(resolver);
                emit_progress(
                    on_progress,
                    "cancelled",
                    &account.account_id,
                    Some(session.title),
                    &totals,
                    &store,
                );
                return Ok(totals_into_html_report(
                    totals,
                    output_dir,
                    index_html_path,
                    &store,
                    true,
                ));
            }

            emit_progress(
                on_progress,
                "exporting_messages",
                &account.account_id,
                Some(session.title.clone()),
                &totals,
                &store,
            );

            let month_groups = collect_session_month_groups(
                account,
                &session.session_id,
                request,
                &mut store,
                &mut resolver,
                cancel,
            )?;

            let Some(month_groups) = month_groups else {
                totals.merge_resolver(resolver);
                emit_progress(
                    on_progress,
                    "cancelled",
                    &account.account_id,
                    Some(session.title),
                    &totals,
                    &store,
                );
                return Ok(totals_into_html_report(
                    totals,
                    output_dir,
                    index_html_path,
                    &store,
                    true,
                ));
            };

            if month_groups.is_empty() {
                continue;
            }

            let session_hash = session_hash_for(&session.session_id);
            let session_avatar = resolver.resolve_sender_avatar(
                &mut store,
                &session.session_id,
                request.media.include_avatars,
            );
            let mut session_total_msgs = 0_usize;
            let mut month_entries = Vec::with_capacity(month_groups.len());

            for (month, messages) in month_groups {
                if is_cancelled(cancel) {
                    totals.merge_resolver(resolver);
                    emit_progress(
                        on_progress,
                        "cancelled",
                        &account.account_id,
                        Some(session.title),
                        &totals,
                        &store,
                    );
                    return Ok(totals_into_html_report(
                        totals,
                        output_dir,
                        index_html_path,
                        &store,
                        true,
                    ));
                }

                let msg_count = messages.len();
                let script_rel = format!(
                    "data/accounts/{account_key}/sessions/{session_hash}/{month}.js"
                );
                let chunk_path = output_dir
                    .join("data")
                    .join("accounts")
                    .join(&account_key)
                    .join("sessions")
                    .join(&session_hash)
                    .join(format!("{month}.js"));

                let chunk_payload = ChunkPayload {
                    account_key: account_key.clone(),
                    session_id: session.session_id.clone(),
                    session_hash: session_hash.clone(),
                    month: month.clone(),
                    messages,
                };
                write_jsonp_file(
                    &chunk_path,
                    "window.__CHATFOLIO_REGISTER_CHUNK__",
                    &chunk_payload,
                )?;

                session_total_msgs += msg_count;
                totals.total_messages += msg_count;
                totals.chunk_count += 1;

                month_entries.push(ManifestMonthEntry {
                    month,
                    script_path: script_rel,
                    message_count: msg_count,
                });

                emit_progress(
                    on_progress,
                    "exporting_messages",
                    &account.account_id,
                    Some(session.title.clone()),
                    &totals,
                    &store,
                );
            }

            totals.session_count += 1;
            manifest_sessions.push(ManifestSessionEntry {
                session_id: session.session_id,
                session_hash,
                title: session.title,
                is_group: session.is_group,
                last_timestamp: session.last_timestamp,
                total_messages: session_total_msgs,
                avatar_path: session_avatar,
                months: month_entries,
            });
        }

        totals.merge_resolver(resolver);
        totals.account_count += 1;

        manifest_accounts.push(ManifestAccountEntry {
            account_key,
            account_id: account.account_id.clone(),
            wxid: account.wxid.clone(),
            display_name: account.display_name.clone(),
            avatar_path: self_avatar,
            sessions: manifest_sessions,
        });
    }

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(totals_into_html_report(
            totals,
            output_dir,
            index_html_path,
            &store,
            true,
        ));
    }

    emit_progress(
        on_progress,
        "writing_manifest",
        manifest_accounts
            .last()
            .map_or("", |a| a.account_id.as_str()),
        None,
        &totals,
        &store,
    );

    let generated_at_unix = current_unix_secs();

    let manifest = ManifestPayload {
        schema_version: MANIFEST_SCHEMA_VERSION,
        generated_at_unix,
        theme_default: request.theme_default,
        filter: ManifestFilter {
            session_ids: request.session_ids.clone(),
            start_timestamp: request.start_timestamp,
            end_timestamp: request.end_timestamp,
            media: request.media,
        },
        stats: ManifestStats {
            account_count: totals.account_count,
            session_count: totals.session_count,
            chunk_count: totals.chunk_count,
            total_messages: totals.total_messages,
            assets_written: store.assets_written(),
            assets_deduplicated: store.assets_deduplicated(),
            asset_bytes: store.asset_bytes(),
            decoded_media: totals.decoded_media,
            fallback_media: totals.fallback_media,
            missing_media: totals.missing_media,
        },
        accounts: manifest_accounts,
    };

    let manifest_path = output_dir.join("data").join("manifest.js");
    write_jsonp_file(
        &manifest_path,
        "window.__CHATFOLIO_REGISTER_MANIFEST__",
        &manifest,
    )?;
    write_bytes_atomic(&index_html_path, INDEX_HTML_TEMPLATE.as_bytes())?;

    emit_progress(on_progress, "completed", "", None, &totals, &store);

    Ok(totals_into_html_report(
        totals,
        output_dir,
        index_html_path,
        &store,
        false,
    ))
}

fn collect_session_month_groups(
    account: &ExportAccountSource,
    session_id: &str,
    request: &HtmlExportRequest,
    store: &mut ExportAssetStore,
    resolver: &mut AccountMediaResolver<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<Option<BTreeMap<String, Vec<ExportMessageRecord>>>, ExportError> {
    let opts = SessionCollectOptions {
        start_timestamp: request.start_timestamp,
        end_timestamp: request.end_timestamp,
        since_timestamp: None,
        watermark: None,
        media: request.media,
    };
    let Some(collected) =
        collect_session_messages_filtered(account, session_id, &opts, store, resolver, cancel)?
    else {
        return Ok(None);
    };
    let mut groups: BTreeMap<String, Vec<ExportMessageRecord>> = BTreeMap::new();
    for msg in collected.messages {
        let month = year_month_from_timestamp(msg.timestamp);
        groups.entry(month).or_default().push(msg);
    }
    Ok(Some(groups))
}

/// 将对象序列化为经过严格脚本闭合防注入转义的 JSONP 脚本并原子写盘。
fn write_jsonp_file<T: Serialize>(
    path: &Path,
    callback_name: &str,
    payload: &T,
) -> Result<(), ExportError> {
    let json = serde_json::to_string(payload)?;
    let escaped = escape_json_for_script(&json);
    let script = format!("{callback_name}({escaped});\n");
    write_bytes_atomic(path, script.as_bytes())
}

/// 对 JSONP 载荷执行脚本防闭合与行分隔符转义：`</` -> `<\/`、`<!--` -> `<\!--`、`\u2028`/`\u2029`。
#[must_use]
pub fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut idx = 0_usize;
    while idx < json.len() {
        let rest = &json[idx..];
        if rest.starts_with("</") {
            out.push_str("<\\/");
            idx += 2;
        } else if rest.starts_with("<!--") {
            out.push_str("<\\!--");
            idx += 4;
        } else if let Some(ch) = rest.chars().next() {
            match ch {
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                other => out.push(other),
            }
            idx += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// 将任意 `account_id` 清洗为跨平台安全、防冲突且规避 Windows 保留名的 `<safe_acc>` 路径段。
#[must_use]
pub fn sanitize_account_key<S: std::hash::BuildHasher>(
    account_id: &str,
    used_lower: &mut HashSet<String, S>,
) -> String {
    sanitize_path_segment(account_id, "account", "acct", 8, used_lower)
}

/// 计算固定长度、无特殊字符的 `<session_hash>` 路径段。
#[must_use]
pub fn session_hash_for(session_id: &str) -> String {
    let full = ExportAssetStore::sha256_hex(session_id.as_bytes());
    full[..24].to_owned()
}

const INDEX_HTML_TEMPLATE: &str = r#"<!DOCTYPE html>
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
.brand-title {
  font-weight: 700;
  font-size: 15px;
}
.brand-sub {
  font-size: 12px;
  color: var(--muted);
}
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
.session-count {
  font-size: 11px;
  color: var(--muted);
  flex-shrink: 0;
}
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
  width: min(360px, 100%);
}
.chat-search-wrap .input {
  flex: 1;
  min-width: 0;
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
.message-viewport {
  flex: 1;
  overflow-y: auto;
  padding: 18px;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.empty-state {
  margin: auto;
  text-align: center;
  color: var(--muted);
  max-width: 420px;
  line-height: 1.6;
}
.error-banner {
  margin: 12px 18px 0;
  padding: 10px 14px;
  border-radius: 8px;
  background: var(--danger-bg);
  color: var(--danger-text);
  font-size: 13px;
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
}
.msg-row.self {
  align-self: flex-end;
  flex-direction: row-reverse;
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
.quote-box {
  margin-top: 8px;
  padding: 8px 10px;
  border-left: 3px solid var(--accent);
  background: var(--card-bg);
  border-radius: 6px;
  font-size: 12px;
  color: var(--muted);
}
.quote-sender { font-weight: 600; color: var(--text); margin-bottom: 2px; }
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
  color: var(--accent);
  text-decoration: underline;
  word-break: break-all;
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
.voice-player {
  width: 250px;
  max-width: 100%;
  margin-top: 6px;
}
.modal-backdrop {
  position: fixed;
  inset: 0;
  background: rgba(15, 23, 42, 0.72);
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
  max-width: 720px;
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
  gap: 4px;
}
.forward-head {
  font-size: 12px;
  color: var(--muted);
}
.forward-summary {
  white-space: pre-wrap;
  line-height: 1.45;
}
.lightbox-img {
  max-width: 92vw;
  max-height: 86vh;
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
<body>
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
        <input class="input" id="msgSearchInput" type="search" placeholder="在当前月份消息中检索关键字...">
        <button type="button" class="btn" id="msgSearchClearBtn">清空</button>
      </div>
    </div>
    <div class="month-bar" id="monthBar"></div>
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
  <img class="lightbox-img" id="lightboxImg" alt="图片预览">
</div>

<script>
"use strict";
(function () {
  var manifestData = null;
  var loadedChunks = Object.create(null);
  var pendingChunkCallbacks = Object.create(null);
  var state = {
    accountKey: null,
    sessionHash: null,
    month: null,
    sessionQuery: "",
    msgQuery: "",
    theme: "system"
  };

  var elAccountSelect = document.getElementById("accountSelect");
  var elSessionSearch = document.getElementById("sessionSearchInput");
  var elSessionList = document.getElementById("sessionList");
  var elStatsStrip = document.getElementById("statsStrip");
  var elArchiveSub = document.getElementById("archiveSubtitle");
  var elChatTitle = document.getElementById("chatTitle");
  var elChatSub = document.getElementById("chatSubtitle");
  var elMonthBar = document.getElementById("monthBar");
  var elMsgSearch = document.getElementById("msgSearchInput");
  var elMsgClear = document.getElementById("msgSearchClearBtn");
  var elViewport = document.getElementById("messageViewport");
  var elErrorBanner = document.getElementById("errorBanner");
  var elThemeBtn = document.getElementById("themeToggleBtn");
  var elForwardModal = document.getElementById("forwardModal");
  var elForwardTitle = document.getElementById("forwardModalTitle");
  var elForwardBody = document.getElementById("forwardModalBody");
  var elForwardClose = document.getElementById("forwardModalCloseBtn");
  var elLightbox = document.getElementById("lightboxModal");
  var elLightboxImg = document.getElementById("lightboxImg");

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (typeof text === "string") node.textContent = text;
    return node;
  }

  function clearChildren(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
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

  function formatBytes(bytes) {
    if (typeof bytes !== "number" || bytes < 0) return "";
    if (bytes < 1024) return bytes + " B";
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
    return (bytes / (1024 * 1024)).toFixed(2) + " MB";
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

  function getActiveAccount() {
    if (!manifestData || !Array.isArray(manifestData.accounts)) return null;
    for (var i = 0; i < manifestData.accounts.length; i++) {
      if (manifestData.accounts[i].account_key === state.accountKey) return manifestData.accounts[i];
    }
    return manifestData.accounts[0] || null;
  }

  function getActiveSession(account) {
    if (!account || !Array.isArray(account.sessions)) return null;
    for (var i = 0; i < account.sessions.length; i++) {
      if (account.sessions[i].session_hash === state.sessionHash) return account.sessions[i];
    }
    return account.sessions[0] || null;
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
      item.addEventListener("click", function () {
        selectSession(sess);
      });
      elSessionList.appendChild(item);
    });
  }

  function renderMonthBar(sess) {
    clearChildren(elMonthBar);
    if (!sess || !sess.months.length) return;
    sess.months.forEach(function (m) {
      var btn = el("button", "month-pill" + (m.month === state.month ? " active" : ""), m.month + " (" + m.message_count + ")");
      btn.type = "button";
      btn.addEventListener("click", function () {
        selectMonth(sess, m);
      });
      elMonthBar.appendChild(btn);
    });
  }

  function selectAccount(accountKey) {
    state.accountKey = accountKey;
    var acc = getActiveAccount();
    state.sessionHash = acc && acc.sessions.length ? acc.sessions[0].session_hash : null;
    var sess = getActiveSession(acc);
    state.month = sess && sess.months.length ? sess.months[sess.months.length - 1].month : null;
    renderAccountSelect();
    renderSessionList();
    renderActiveSessionAndMonth();
  }

  function selectSession(sess) {
    state.sessionHash = sess.session_hash;
    state.month = sess.months.length ? sess.months[sess.months.length - 1].month : null;
    renderSessionList();
    renderActiveSessionAndMonth();
  }

  function selectMonth(sess, monthEntry) {
    state.month = monthEntry.month;
    renderMonthBar(sess);
    loadAndRenderChunk(state.accountKey, sess, monthEntry);
  }

  function renderActiveSessionAndMonth() {
    var acc = getActiveAccount();
    var sess = getActiveSession(acc);
    if (!acc || !sess) {
      elChatTitle.textContent = "无可浏览会话";
      elChatSub.textContent = "当前账号没有已导出的消息分片";
      clearChildren(elMonthBar);
      clearChildren(elViewport);
      elViewport.appendChild(el("div", "empty-state", "暂无可展示消息。"));
      return;
    }
    elChatTitle.textContent = sess.title;
    elChatSub.textContent = acc.display_name + " · " + sess.session_id + " · 共 " + sess.total_messages + " 条消息";
    renderMonthBar(sess);
    var targetMonth = null;
    for (var i = 0; i < sess.months.length; i++) {
      if (sess.months[i].month === state.month) {
        targetMonth = sess.months[i];
        break;
      }
    }
    if (!targetMonth && sess.months.length) {
      targetMonth = sess.months[sess.months.length - 1];
      state.month = targetMonth.month;
    }
    if (targetMonth) {
      loadAndRenderChunk(acc.account_key, sess, targetMonth);
    }
  }

  function loadAndRenderChunk(accountKey, sess, monthEntry) {
    showError("");
    var key = chunkCacheKey(accountKey, sess.session_hash, monthEntry.month);
    if (loadedChunks[key]) {
      renderMessages(loadedChunks[key]);
      return;
    }
    if (!isSafeChunkPath(monthEntry.script_path)) {
      showError("分片路径校验失败：" + monthEntry.script_path);
      return;
    }

    clearChildren(elViewport);
    elViewport.appendChild(el("div", "empty-state", "正在加载分片 " + monthEntry.month + " ..."));

    var oldLoader = document.querySelector("script[data-chunk-loader='1']");
    if (oldLoader && oldLoader.parentNode) oldLoader.parentNode.removeChild(oldLoader);

    pendingChunkCallbacks[key] = function (ok, errText) {
      delete pendingChunkCallbacks[key];
      if (!ok) {
        showError(errText || ("无法加载分片脚本：" + monthEntry.script_path));
        clearChildren(elViewport);
        elViewport.appendChild(el("div", "empty-state", "分片加载失败，请确认 data/ 目录完整。"));
        return;
      }
      if (state.accountKey === accountKey && state.sessionHash === sess.session_hash && state.month === monthEntry.month) {
        renderMessages(loadedChunks[key] || []);
      }
    };

    var script = document.createElement("script");
    script.setAttribute("data-chunk-loader", "1");
    script.src = monthEntry.script_path;
    script.onload = function () {
      if (pendingChunkCallbacks[key]) {
        if (loadedChunks[key]) {
          pendingChunkCallbacks[key](true);
        } else {
          pendingChunkCallbacks[key](false, "分片脚本未注册有效消息数据：" + monthEntry.script_path);
        }
      }
    };
    script.onerror = function () {
      if (pendingChunkCallbacks[key]) {
        pendingChunkCallbacks[key](false, "读取分片文件失败（file:// 路径缺失或被拦截）：" + monthEntry.script_path);
      }
    };
    document.body.appendChild(script);
  }

  function messageMatchesQuery(msg, q) {
    if (!q) return true;
    var parts = [msg.sender_name, msg.text];
    var c = msg.content || {};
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
    return parts.join("\n").toLowerCase().indexOf(q) !== -1;
  }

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

  function openLightbox(src) {
    if (!isSafeAssetPath(src)) return;
    elLightboxImg.src = src;
    elLightbox.classList.add("open");
  }

  function renderForwardItems(container, items) {
    items.forEach(function (item) {
      var node = el("div", "forward-node");
      node.appendChild(el("div", "forward-head", (item.sender_name || "未知") + " · " + (item.timestamp_label || "") + " [" + (item.kind || "unknown") + "]"));
      node.appendChild(el("div", "forward-summary", item.summary || ""));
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

  function renderContentNode(msg) {
    var c = msg.content || { type: "unknown", raw_type: msg.raw_type, summary: msg.text };
    switch (c.type) {
      case "text":
        return el("div", "text-body", c.text || "");
      case "quote": {
        var wrap = el("div");
        wrap.appendChild(el("div", "text-body", c.text || ""));
        var q = el("div", "quote-box");
        if (c.quoted_sender) q.appendChild(el("div", "quote-sender", c.quoted_sender));
        q.appendChild(el("div", "", c.quoted_content || ""));
        wrap.appendChild(q);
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
          var img = el("img", "media-img");
          img.src = m.asset_path;
          img.alt = "聊天图片";
          img.loading = "lazy";
          img.addEventListener("click", function () { openLightbox(m.asset_path); });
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
          var eimg = el("img", "emoji-img");
          eimg.src = em.asset_path;
          eimg.alt = (c.card && c.card.title) || "自定义表情";
          eimg.loading = "lazy";
          emWrap.appendChild(eimg);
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
        return vWrap;
      }
      case "video": {
        var vidCard = el("div", "card");
        vidCard.appendChild(el("div", "card-badge", "视频"));
        var dur = typeof c.play_length_sec === "number" ? c.play_length_sec + " 秒" : "未知时长";
        var sz = typeof c.length === "number" ? " · " + formatBytes(c.length) : "";
        vidCard.appendChild(el("div", "card-title", "视频消息 (" + dur + sz + ")"));
        var vidm = c.media || {};
        if (isSafeAssetPath(vidm.asset_path)) {
          var thumb = el("img", "media-img");
          thumb.src = vidm.asset_path;
          thumb.alt = "视频缩略图";
          thumb.loading = "lazy";
          thumb.addEventListener("click", function () { openLightbox(vidm.asset_path); });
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
        return renderInfoCard("文件", { title: c.file_name || "未命名文件", details: details });
      }
      case "merged_forward": {
        var mf = el("div", "card");
        mf.appendChild(el("div", "card-badge", "合并转发"));
        mf.appendChild(el("div", "card-title", c.title || "聊天记录"));
        var count = Array.isArray(c.items) ? c.items.length : 0;
        mf.appendChild(el("div", "card-sub", "包含 " + count + " 条顶层转发记录"));
        var openBtn = el("button", "btn", "展开查看合并转发内容");
        openBtn.type = "button";
        openBtn.addEventListener("click", function () {
          openForwardModal(c.title, c.items || [], !!c.truncated_by_depth);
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
    var q = state.msgQuery.trim().toLowerCase();
    var filtered = (messages || []).filter(function (m) { return messageMatchesQuery(m, q); });
    if (!filtered.length) {
      elViewport.appendChild(el("div", "empty-state", q ? "当前月份中没有匹配关键字的消息。" : "该月份分片没有消息记录。"));
      return;
    }
    var frag = document.createDocumentFragment();
    filtered.forEach(function (msg) {
      if (msg.kind === "system" || (msg.content && msg.content.type === "system")) {
        var sysText = (msg.content && msg.content.text) || msg.text || "[系统消息]";
        frag.appendChild(el("div", "msg-system", msg.time_label + " · " + sysText));
        return;
      }
      var row = el("div", "msg-row" + (msg.is_self ? " self" : ""));
      row.appendChild(renderAvatar(msg.sender_avatar, msg.sender_name));
      var col = el("div", "msg-col");
      var meta = el("div", "msg-meta");
      meta.appendChild(el("span", "", msg.sender_name || msg.sender_id));
      meta.appendChild(el("span", "", msg.time_label || ""));
      col.appendChild(meta);
      var bubble = el("div", "bubble");
      bubble.appendChild(renderContentNode(msg));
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
  elMsgSearch.addEventListener("input", function () {
    state.msgQuery = elMsgSearch.value;
    var acc = getActiveAccount();
    var sess = getActiveSession(acc);
    if (acc && sess && state.month) {
      var key = chunkCacheKey(acc.account_key, sess.session_hash, state.month);
      if (loadedChunks[key]) renderMessages(loadedChunks[key]);
    }
  });
  elMsgClear.addEventListener("click", function () {
    elMsgSearch.value = "";
    state.msgQuery = "";
    elMsgSearch.dispatchEvent(new Event("input"));
  });

  elForwardClose.addEventListener("click", function () { elForwardModal.classList.remove("open"); });
  elForwardModal.addEventListener("click", function (ev) {
    if (ev.target === elForwardModal) elForwardModal.classList.remove("open");
  });
  elLightbox.addEventListener("click", function () {
    elLightbox.classList.remove("open");
    elLightboxImg.removeAttribute("src");
  });
  document.addEventListener("keydown", function (ev) {
    if (ev.key === "Escape") {
      elForwardModal.classList.remove("open");
      elLightbox.classList.remove("open");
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
    if (pendingChunkCallbacks[key]) {
      pendingChunkCallbacks[key](true);
    }
  };
})();
</script>
<script src="data/manifest.js"></script>
</body>
</html>
"#;
