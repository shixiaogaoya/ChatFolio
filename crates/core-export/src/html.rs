//! 纯 `file://` 协议按月 JSONP 分片离线 HTML 导出引擎。

use std::collections::{BTreeMap, HashMap, HashSet};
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
use crate::html_template::render_index_html;
use crate::model::{
    ExportAccountSource, ExportMessageContent, ExportMessageRecord, ExportProgress,
    HtmlExportReport, HtmlExportRequest, HtmlThemeDefault, MediaExportOptions,
    date_ymd_from_timestamp, year_month_from_timestamp,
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
struct ManifestDayEntry {
    date: String,
    count: usize,
}

#[derive(Debug, Serialize)]
struct ManifestMonthEntry {
    month: String,
    script_path: String,
    message_count: usize,
    days: Vec<ManifestDayEntry>,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quote_target_months: BTreeMap<String, String>,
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
struct HtmlChunkMessage<'a> {
    #[serde(flatten)]
    record: &'a ExportMessageRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_id_str: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quoted_server_id_str: Option<String>,
}

#[derive(Debug, Serialize)]
struct ChunkPayload<'a> {
    account_key: String,
    session_id: String,
    session_hash: String,
    month: String,
    messages: Vec<HtmlChunkMessage<'a>>,
}

fn build_html_chunk_messages(messages: &[ExportMessageRecord]) -> Vec<HtmlChunkMessage<'_>> {
    messages
        .iter()
        .map(|record| {
            let quoted_server_id_str = match &record.content {
                ExportMessageContent::Quote {
                    quoted_server_id: Some(qid),
                    ..
                } if *qid > 0 => Some(qid.to_string()),
                _ => None,
            };
            HtmlChunkMessage {
                record,
                server_id_str: (record.server_id > 0).then(|| record.server_id.to_string()),
                quoted_server_id_str,
            }
        })
        .collect()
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
    let mut store = ExportAssetStore::with_limits(
        &output_dir,
        request.media.max_single_file_bytes,
        request.media.max_total_media_bytes,
    );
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
            let quote_target_months = build_session_quote_target_months(&month_groups);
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
                let days = collect_month_day_entries(&messages);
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

                let chunk_messages = build_html_chunk_messages(&messages);
                let chunk_payload = ChunkPayload {
                    account_key: account_key.clone(),
                    session_id: session.session_id.clone(),
                    session_hash: session_hash.clone(),
                    month: month.clone(),
                    messages: chunk_messages,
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
                    days,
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
                quote_target_months,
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
    let index_html = render_index_html();
    write_bytes_atomic(&index_html_path, index_html.as_bytes())?;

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

fn collect_month_day_entries(messages: &[ExportMessageRecord]) -> Vec<ManifestDayEntry> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unknown_count = 0_usize;
    for msg in messages {
        let day = date_ymd_from_timestamp(msg.timestamp);
        if day == "unknown-date" {
            unknown_count += 1;
        } else {
            *counts.entry(day).or_insert(0) += 1;
        }
    }
    let mut entries: Vec<ManifestDayEntry> = counts
        .into_iter()
        .map(|(date, count)| ManifestDayEntry { date, count })
        .collect();
    if unknown_count > 0 {
        entries.push(ManifestDayEntry {
            date: "unknown-date".to_owned(),
            count: unknown_count,
        });
    }
    entries
}

fn build_session_quote_target_months(
    month_groups: &BTreeMap<String, Vec<ExportMessageRecord>>,
) -> BTreeMap<String, String> {
    let mut server_id_to_month: HashMap<i64, &str> = HashMap::new();
    for (month, messages) in month_groups {
        for msg in messages {
            if msg.server_id > 0 {
                server_id_to_month.insert(msg.server_id, month.as_str());
            }
        }
    }
    let mut targets = BTreeMap::new();
    for messages in month_groups.values() {
        for msg in messages {
            if let ExportMessageContent::Quote {
                quoted_server_id: Some(qid),
                ..
            } = &msg.content
                && *qid > 0
                && let Some(&target_month) = server_id_to_month.get(qid)
            {
                targets.insert(qid.to_string(), target_month.to_owned());
            }
        }
    }
    targets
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
