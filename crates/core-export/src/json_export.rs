//! 结构化增量游标 JSON 导出引擎（基于 `(timestamp, local_id, shard)` 全序水位续导）。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Serialize;

use crate::assets::{
    AccountMediaResolver, ExportAssetStore, validate_export_output_dir, write_bytes_atomic,
};
use crate::common::{
    ExportRunTotals, MANIFEST_SCHEMA_VERSION, SessionCollectOptions, collect_protected_dirs,
    collect_session_messages_filtered, collect_target_sessions, current_unix_secs, emit_progress,
    is_cancelled, normalize_session_filter, sanitize_session_key, validate_accounts_and_range,
    validate_export_file_path,
};
use crate::error::ExportError;
use crate::html::{sanitize_account_key, session_hash_for};
use crate::model::{
    ExportCursorFile, ExportMessageRecord, ExportProgress, ExportSessionCursor, JsonExportReport,
    JsonExportRequest, MediaExportOptions,
};

#[derive(Debug, Serialize)]
struct JsonManifestFilter {
    session_ids: Option<Vec<String>>,
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
    since_timestamp: Option<i64>,
    media: MediaExportOptions,
}

#[derive(Debug, Serialize)]
struct JsonManifestStats {
    account_count: usize,
    session_count: usize,
    total_messages: usize,
    skipped_by_cursor: usize,
    global_next_since: Option<i64>,
    assets_written: usize,
    assets_deduplicated: usize,
    asset_bytes: u64,
    decoded_media: usize,
    fallback_media: usize,
    missing_media: usize,
}

#[derive(Debug, Serialize)]
struct JsonManifestSessionEntry {
    session_id: String,
    session_hash: String,
    title: String,
    is_group: bool,
    last_timestamp: i64,
    message_count: usize,
    file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_path: Option<String>,
    watermark: ExportSessionCursor,
}

#[derive(Debug, Serialize)]
struct JsonManifestAccountEntry {
    account_key: String,
    account_id: String,
    wxid: String,
    display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_path: Option<String>,
    sessions: Vec<JsonManifestSessionEntry>,
}

#[derive(Debug, Serialize)]
struct JsonManifestPayload {
    schema_version: u32,
    generated_at_unix: u64,
    cursor_file: String,
    filter: JsonManifestFilter,
    stats: JsonManifestStats,
    accounts: Vec<JsonManifestAccountEntry>,
}

#[derive(Debug, Serialize)]
struct JsonSessionPayload {
    schema_version: u32,
    account_id: String,
    account_key: String,
    wxid: String,
    session_id: String,
    session_hash: String,
    title: String,
    is_group: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    avatar_path: Option<String>,
    watermark: ExportSessionCursor,
    message_count: usize,
    messages: Vec<ExportMessageRecord>,
}

/// 执行结构化增量游标 JSON 导出，产出 `<out>/manifest.json`、`<out>/accounts/<safe_acc>/<safe_session>.json`
/// 及原子写出的增量游标文件（默认 `<out>/cursor.json`）。
///
/// - 若显式传入 `cursor_path` 但文件不存在、格式非法或 `schema_version` 不匹配，立即返回 `ExportError`，
///   绝不静默回退全量导出；
/// - 严格校验 `output_dir`、`cursor_path` 与 `cursor_out_path` 不得与受保护目录重叠；
/// - 若导出过程被协作取消，返回 `cancelled: true` 且绝不覆写既有游标文件；
/// - 若完成导出且某会话新增 0 条消息，完整保留其在原游标中的水位与累计导出计数。
#[allow(clippy::too_many_lines)]
pub fn export_accounts_json(
    request: &JsonExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<JsonExportReport, ExportError> {
    validate_accounts_and_range(
        &request.accounts,
        request.start_timestamp,
        request.end_timestamp,
    )?;
    if let (Some(since), Some(end)) = (request.since_timestamp, request.end_timestamp)
        && since > end
    {
        return Err(ExportError::InvalidArgument(format!(
            "增量起始时间戳 ({since}) 不能大于结束时间戳 ({end})"
        )));
    }

    let protected_dirs = collect_protected_dirs(&request.accounts);
    validate_export_output_dir(&request.output_dir, &protected_dirs)?;

    let output_dir = request.output_dir.clone();
    let manifest_path = output_dir.join("manifest.json");
    let cursor_out_path = request
        .cursor_out_path
        .clone()
        .unwrap_or_else(|| output_dir.join("cursor.json"));
    validate_export_file_path(&cursor_out_path, &protected_dirs, "输出游标路径")?;

    let (loaded_global_next_since, mut next_sessions) =
        if let Some(cursor_in_path) = request.cursor_path.as_deref() {
            validate_export_file_path(cursor_in_path, &protected_dirs, "输入游标路径")?;
            let loaded = load_cursor_file(cursor_in_path)?;
            (loaded.global_next_since, loaded.sessions)
        } else {
            (None, BTreeMap::new())
        };

    let mut store = ExportAssetStore::with_limits(
        &output_dir,
        request.media.max_single_file_bytes,
        request.media.max_total_media_bytes,
    );
    let mut totals = ExportRunTotals::new();

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(totals_into_json_report(
            totals,
            output_dir,
            manifest_path,
            cursor_out_path,
            loaded_global_next_since,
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
            return Ok(totals_into_json_report(
                totals,
                output_dir,
                manifest_path,
                cursor_out_path,
                loaded_global_next_since,
                &store,
                true,
            ));
        }

        let account_key = sanitize_account_key(&account.account_id, &mut used_account_keys);
        let mut used_session_keys = HashSet::new();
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
                return Ok(totals_into_json_report(
                    totals,
                    output_dir,
                    manifest_path,
                    cursor_out_path,
                    loaded_global_next_since,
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

            let (cursor_key, existing_wm) =
                lookup_session_watermark(&next_sessions, &account.account_id, &session.session_id);
            let collect_opts = SessionCollectOptions {
                start_timestamp: request.start_timestamp,
                end_timestamp: request.end_timestamp,
                since_timestamp: request.since_timestamp,
                watermark: existing_wm.as_ref(),
                media: request.media,
            };

            let Some(collected) = collect_session_messages_filtered(
                account,
                &session.session_id,
                &collect_opts,
                &mut store,
                &mut resolver,
                cancel,
            )?
            else {
                totals.merge_resolver(resolver);
                emit_progress(
                    on_progress,
                    "cancelled",
                    &account.account_id,
                    Some(session.title),
                    &totals,
                    &store,
                );
                return Ok(totals_into_json_report(
                    totals,
                    output_dir,
                    manifest_path,
                    cursor_out_path,
                    loaded_global_next_since,
                    &store,
                    true,
                ));
            };

            totals.skipped_by_cursor += collected.skipped_by_cursor;

            let Some(last_msg) = collected.messages.iter().max_by(|a, b| {
                (a.timestamp, a.local_id, a.shard.as_str()).cmp(&(
                    b.timestamp,
                    b.local_id,
                    b.shard.as_str(),
                ))
            }) else {
                continue;
            };

            let prev_count = existing_wm.as_ref().map_or(0, |w| w.exported_count);
            let added_count = u64::try_from(collected.messages.len()).unwrap_or(u64::MAX);
            let updated_wm = ExportSessionCursor {
                account_id: account.account_id.clone(),
                session_id: session.session_id.clone(),
                last_timestamp: last_msg.timestamp,
                last_local_id: last_msg.local_id,
                last_shard: last_msg.shard.clone(),
                exported_count: prev_count.saturating_add(added_count),
            };

            let session_hash = session_hash_for(&session.session_id);
            let safe_session = sanitize_session_key(&session.session_id, &mut used_session_keys);
            let file_rel = format!("accounts/{account_key}/{safe_session}.json");
            let session_file_path = output_dir
                .join("accounts")
                .join(&account_key)
                .join(format!("{safe_session}.json"));

            let session_avatar = resolver.resolve_sender_avatar(
                &mut store,
                &session.session_id,
                request.media.include_avatars,
            );
            let msg_count = collected.messages.len();
            let session_payload = JsonSessionPayload {
                schema_version: MANIFEST_SCHEMA_VERSION,
                account_id: account.account_id.clone(),
                account_key: account_key.clone(),
                wxid: account.wxid.clone(),
                session_id: session.session_id.clone(),
                session_hash: session_hash.clone(),
                title: session.title.clone(),
                is_group: session.is_group,
                avatar_path: session_avatar.clone(),
                watermark: updated_wm.clone(),
                message_count: msg_count,
                messages: collected.messages,
            };
            write_json_pretty_atomic(&session_file_path, &session_payload)?;

            next_sessions.insert(cursor_key, updated_wm.clone());
            totals.total_messages += msg_count;
            totals.session_count += 1;

            manifest_sessions.push(JsonManifestSessionEntry {
                session_id: session.session_id,
                session_hash,
                title: session.title,
                is_group: session.is_group,
                last_timestamp: session.last_timestamp,
                message_count: msg_count,
                file_path: file_rel,
                avatar_path: session_avatar,
                watermark: updated_wm,
            });

            emit_progress(
                on_progress,
                "exporting_messages",
                &account.account_id,
                manifest_sessions.last().map(|s| s.title.clone()),
                &totals,
                &store,
            );
        }

        totals.merge_resolver(resolver);
        totals.account_count += 1;

        manifest_accounts.push(JsonManifestAccountEntry {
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
        return Ok(totals_into_json_report(
            totals,
            output_dir,
            manifest_path,
            cursor_out_path,
            loaded_global_next_since,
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
    let global_next_since = next_sessions
        .values()
        .map(|wm| wm.last_timestamp)
        .max()
        .or(loaded_global_next_since);

    let cursor_file = ExportCursorFile {
        schema_version: MANIFEST_SCHEMA_VERSION,
        generated_at_unix,
        global_next_since,
        sessions: next_sessions,
    };

    let cursor_file_label = cursor_out_path
        .file_name()
        .map_or_else(|| "cursor.json".to_owned(), |n| n.to_string_lossy().into_owned());

    let manifest = JsonManifestPayload {
        schema_version: MANIFEST_SCHEMA_VERSION,
        generated_at_unix,
        cursor_file: cursor_file_label,
        filter: JsonManifestFilter {
            session_ids: request.session_ids.clone(),
            start_timestamp: request.start_timestamp,
            end_timestamp: request.end_timestamp,
            since_timestamp: request.since_timestamp,
            media: request.media,
        },
        stats: JsonManifestStats {
            account_count: totals.account_count,
            session_count: totals.session_count,
            total_messages: totals.total_messages,
            skipped_by_cursor: totals.skipped_by_cursor,
            global_next_since,
            assets_written: store.assets_written(),
            assets_deduplicated: store.assets_deduplicated(),
            asset_bytes: store.asset_bytes(),
            decoded_media: totals.decoded_media,
            fallback_media: totals.fallback_media,
            missing_media: totals.missing_media,
        },
        accounts: manifest_accounts,
    };

    write_json_pretty_atomic(&manifest_path, &manifest)?;
    write_json_pretty_atomic(&cursor_out_path, &cursor_file)?;

    emit_progress(on_progress, "completed", "", None, &totals, &store);

    Ok(totals_into_json_report(
        totals,
        output_dir,
        manifest_path,
        cursor_out_path,
        global_next_since,
        &store,
        false,
    ))
}

fn totals_into_json_report(
    totals: ExportRunTotals,
    output_dir: PathBuf,
    manifest_path: PathBuf,
    cursor_out_path: PathBuf,
    global_next_since: Option<i64>,
    store: &ExportAssetStore,
    cancelled: bool,
) -> JsonExportReport {
    JsonExportReport {
        output_dir,
        manifest_path,
        cursor_out_path,
        account_count: totals.account_count,
        session_count: totals.session_count,
        total_messages: totals.total_messages,
        skipped_by_cursor: totals.skipped_by_cursor,
        global_next_since,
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

fn load_cursor_file(path: &Path) -> Result<ExportCursorFile, ExportError> {
    if !path.exists() {
        return Err(ExportError::InvalidArgument(format!(
            "增量游标文件不存在：{}",
            path.display()
        )));
    }
    if !path.is_file() {
        return Err(ExportError::InvalidArgument(format!(
            "增量游标路径不是有效文件：{}",
            path.display()
        )));
    }

    let bytes = fs::read(path)
        .map_err(|err| ExportError::io(format!("读取增量游标文件 {}", path.display()), &err))?;
    let parsed: ExportCursorFile = serde_json::from_slice(&bytes)?;
    if parsed.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(ExportError::InvalidArgument(format!(
            "不支持的增量游标 schema_version={}（仅支持 {}）",
            parsed.schema_version, MANIFEST_SCHEMA_VERSION
        )));
    }
    Ok(parsed)
}

fn lookup_session_watermark(
    sessions: &BTreeMap<String, ExportSessionCursor>,
    account_id: &str,
    session_id: &str,
) -> (String, Option<ExportSessionCursor>) {
    let primary_key = format!("{account_id}::{session_id}");
    if let Some(found) = sessions.get(&primary_key) {
        return (primary_key, Some(found.clone()));
    }
    if let Some((alt_key, found)) = sessions
        .iter()
        .find(|(_, v)| v.account_id == account_id && v.session_id == session_id)
    {
        return (alt_key.clone(), Some(found.clone()));
    }
    (primary_key, None)
}

fn write_json_pretty_atomic<T: Serialize>(path: &Path, payload: &T) -> Result<(), ExportError> {
    let json = serde_json::to_string_pretty(payload)?;
    let mut bytes = json.into_bytes();
    bytes.push(b'\n');
    write_bytes_atomic(path, &bytes)
}
