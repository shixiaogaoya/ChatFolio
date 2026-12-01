//! 离线 Markdown 归档导出引擎（按 UTC+8 日期分组、16 种消息排版、安全转义与去重相对媒体引用）。

use core::fmt::Write as _;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use crate::assets::{
    AccountMediaResolver, ExportAssetStore, validate_export_output_dir, write_bytes_atomic,
};
use crate::common::{
    ExportRunTotals, SessionCollectOptions, collect_protected_dirs,
    collect_session_messages_filtered, collect_target_sessions, current_unix_secs, emit_progress,
    is_cancelled, normalize_session_filter, sanitize_session_key, validate_accounts_and_range,
};
use crate::error::ExportError;
use crate::html::sanitize_account_key;
use crate::model::{
    ExportForwardedItem, ExportInfoCard, ExportMediaRef, ExportMediaStatus, ExportMessageContent,
    ExportMessageRecord, ExportProgress, MarkdownExportReport, MarkdownExportRequest,
    MediaExportOptions, date_ymd_from_timestamp, format_timestamp_label,
};

struct MarkdownSessionSummary {
    title: String,
    session_id: String,
    is_group: bool,
    message_count: usize,
    rel_path: String,
}

struct MarkdownAccountSummary {
    account_id: String,
    display_name: String,
    sessions: Vec<MarkdownSessionSummary>,
}

/// 执行离线 Markdown 归档导出，生成 `<out>/README.md` 与 `<out>/accounts/<safe_acc>/<safe_session>.md`。
#[allow(clippy::too_many_lines)]
pub fn export_accounts_markdown(
    request: &MarkdownExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<MarkdownExportReport, ExportError> {
    validate_accounts_and_range(
        &request.accounts,
        request.start_timestamp,
        request.end_timestamp,
    )?;

    let protected_dirs = collect_protected_dirs(&request.accounts);
    validate_export_output_dir(&request.output_dir, &protected_dirs)?;

    let output_dir = request.output_dir.clone();
    let readme_path = output_dir.join("README.md");
    let mut store = ExportAssetStore::with_limits(
        &output_dir,
        request.media.max_single_file_bytes,
        request.media.max_total_media_bytes,
    );
    let mut totals = ExportRunTotals::new();

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(totals_into_markdown_report(
            totals,
            output_dir,
            readme_path,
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
    let mut account_summaries = Vec::with_capacity(request.accounts.len());
    let collect_opts = SessionCollectOptions {
        start_timestamp: request.start_timestamp,
        end_timestamp: request.end_timestamp,
        since_timestamp: None,
        watermark: None,
        media: request.media,
    };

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
            return Ok(totals_into_markdown_report(
                totals,
                output_dir,
                readme_path,
                &store,
                true,
            ));
        }

        let account_key = sanitize_account_key(&account.account_id, &mut used_account_keys);
        let mut used_session_keys = HashSet::new();
        let mut resolver = AccountMediaResolver::new(account);
        let _self_avatar = resolver.resolve_sender_avatar(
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
        let mut session_summaries = Vec::new();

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
                return Ok(totals_into_markdown_report(
                    totals,
                    output_dir,
                    readme_path,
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
                return Ok(totals_into_markdown_report(
                    totals,
                    output_dir,
                    readme_path,
                    &store,
                    true,
                ));
            };

            if collected.messages.is_empty() {
                continue;
            }

            let _session_avatar = resolver.resolve_sender_avatar(
                &mut store,
                &session.session_id,
                request.media.include_avatars,
            );

            let safe_session = sanitize_session_key(&session.session_id, &mut used_session_keys);
            let rel_path = format!("accounts/{account_key}/{safe_session}.md");
            let session_file_path = output_dir
                .join("accounts")
                .join(&account_key)
                .join(format!("{safe_session}.md"));

            let msg_count = collected.messages.len();
            let markdown_doc = render_session_markdown(
                &account.display_name,
                &account.account_id,
                &session.title,
                &session.session_id,
                session.is_group,
                &collected.messages,
            );
            write_bytes_atomic(&session_file_path, markdown_doc.as_bytes())?;

            totals.total_messages += msg_count;
            totals.session_count += 1;
            session_summaries.push(MarkdownSessionSummary {
                title: session.title,
                session_id: session.session_id,
                is_group: session.is_group,
                message_count: msg_count,
                rel_path,
            });

            emit_progress(
                on_progress,
                "exporting_messages",
                &account.account_id,
                session_summaries.last().map(|s| s.title.clone()),
                &totals,
                &store,
            );
        }

        totals.merge_resolver(resolver);
        totals.account_count += 1;
        account_summaries.push(MarkdownAccountSummary {
            account_id: account.account_id.clone(),
            display_name: account.display_name.clone(),
            sessions: session_summaries,
        });
    }

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(totals_into_markdown_report(
            totals,
            output_dir,
            readme_path,
            &store,
            true,
        ));
    }

    emit_progress(
        on_progress,
        "writing_manifest",
        account_summaries
            .last()
            .map_or("", |a| a.account_id.as_str()),
        None,
        &totals,
        &store,
    );

    let readme_doc = render_readme_markdown(request, &totals, &store, &account_summaries);
    write_bytes_atomic(&readme_path, readme_doc.as_bytes())?;

    emit_progress(on_progress, "completed", "", None, &totals, &store);

    Ok(totals_into_markdown_report(
        totals,
        output_dir,
        readme_path,
        &store,
        false,
    ))
}

fn totals_into_markdown_report(
    totals: ExportRunTotals,
    output_dir: PathBuf,
    readme_path: PathBuf,
    store: &ExportAssetStore,
    cancelled: bool,
) -> MarkdownExportReport {
    MarkdownExportReport {
        output_dir,
        readme_path,
        account_count: totals.account_count,
        session_count: totals.session_count,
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

fn render_readme_markdown(
    request: &MarkdownExportRequest,
    totals: &ExportRunTotals,
    store: &ExportAssetStore,
    accounts: &[MarkdownAccountSummary],
) -> String {
    let mut out = String::with_capacity(2048);
    let generated = current_unix_secs();
    let generated_i64 = i64::try_from(generated).unwrap_or(0);

    let _ = writeln!(out, "# ChatFolio 离线聊天归档（Markdown）");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- 生成时间（UTC+8）：{}",
        format_timestamp_label(generated_i64)
    );
    let _ = writeln!(out, "- 账号数：{}", totals.account_count);
    let _ = writeln!(out, "- 会话数：{}", totals.session_count);
    let _ = writeln!(out, "- 消息总数：{}", totals.total_messages);
    let _ = writeln!(
        out,
        "- 媒体携带：{}",
        describe_media_options(request.media)
    );
    let _ = writeln!(
        out,
        "- 资产去重统计：新增 {} 个（{} 字节），复用去重 {} 次",
        store.assets_written(),
        store.asset_bytes(),
        store.assets_deduplicated()
    );
    let _ = writeln!(
        out,
        "- 媒体解析统计：成功 {}，降级/缩略图 {}，缺失 {}",
        totals.decoded_media, totals.fallback_media, totals.missing_media
    );

    if let Some(start) = request.start_timestamp {
        let _ = writeln!(
            out,
            "- 起始时间过滤：{} ({start})",
            format_timestamp_label(start)
        );
    }
    if let Some(end) = request.end_timestamp {
        let _ = writeln!(
            out,
            "- 结束时间过滤：{} ({end})",
            format_timestamp_label(end)
        );
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## 账号与会话索引");
    let _ = writeln!(out);

    for acc in accounts {
        let _ = writeln!(
            out,
            "### {} (`{}`)",
            escape_markdown_inline(&acc.display_name),
            escape_code_span(&acc.account_id)
        );
        let _ = writeln!(out);
        if acc.sessions.is_empty() {
            let _ = writeln!(out, "_该账号在当前筛选条件下无匹配会话消息。_");
            let _ = writeln!(out);
            continue;
        }
        let _ = writeln!(out, "| 会话 | 类型 | 消息数 | 归档文档 |");
        let _ = writeln!(out, "| :--- | :--- | ---: | :--- |");
        for sess in &acc.sessions {
            let kind_label = if sess.is_group { "群聊" } else { "单聊" };
            let title_esc = escape_markdown_inline(&sess.title);
            let sid_esc = escape_markdown_inline(&sess.session_id);
            let _ = writeln!(
                out,
                "| {title_esc} ({sid_esc}) | {kind_label} | {} | [查看归档]({}) |",
                sess.message_count, sess.rel_path
            );
        }
        let _ = writeln!(out);
    }

    out
}

fn describe_media_options(media: MediaExportOptions) -> String {
    if media.is_text_only() {
        return "纯文本模式（未导出媒体资产）".to_owned();
    }
    let mut enabled = Vec::new();
    if media.include_images {
        enabled.push("图片/视频缩略图".to_owned());
    }
    if media.include_avatars {
        enabled.push("头像".to_owned());
    }
    if media.include_emojis {
        enabled.push("表情".to_owned());
    }
    if media.include_voices {
        enabled.push("语音 WAV".to_owned());
    }
    if media.include_videos {
        enabled.push("视频原片".to_owned());
    }
    if media.include_files {
        enabled.push("文件附件".to_owned());
    }
    if let Some(limit) = media.max_single_file_bytes {
        enabled.push(format!("单文件上限 {limit}B"));
    }
    if let Some(budget) = media.max_total_media_bytes {
        enabled.push(format!("总媒体预算 {budget}B"));
    }
    enabled.join("、")
}

fn render_session_markdown(
    account_display_name: &str,
    account_id: &str,
    session_title: &str,
    session_id: &str,
    is_group: bool,
    messages: &[ExportMessageRecord],
) -> String {
    let mut out = String::with_capacity(messages.len().saturating_mul(160).max(512));
    let kind_label = if is_group { "群聊" } else { "单聊" };

    let _ = writeln!(out, "# {}", escape_markdown_inline(session_title));
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- 所属账号：{} (`{}`)",
        escape_markdown_inline(account_display_name),
        escape_code_span(account_id)
    );
    let _ = writeln!(
        out,
        "- 会话标识：`{}`（{kind_label}）",
        escape_code_span(session_id)
    );
    let _ = writeln!(out, "- 导出消息数：{}", messages.len());
    let _ = writeln!(out, "- [返回总览索引](../../README.md)");
    let _ = writeln!(out);

    let mut by_date: BTreeMap<String, Vec<&ExportMessageRecord>> = BTreeMap::new();
    for msg in messages {
        let day = date_ymd_from_timestamp(msg.timestamp);
        by_date.entry(day).or_default().push(msg);
    }

    for (day, day_messages) in by_date {
        let _ = writeln!(out, "## {day}");
        let _ = writeln!(out);
        for msg in day_messages {
            render_single_message(&mut out, msg);
        }
    }

    out
}

fn render_single_message(out: &mut String, msg: &ExportMessageRecord) {
    let time_part = msg
        .time_label
        .split_once(' ')
        .map_or(msg.time_label.as_str(), |(_, hms)| hms);
    let sender = escape_markdown_inline(&msg.sender_name);
    let self_tag = if msg.is_self { "（我）" } else { "" };

    let _ = writeln!(out, "**[{time_part}] {sender}{self_tag}**");
    let _ = writeln!(out);
    render_message_content(out, &msg.content);
    let _ = writeln!(out);
}

fn render_message_content(out: &mut String, content: &ExportMessageContent) {
    match content {
        ExportMessageContent::Text { text } => write_escaped_multiline_text(out, text),
        ExportMessageContent::Image { md5, length, media, .. } => {
            render_media_line(out, "图片", media, true);
            write_optional_meta(out, md5.as_deref(), *length, None);
        }
        ExportMessageContent::Voice {
            length_ms,
            media,
            transcript,
            ..
        } => {
            render_voice_media(out, media, *length_ms);
            if let Some(trans) = transcript.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let _ = writeln!(out, "> 转文字：{}", escape_markdown_inline(trans));
            }
        }
        ExportMessageContent::Video {
            md5,
            length,
            play_length_sec,
            media,
            ..
        } => {
            render_media_line(out, "视频", media, false);
            write_optional_meta(out, md5.as_deref(), *length, *play_length_sec);
        }
        ExportMessageContent::File {
            file_name,
            size_bytes,
            ext,
            media,
            ..
        } => render_file_content(out, file_name, *size_bytes, ext.as_deref(), media.as_ref()),
        ExportMessageContent::Link {
            title,
            description,
            url,
            source_name,
            ..
        } => render_link_content(
            out,
            title,
            description.as_deref(),
            url.as_deref(),
            source_name.as_deref(),
        ),
        ExportMessageContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            ..
        } => render_quote_content(out, text, quoted_sender.as_deref(), quoted_content),
        ExportMessageContent::MergedForward {
            title,
            items,
            truncated_by_depth,
        } => render_merged_forward_content(out, title, items, *truncated_by_depth),
        ExportMessageContent::System { text } => {
            let _ = writeln!(out, "_[系统消息] {}_", escape_markdown_inline(text));
        }
        ExportMessageContent::Emoji {
            product_id,
            card,
            media,
            ..
        } => render_emoji_content(out, product_id.as_deref(), card, media),
        ExportMessageContent::RedPacket { card } => render_info_card(out, "红包", card),
        ExportMessageContent::Transfer { card } => render_info_card(out, "转账", card),
        ExportMessageContent::Call { card } => render_info_card(out, "通话", card),
        ExportMessageContent::Location { card } => render_info_card(out, "位置", card),
        ExportMessageContent::MiniProgram { card } => render_info_card(out, "小程序", card),
        ExportMessageContent::Unknown { raw_type, summary } => {
            let _ = writeln!(
                out,
                "[未知消息 type={raw_type}] {}",
                escape_markdown_inline(summary)
            );
        }
    }
}

fn render_file_content(
    out: &mut String,
    file_name: &str,
    size_bytes: Option<u64>,
    ext: Option<&str>,
    media: Option<&ExportMediaRef>,
) {
    let safe_name = escape_markdown_inline(file_name);
    let _ = write!(out, "- [文件] {safe_name}");
    if let Some(e) = ext.filter(|s| !s.trim().is_empty()) {
        let _ = write!(out, "（格式：{}）", escape_markdown_inline(e));
    }
    if let Some(sz) = size_bytes {
        let _ = write!(out, "（大小：{sz} 字节）");
    }
    let _ = writeln!(out);
    if let Some(m) = media {
        match m.status {
            ExportMediaStatus::Decoded => {
                if let Some(asset) = m.asset_path.as_deref() {
                    let rel = session_relative_asset_path(asset);
                    let _ = writeln!(out, "  - 离线附件：[{safe_name}]({rel})");
                }
            }
            ExportMediaStatus::Missing | ExportMediaStatus::Skipped => {
                if let Some(reason) = m.reason.as_deref().filter(|s| !s.trim().is_empty()) {
                    let _ = writeln!(out, "  - 附件状态：{}", escape_markdown_inline(reason));
                }
            }
            ExportMediaStatus::FallbackThumbnail => {}
        }
    }
}

fn render_quote_content(
    out: &mut String,
    text: &str,
    quoted_sender: Option<&str>,
    quoted_content: &str,
) {
    let sender_part = quoted_sender
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| "引用".to_owned(), |s| format!("引用 {}", escape_markdown_inline(s)));
    let _ = writeln!(
        out,
        "> {sender_part}：{}",
        escape_markdown_inline(quoted_content)
    );
    let _ = writeln!(out);
    write_escaped_multiline_text(out, text);
}

fn render_merged_forward_content(
    out: &mut String,
    title: &str,
    items: &[ExportForwardedItem],
    truncated_by_depth: bool,
) {
    let _ = writeln!(out, "**[合并转发] {}**", escape_markdown_inline(title));
    let _ = writeln!(out);
    for item in items {
        render_forwarded_item(out, item, 0);
    }
    if truncated_by_depth {
        let _ = writeln!(out, "- _（嵌套转发层级过深，已截断后续子项）_");
    }
}

fn render_emoji_content(
    out: &mut String,
    product_id: Option<&str>,
    card: &ExportInfoCard,
    media: &ExportMediaRef,
) {
    render_media_line(out, "表情", media, true);
    if !card.title.trim().is_empty() {
        let _ = writeln!(out, "  - 名称：{}", escape_markdown_inline(&card.title));
    }
    if let Some(pid) = product_id.filter(|s| !s.trim().is_empty()) {
        let _ = writeln!(out, "  - 表情包 ID：{}", escape_markdown_inline(pid));
    }
}

fn render_media_line(out: &mut String, label: &str, media: &ExportMediaRef, inline_image: bool) {
    match media.status {
        ExportMediaStatus::Decoded => {
            if let Some(asset) = media.asset_path.as_deref() {
                let rel = session_relative_asset_path(asset);
                if inline_image {
                    let _ = writeln!(out, "![{label}]({rel})");
                } else {
                    let _ = writeln!(out, "[{label}]({rel})");
                }
            } else {
                let _ = writeln!(out, "[{label}已导出]");
            }
        }
        ExportMediaStatus::FallbackThumbnail => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(String::new, escape_markdown_inline);
            if let Some(asset) = media.asset_path.as_deref() {
                let rel = session_relative_asset_path(asset);
                let _ = writeln!(out, "![{label}缩略图]({rel})");
                if !reason.is_empty() {
                    let _ = writeln!(out, "（{label}降级：{reason}）");
                }
            } else if reason.is_empty() {
                let _ = writeln!(out, "[{label}降级] 本地无法解码原图");
            } else {
                let _ = writeln!(out, "[{label}降级] {reason}");
            }
        }
        ExportMediaStatus::Missing => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(|| "本地文件缺失".to_owned(), escape_markdown_inline);
            let _ = writeln!(out, "[{label}缺失] {reason}");
        }
        ExportMediaStatus::Skipped => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(|| "已跳过".to_owned(), escape_markdown_inline);
            let _ = writeln!(out, "[{label}已跳过] {reason}");
        }
    }
}

fn render_voice_media(out: &mut String, media: &ExportMediaRef, length_ms: Option<u64>) {
    let dur_suffix = length_ms
        .map(|ms| {
            let whole = ms / 1000;
            let tenths = (ms % 1000) / 100;
            format!("（时长：{whole}.{tenths} 秒）")
        })
        .unwrap_or_default();
    match media.status {
        ExportMediaStatus::Decoded => {
            if let Some(asset) = media.asset_path.as_deref() {
                let rel = session_relative_asset_path(asset);
                let _ = writeln!(out, "[语音 WAV]({rel}){dur_suffix}");
            } else {
                let _ = writeln!(out, "[语音已导出]{dur_suffix}");
            }
        }
        ExportMediaStatus::FallbackThumbnail => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(|| "本地降级".to_owned(), escape_markdown_inline);
            let _ = writeln!(out, "[语音降级]{dur_suffix} {reason}");
        }
        ExportMediaStatus::Missing => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(|| "本地文件缺失".to_owned(), escape_markdown_inline);
            let _ = writeln!(out, "[语音缺失]{dur_suffix} {reason}");
        }
        ExportMediaStatus::Skipped => {
            let reason = media
                .reason
                .as_deref()
                .map_or_else(|| "已跳过".to_owned(), escape_markdown_inline);
            let _ = writeln!(out, "[语音已跳过]{dur_suffix} {reason}");
        }
    }
}

fn write_optional_meta(
    out: &mut String,
    md5: Option<&str>,
    length: Option<u64>,
    play_length_sec: Option<u64>,
) {
    let mut parts = Vec::new();
    if let Some(m) = md5.filter(|s| !s.trim().is_empty()) {
        parts.push(format!("MD5: `{}`", escape_code_span(m)));
    }
    if let Some(len) = length {
        parts.push(format!("大小: {len} 字节"));
    }
    if let Some(sec) = play_length_sec {
        parts.push(format!("时长: {sec} 秒"));
    }
    if !parts.is_empty() {
        let _ = writeln!(out, "- {}", parts.join(" · "));
    }
}

fn render_link_content(
    out: &mut String,
    title: &str,
    description: Option<&str>,
    url: Option<&str>,
    source_name: Option<&str>,
) {
    let clean_title = if title.trim().is_empty() {
        "链接分享"
    } else {
        title
    };
    let title_esc = escape_markdown_inline(clean_title);

    match url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_url) if is_safe_http_url(raw_url) => {
            let safe_url = sanitize_markdown_url(raw_url);
            let _ = writeln!(out, "- [链接] [{title_esc}]({safe_url})");
        }
        Some(raw_url) => {
            let _ = writeln!(
                out,
                "- [链接] {title_esc}（非 HTTP 链接已纯文本化：{}）",
                escape_markdown_inline(raw_url)
            );
        }
        None => {
            let _ = writeln!(out, "- [链接] {title_esc}");
        }
    }

    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "  - 摘要：{}", escape_markdown_inline(desc));
    }
    if let Some(src) = source_name.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "  - 来源：{}", escape_markdown_inline(src));
    }
}

fn render_forwarded_item(out: &mut String, item: &ExportForwardedItem, depth: usize) {
    let indent = "  ".repeat(depth);
    let sender = escape_markdown_inline(&item.sender_name);
    let ts = escape_markdown_inline(&item.timestamp_label);
    let summary = escape_markdown_inline(&item.summary);
    if ts.trim().is_empty() {
        let _ = writeln!(out, "{indent}- **{sender}**：{summary}");
    } else {
        let _ = writeln!(out, "{indent}- **{sender}**（{ts}）：{summary}");
    }
    if let Some(media) = item.media.as_ref() {
        let child_indent = "  ".repeat(depth.saturating_add(1));
        if let Some(asset_path) = media.asset_path.as_deref() {
            let rel = session_relative_asset_path(asset_path);
            let is_img = media
                .mime_type
                .as_deref()
                .is_some_and(|m| m.starts_with("image/"));
            if is_img {
                let _ = writeln!(out, "{child_indent}- ![子图片]({rel})");
            } else {
                let _ = writeln!(out, "{child_indent}- [子媒体附件]({rel})");
            }
            if media.status == ExportMediaStatus::FallbackThumbnail
                && let Some(reason) = media.reason.as_deref()
            {
                let _ = writeln!(
                    out,
                    "{child_indent}- 降级说明：{}",
                    escape_markdown_inline(reason)
                );
            }
        } else if let Some(reason) = media.reason.as_deref()
            && !reason.trim().is_empty()
            && media.status != ExportMediaStatus::Skipped
        {
            let _ = writeln!(
                out,
                "{child_indent}- [子媒体未导出] {}",
                escape_markdown_inline(reason)
            );
        }
    }
    for child in &item.children {
        render_forwarded_item(out, child, depth.saturating_add(1));
    }
}

fn render_info_card(out: &mut String, label: &str, card: &ExportInfoCard) {
    let _ = writeln!(out, "- [{label}] {}", escape_markdown_inline(&card.title));
    if let Some(sub) = card.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = writeln!(out, "  - 详情：{}", escape_markdown_inline(sub));
    }
    for (k, v) in &card.details {
        let _ = writeln!(
            out,
            "  - {}：{}",
            escape_markdown_inline(k),
            escape_markdown_inline(v)
        );
    }
}

fn session_relative_asset_path(asset_rel: &str) -> String {
    let trimmed = asset_rel.trim_start_matches('/');
    format!("../../{trimmed}")
}

fn write_escaped_multiline_text(out: &mut String, raw: &str) {
    let escaped = escape_markdown_multiline(raw);
    if escaped.is_empty() {
        let _ = writeln!(out, "_（空消息）_");
        return;
    }
    let lines: Vec<&str> = escaped.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if idx + 1 < lines.len() {
            let _ = writeln!(out, "{line}  ");
        } else {
            let _ = writeln!(out, "{line}");
        }
    }
}

fn escape_markdown_inline(raw: &str) -> String {
    escape_markdown_chars(raw, true)
}

fn escape_markdown_multiline(raw: &str) -> String {
    let escaped = escape_markdown_chars(raw, false);
    let mut lines = Vec::new();
    for line in escaped.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("- ")
            || trimmed.starts_with("+ ")
            || trimmed == "-"
            || trimmed == "+"
            || trimmed.starts_with("---")
            || trimmed.starts_with("===")
            || starts_with_ordered_list_marker(trimmed)
        {
            let leading_ws = line.len() - trimmed.len();
            let prefix = &line[..leading_ws];
            if let Some(first) = trimmed.chars().next() {
                let rest = &trimmed[first.len_utf8()..];
                lines.push(format!("{prefix}\\{first}{rest}"));
            } else {
                lines.push(line.to_owned());
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    lines.join("\n")
}

fn starts_with_ordered_list_marker(s: &str) -> bool {
    let mut digit_count = 0_usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            digit_count += 1;
        } else {
            return digit_count > 0 && (ch == '.' || ch == ')');
        }
    }
    false
}

fn escape_markdown_chars(raw: &str, single_line: bool) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push(if single_line { ' ' } else { '\n' });
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                out.push(if single_line { ' ' } else { '\n' });
            }
            '\t' => out.push(' '),
            c if c.is_control() => {}
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '|' | '#' | '~'
            | '!' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out
}

fn escape_code_span(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '`' { '\'' } else { c })
        .collect()
}

fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.chars().any(char::is_control)
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn sanitize_markdown_url(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        match ch {
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '"' => out.push_str("%22"),
            '\\' => out.push_str("%5C"),
            '`' => out.push_str("%60"),
            c if c.is_control() || c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExportMessageKind;

    #[test]
    fn forwarded_item_renders_relative_sub_media_and_fallback_note() {
        let mut out = String::new();
        let item = ExportForwardedItem {
            sender_name: "Alice".to_owned(),
            timestamp_label: "2025-11-28 12:00".to_owned(),
            data_type: 2,
            kind: ExportMessageKind::Image,
            summary: "[图片]".to_owned(),
            media_md5: None,
            thumb_md5: None,
            data_id: None,
            file_size: None,
            media_ext: None,
            media: Some(ExportMediaRef {
                status: ExportMediaStatus::Decoded,
                asset_path: Some("assets/01/sub.jpg".to_owned()),
                mime_type: Some("image/jpeg".to_owned()),
                reason: None,
                poster_path: None,
            }),
            children: Vec::new(),
        };
        render_forwarded_item(&mut out, &item, 0);
        assert!(out.contains("![子图片](../../assets/01/sub.jpg)"));
    }
}
