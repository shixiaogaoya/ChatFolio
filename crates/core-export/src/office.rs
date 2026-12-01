//! 离线办公导出引擎：统一实现 `CSV` / `XLSX` / `DOCX` / `TXT` 与离线联系人名录（`CSV` + `XLSX`）导出。

use core::fmt::Write as _;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use chatfolio_core_db::{CONTACT_FLAG_FOLDED, ContactInfo, SessionKind};

use crate::assets::{
    AccountMediaResolver, ExportAssetStore, validate_export_output_dir, write_bytes_atomic,
};
use crate::common::{
    ExportRunTotals, SessionCollectOptions, collect_protected_dirs,
    collect_session_messages_filtered, collect_target_sessions, emit_progress, is_cancelled,
    normalize_session_filter, sanitize_session_key, validate_accounts_and_range,
};
use crate::error::ExportError;
use crate::html::sanitize_account_key;
use crate::model::{
    ExportAccountSource, ExportForwardedItem, ExportInfoCard, ExportMediaRef, ExportMediaStatus,
    ExportMessageContent, ExportMessageRecord, ExportProgress, MediaExportOptions,
    OfficeExportFormat, OfficeExportReport, OfficeExportRequest, date_ymd_from_timestamp,
    format_timestamp_label,
};
use crate::ooxml_zip::{OoxmlZipBuilder, xml_escape_text};

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const MAX_XLSX_CELL_CHARS: usize = 32_767;
const MAX_XLSX_ROWS_PER_SHEET: usize = 1_000_000;

struct OfficeSessionOverview {
    account_id: String,
    account_name: String,
    session_id: String,
    session_title: String,
    is_group: bool,
    message_count: usize,
    rel_file: String,
}

struct XlsxSheetInput<'a> {
    title: &'a str,
    headers: &'a [&'a str],
    rows: &'a [Vec<String>],
    col_widths: &'a [u16],
}

/// 中和 OWASP `CSV` 公式注入风险：首字符为 `=`、`+`、`-`、`@`、`\t` 或 `\r` 时前置单引号。
#[must_use]
pub fn sanitize_csv_cell(raw: &str) -> String {
    let needs_prefix = raw
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r'));
    if needs_prefix {
        format!("'{raw}")
    } else {
        raw.to_owned()
    }
}

/// 执行统一离线办公导出（`csv` / `xlsx` / `docx` / `txt` / `contacts`）。
pub fn export_accounts_office(
    request: &OfficeExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<OfficeExportReport, ExportError> {
    validate_accounts_and_range(
        &request.accounts,
        request.start_timestamp,
        request.end_timestamp,
    )?;

    let protected_dirs = collect_protected_dirs(&request.accounts);
    validate_export_output_dir(&request.output_dir, &protected_dirs)?;

    if request.format == OfficeExportFormat::Contacts {
        return export_contacts_office(request, cancel, on_progress);
    }

    export_messages_office(request, cancel, on_progress)
}

#[allow(clippy::too_many_lines)]
fn export_messages_office(
    request: &OfficeExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<OfficeExportReport, ExportError> {
    let output_dir = request.output_dir.clone();
    let index_path = output_dir.join(index_filename_for(request.format));
    let mut store = ExportAssetStore::with_limits(
        &output_dir,
        request.media.max_single_file_bytes,
        request.media.max_total_media_bytes,
    );
    let mut totals = ExportRunTotals::new();
    let mut files_written = 0_usize;

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(build_office_report(
            request.format,
            &output_dir,
            &index_path,
            0,
            files_written,
            totals,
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
    let collect_opts = SessionCollectOptions {
        start_timestamp: request.start_timestamp,
        end_timestamp: request.end_timestamp,
        since_timestamp: None,
        watermark: None,
        media: request.media,
    };

    let mut used_account_keys = HashSet::new();
    let mut overviews = Vec::new();
    let ext = file_ext_for(request.format);

    for account in &request.accounts {
        if is_cancelled(cancel) {
            emit_progress(on_progress, "cancelled", &account.account_id, None, &totals, &store);
            return Ok(build_office_report(
                request.format,
                &output_dir,
                &index_path,
                0,
                files_written,
                totals,
                &store,
                true,
            ));
        }

        let account_key = sanitize_account_key(&account.account_id, &mut used_account_keys);
        let mut used_session_keys = HashSet::new();
        let mut resolver = AccountMediaResolver::new(account);
        let sessions = collect_target_sessions(account, session_filter.as_ref())?;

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
                return Ok(build_office_report(
                    request.format,
                    &output_dir,
                    &index_path,
                    0,
                    files_written,
                    totals,
                    &store,
                    true,
                ));
            }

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
                return Ok(build_office_report(
                    request.format,
                    &output_dir,
                    &index_path,
                    0,
                    files_written,
                    totals,
                    &store,
                    true,
                ));
            };
            if collected.messages.is_empty() && request.start_timestamp.or(request.end_timestamp).is_some()
            {
                continue;
            }

            let session_key = sanitize_session_key(&session.session_id, &mut used_session_keys);
            let rel_file = format!("accounts/{account_key}/{session_key}.{ext}");
            let abs_file = output_dir.join(&rel_file);
            write_session_office_file(
                request.format,
                &abs_file,
                account,
                &session.title,
                &session.session_id,
                session.is_group,
                &collected.messages,
            )?;

            files_written += 1;
            totals.session_count += 1;
            totals.chunk_count += 1;
            totals.total_messages += collected.messages.len();
            overviews.push(OfficeSessionOverview {
                account_id: account.account_id.clone(),
                account_name: account.display_name.clone(),
                session_id: session.session_id,
                session_title: session.title.clone(),
                is_group: session.is_group,
                message_count: collected.messages.len(),
                rel_file,
            });
            emit_progress(
                on_progress,
                "exporting_sessions",
                &account.account_id,
                Some(session.title),
                &totals,
                &store,
            );
        }

        totals.account_count += 1;
        totals.merge_resolver(resolver);
    }

    write_office_index_file(
        request.format,
        &index_path,
        &overviews,
        &totals,
        request.media,
    )?;
    files_written += 1;

    emit_progress(on_progress, "completed", "", None, &totals, &store);
    Ok(build_office_report(
        request.format,
        &output_dir,
        &index_path,
        0,
        files_written,
        totals,
        &store,
        false,
    ))
}

fn export_contacts_office(
    request: &OfficeExportRequest,
    cancel: Option<&AtomicBool>,
    on_progress: Option<&dyn Fn(&ExportProgress)>,
) -> Result<OfficeExportReport, ExportError> {
    let output_dir = request.output_dir.clone();
    let root_xlsx = output_dir.join("contacts.xlsx");
    let root_csv = output_dir.join("contacts.csv");
    let store = ExportAssetStore::with_limits(&output_dir, None, None);
    let mut totals = ExportRunTotals::new();
    let mut files_written = 0_usize;

    if is_cancelled(cancel) {
        emit_progress(on_progress, "cancelled", "", None, &totals, &store);
        return Ok(build_office_report(
            OfficeExportFormat::Contacts,
            &output_dir,
            &root_xlsx,
            0,
            files_written,
            totals,
            &store,
            true,
        ));
    }

    let headers: &[&str] = &[
        "账号ID",
        "账号名称",
        "微信ID",
        "显示名称",
        "备注",
        "昵称",
        "微信号",
        "类型",
        "是否折叠群",
        "有头像",
        "有会话",
        "最近消息时间",
    ];
    let col_widths: &[u16] = &[20, 18, 26, 22, 18, 20, 18, 14, 12, 10, 10, 22];

    let mut used_account_keys = HashSet::new();
    let mut all_rows: Vec<Vec<String>> = Vec::new();

    for account in &request.accounts {
        if is_cancelled(cancel) {
            emit_progress(on_progress, "cancelled", &account.account_id, None, &totals, &store);
            return Ok(build_office_report(
                OfficeExportFormat::Contacts,
                &output_dir,
                &root_xlsx,
                all_rows.len(),
                files_written,
                totals,
                &store,
                true,
            ));
        }

        let sessions = account.db.list_sessions()?;
        let session_map: HashMap<String, (i64, SessionKind)> = sessions
            .into_iter()
            .map(|s| (s.session_id, (s.last_timestamp, s.session_kind)))
            .collect();
        let contacts = account.db.list_contacts();
        let mut account_rows = Vec::with_capacity(contacts.len());

        for contact in &contacts {
            let row = build_contact_row(account, contact, &session_map);
            account_rows.push(row);
        }

        let account_key = sanitize_account_key(&account.account_id, &mut used_account_keys);
        let acc_dir = output_dir.join("accounts").join(&account_key);
        write_csv_table_atomic(&acc_dir.join("contacts.csv"), headers, &account_rows)?;
        let xlsx_bytes = build_xlsx_workbook_bytes(&[XlsxSheetInput {
            title: "联系人名录",
            headers,
            rows: &account_rows,
            col_widths,
        }])?;
        write_bytes_atomic(&acc_dir.join("contacts.xlsx"), &xlsx_bytes)?;
        files_written += 2;
        totals.account_count += 1;
        totals.chunk_count += 2;
        all_rows.extend(account_rows);
    }

    write_csv_table_atomic(&root_csv, headers, &all_rows)?;
    let merged_xlsx = build_xlsx_workbook_bytes(&[XlsxSheetInput {
        title: "联系人名录总表",
        headers,
        rows: &all_rows,
        col_widths,
    }])?;
    write_bytes_atomic(&root_xlsx, &merged_xlsx)?;
    files_written += 2;

    emit_progress(on_progress, "completed", "", None, &totals, &store);
    Ok(build_office_report(
        OfficeExportFormat::Contacts,
        &output_dir,
        &root_xlsx,
        all_rows.len(),
        files_written,
        totals,
        &store,
        false,
    ))
}

fn build_contact_row(
    account: &ExportAccountSource,
    contact: &ContactInfo,
    session_map: &HashMap<String, (i64, SessionKind)>,
) -> Vec<String> {
    let is_folded = (contact.flag & CONTACT_FLAG_FOLDED) != 0;
    let session_entry = session_map.get(&contact.username);
    let kind_label = match session_entry.map(|(_, kind)| *kind) {
        Some(SessionKind::FoldedGroup) => "折叠群聊",
        Some(SessionKind::Group) => "群聊",
        Some(SessionKind::ServiceAccount) => "服务号",
        Some(SessionKind::SubscriptionAccount) => "订阅号",
        Some(SessionKind::System) => "系统会话",
        Some(SessionKind::Normal) | None => {
            if contact.username.ends_with("@chatroom") {
                "群聊"
            } else if contact.username.starts_with("gh_") {
                "公众号/服务号"
            } else {
                "个人联系人"
            }
        }
    };
    let last_time = session_entry
        .and_then(|(ts, _)| (*ts > 0).then(|| format_timestamp_label(*ts)))
        .unwrap_or_default();

    vec![
        account.account_id.clone(),
        account.display_name.clone(),
        contact.username.clone(),
        contact.display_name().to_owned(),
        contact.remark.clone().unwrap_or_default(),
        contact.nick_name.clone().unwrap_or_default(),
        contact.alias.clone().unwrap_or_default(),
        kind_label.to_owned(),
        if is_folded { "是" } else { "否" }.to_owned(),
        if contact.head_img_md5.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            "是"
        } else {
            "否"
        }
        .to_owned(),
        if session_entry.is_some() { "是" } else { "否" }.to_owned(),
        last_time,
    ]
}

fn write_session_office_file(
    format: OfficeExportFormat,
    dest_path: &Path,
    account: &ExportAccountSource,
    session_title: &str,
    session_id: &str,
    is_group: bool,
    messages: &[ExportMessageRecord],
) -> Result<(), ExportError> {
    match format {
        OfficeExportFormat::Csv => {
            let headers = ["时间 (UTC+8)", "发送者", "是否本人", "消息类型", "内容摘要", "媒体路径"];
            let rows = messages_to_table_rows(messages);
            write_csv_table_atomic(dest_path, &headers, &rows)
        }
        OfficeExportFormat::Xlsx => {
            let headers = ["时间 (UTC+8)", "发送者", "是否本人", "消息类型", "内容摘要", "媒体路径"];
            let col_widths = [22, 20, 10, 14, 68, 34];
            let rows = messages_to_table_rows(messages);
            let bytes = build_xlsx_workbook_bytes(&[XlsxSheetInput {
                title: session_title,
                headers: &headers,
                rows: &rows,
                col_widths: &col_widths,
            }])?;
            write_bytes_atomic(dest_path, &bytes)
        }
        OfficeExportFormat::Docx => {
            let bytes = build_session_docx_bytes(
                &account.display_name,
                &account.account_id,
                session_title,
                session_id,
                is_group,
                messages,
            )?;
            write_bytes_atomic(dest_path, &bytes)
        }
        OfficeExportFormat::Txt => {
            let txt = build_session_txt_string(
                &account.display_name,
                &account.account_id,
                session_title,
                session_id,
                is_group,
                messages,
            );
            write_bytes_atomic(dest_path, txt.as_bytes())
        }
        OfficeExportFormat::Contacts => Ok(()),
    }
}

fn write_office_index_file(
    format: OfficeExportFormat,
    index_path: &Path,
    overviews: &[OfficeSessionOverview],
    totals: &ExportRunTotals,
    media: MediaExportOptions,
) -> Result<(), ExportError> {
    match format {
        OfficeExportFormat::Csv => {
            let headers = ["账号ID", "账号名称", "会话ID", "会话名称", "会话类型", "消息数", "相对文件"];
            let rows = overviews_to_rows(overviews);
            write_csv_table_atomic(index_path, &headers, &rows)
        }
        OfficeExportFormat::Xlsx => {
            let headers = ["账号ID", "账号名称", "会话ID", "会话名称", "会话类型", "消息数", "相对文件"];
            let col_widths = [20, 20, 28, 26, 12, 12, 42];
            let rows = overviews_to_rows(overviews);
            let bytes = build_xlsx_workbook_bytes(&[XlsxSheetInput {
                title: "导出会话总览",
                headers: &headers,
                rows: &rows,
                col_widths: &col_widths,
            }])?;
            write_bytes_atomic(index_path, &bytes)
        }
        OfficeExportFormat::Docx | OfficeExportFormat::Txt => {
            let readme = build_readme_txt(format, overviews, totals, media);
            write_bytes_atomic(index_path, readme.as_bytes())
        }
        OfficeExportFormat::Contacts => Ok(()),
    }
}

fn overviews_to_rows(overviews: &[OfficeSessionOverview]) -> Vec<Vec<String>> {
    overviews
        .iter()
        .map(|o| {
            vec![
                o.account_id.clone(),
                o.account_name.clone(),
                o.session_id.clone(),
                o.session_title.clone(),
                if o.is_group { "群聊" } else { "单聊" }.to_owned(),
                o.message_count.to_string(),
                o.rel_file.clone(),
            ]
        })
        .collect()
}

fn messages_to_table_rows(messages: &[ExportMessageRecord]) -> Vec<Vec<String>> {
    messages
        .iter()
        .map(|msg| {
            let (kind_label, summary, media_ref) = format_message_summary(&msg.content);
            vec![
                msg.time_label.clone(),
                msg.sender_name.clone(),
                if msg.is_self { "是" } else { "否" }.to_owned(),
                kind_label.to_owned(),
                summary,
                media_ref,
            ]
        })
        .collect()
}

fn write_csv_table_atomic(
    path: &Path,
    headers: &[&str],
    rows: &[Vec<String>],
) -> Result<(), ExportError> {
    let mut csv_bytes = Vec::with_capacity(UTF8_BOM.len() + rows.len().saturating_mul(128) + 256);
    csv_bytes.extend_from_slice(UTF8_BOM);

    let header_cells: Vec<String> = headers.iter().map(|h| encode_csv_field(h)).collect();
    csv_bytes.extend_from_slice(header_cells.join(",").as_bytes());
    csv_bytes.extend_from_slice(b"\r\n");

    for row in rows {
        let encoded: Vec<String> = row.iter().map(|cell| encode_csv_field(cell)).collect();
        csv_bytes.extend_from_slice(encoded.join(",").as_bytes());
        csv_bytes.extend_from_slice(b"\r\n");
    }

    write_bytes_atomic(path, &csv_bytes)
}

fn encode_csv_field(raw: &str) -> String {
    let safe = sanitize_csv_cell(raw);
    if safe.contains([',', '"', '\n', '\r']) {
        let escaped = safe.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        safe
    }
}

struct ExpandedXlsxSheet<'a> {
    name: String,
    headers: &'a [&'a str],
    rows: &'a [Vec<String>],
    col_widths: &'a [u16],
}

fn build_xlsx_workbook_bytes(sheets: &[XlsxSheetInput<'_>]) -> Result<Vec<u8>, ExportError> {
    let mut expanded_sheets: Vec<ExpandedXlsxSheet<'_>> = Vec::new();
    let mut used_names = HashSet::new();

    for sheet in sheets {
        if sheet.rows.is_empty() {
            let name = sanitize_sheet_name(sheet.title, &mut used_names);
            expanded_sheets.push(ExpandedXlsxSheet {
                name,
                headers: sheet.headers,
                rows: sheet.rows,
                col_widths: sheet.col_widths,
            });
            continue;
        }
        let chunks = sheet.rows.chunks(MAX_XLSX_ROWS_PER_SHEET);
        let total_parts = sheet.rows.len().div_ceil(MAX_XLSX_ROWS_PER_SHEET);
        for (part_idx, chunk) in chunks.enumerate() {
            let raw_title = if total_parts > 1 {
                format!("{}_{}", sheet.title, part_idx + 1)
            } else {
                sheet.title.to_owned()
            };
            let name = sanitize_sheet_name(&raw_title, &mut used_names);
            expanded_sheets.push(ExpandedXlsxSheet {
                name,
                headers: sheet.headers,
                rows: chunk,
                col_widths: sheet.col_widths,
            });
        }
    }

    let mut zip = OoxmlZipBuilder::new();
    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
           <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
           <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n\
           <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\n\
           <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\n",
    );
    let mut wb_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );
    let mut workbook_xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\n\
           <sheets>\n",
    );

    for (idx, item) in expanded_sheets.iter().enumerate() {
        let sheet_num = idx + 1;
        let _ = writeln!(
            content_types,
            "  <Override PartName=\"/xl/worksheets/sheet{sheet_num}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
        let _ = writeln!(
            wb_rels,
            "  <Relationship Id=\"rId{sheet_num}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{sheet_num}.xml\"/>"
        );
        let _ = writeln!(
            workbook_xml,
            "    <sheet name=\"{}\" sheetId=\"{sheet_num}\" r:id=\"rId{sheet_num}\"/>",
            xml_escape_text(&item.name)
        );
        let sheet_xml = build_xlsx_sheet_xml(item.headers, item.rows, item.col_widths);
        zip.add_file(
            &format!("xl/worksheets/sheet{sheet_num}.xml"),
            sheet_xml.as_bytes(),
        )?;
    }

    let styles_rid = expanded_sheets.len() + 1;
    let _ = writeln!(
        wb_rels,
        "  <Relationship Id=\"rId{styles_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    );
    wb_rels.push_str("</Relationships>\n");
    content_types.push_str("</Types>\n");
    workbook_xml.push_str("  </sheets>\n</workbook>\n");

    zip.add_file("[Content_Types].xml", content_types.as_bytes())?;
    zip.add_file("_rels/.rels", XLSX_ROOT_RELS.as_bytes())?;
    zip.add_file("xl/_rels/workbook.xml.rels", wb_rels.as_bytes())?;
    zip.add_file("xl/workbook.xml", workbook_xml.as_bytes())?;
    zip.add_file("xl/styles.xml", XLSX_STYLES_XML.as_bytes())?;
    zip.finish()
}

fn build_xlsx_sheet_xml(headers: &[&str], rows: &[Vec<String>], widths: &[u16]) -> String {
    let mut xml = String::with_capacity(rows.len().saturating_mul(180) + 1024);
    xml.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n",
    );
    if !widths.is_empty() {
        xml.push_str("  <cols>\n");
        for (i, w) in widths.iter().enumerate() {
            let col_idx = i + 1;
            let _ = writeln!(
                xml,
                "    <col min=\"{col_idx}\" max=\"{col_idx}\" width=\"{w}\" customWidth=\"1\"/>"
            );
        }
        xml.push_str("  </cols>\n");
    }
    xml.push_str("  <sheetData>\n");
    write_xlsx_row(&mut xml, 1, headers.iter().copied(), true);
    for (idx, row) in rows.iter().enumerate() {
        write_xlsx_row(&mut xml, idx + 2, row.iter().map(String::as_str), false);
    }
    xml.push_str("  </sheetData>\n</worksheet>\n");
    xml
}

fn write_xlsx_row<'a>(
    xml: &mut String,
    row_num: usize,
    cells: impl Iterator<Item = &'a str>,
    is_header: bool,
) {
    let style_attr = if is_header { " s=\"1\"" } else { "" };
    let _ = writeln!(xml, "    <row r=\"{row_num}\">");
    for (col_idx, raw_val) in cells.enumerate() {
        let col_ref = xlsx_col_letters(col_idx);
        let safe_val = truncate_xlsx_chars(raw_val);
        let escaped = xml_escape_text(&safe_val);
        let _ = writeln!(
            xml,
            "      <c r=\"{col_ref}{row_num}\" t=\"inlineStr\"{style_attr}><is><t xml:space=\"preserve\">{escaped}</t></is></c>"
        );
    }
    xml.push_str("    </row>\n");
}

fn xlsx_col_letters(mut idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = u8::try_from(idx % 26).unwrap_or(0);
        chars.push((b'A' + rem) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn truncate_xlsx_chars(raw: &str) -> String {
    if raw.chars().count() <= MAX_XLSX_CELL_CHARS {
        return raw.to_owned();
    }
    let prefix: String = raw.chars().take(MAX_XLSX_CELL_CHARS - 3).collect();
    format!("{prefix}...")
}

fn sanitize_sheet_name(raw: &str, used: &mut HashSet<String>) -> String {
    let filtered: String = raw
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\' | '\''))
        .filter(|c| !c.is_control())
        .take(26)
        .collect();
    let clean = if filtered.trim().is_empty() {
        "Sheet".to_owned()
    } else {
        filtered.trim().to_owned()
    };
    if used.insert(clean.to_ascii_lowercase()) {
        return clean;
    }
    let mut suffix = 2_usize;
    loop {
        let cand = format!("{}_{}", clean.chars().take(22).collect::<String>(), suffix);
        if used.insert(cand.to_ascii_lowercase()) {
            return cand;
        }
        suffix += 1;
    }
}

fn build_session_docx_bytes(
    account_name: &str,
    account_id: &str,
    session_title: &str,
    session_id: &str,
    is_group: bool,
    messages: &[ExportMessageRecord],
) -> Result<Vec<u8>, ExportError> {
    let mut doc = String::with_capacity(messages.len().saturating_mul(240) + 1024);
    doc.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n\
           <w:body>\n",
    );
    write_docx_heading(&mut doc, "Heading1", session_title);
    let kind_label = if is_group { "群聊" } else { "单聊" };
    write_docx_plain_para(
        &mut doc,
        &format!(
            "所属账号：{account_name} ({account_id}) · 会话：{session_id}（{kind_label}）· 导出消息数：{}",
            messages.len()
        ),
    );

    let mut by_date: BTreeMap<String, Vec<&ExportMessageRecord>> = BTreeMap::new();
    for msg in messages {
        by_date
            .entry(date_ymd_from_timestamp(msg.timestamp))
            .or_default()
            .push(msg);
    }

    for (day, day_msgs) in by_date {
        write_docx_heading(&mut doc, "Heading2", &day);
        for msg in day_msgs {
            let (kind_label, summary, media_ref) = format_message_summary(&msg.content);
            let time_part = msg
                .time_label
                .split_once(' ')
                .map_or(msg.time_label.as_str(), |(_, hms)| hms);
            let self_tag = if msg.is_self { "（我）" } else { "" };
            let header = format!("[{time_part}] {}{self_tag} · {kind_label}", msg.sender_name);
            write_docx_bold_para(&mut doc, &header);

            let body = if media_ref.is_empty() {
                summary
            } else {
                format!("{summary}\n[媒体] {media_ref}")
            };
            write_docx_multiline_para(&mut doc, &body);
        }
    }

    doc.push_str("    <w:sectPr/>\n  </w:body>\n</w:document>\n");

    let mut zip = OoxmlZipBuilder::new();
    zip.add_file("[Content_Types].xml", DOCX_CONTENT_TYPES.as_bytes())?;
    zip.add_file("_rels/.rels", DOCX_ROOT_RELS.as_bytes())?;
    zip.add_file("word/_rels/document.xml.rels", DOCX_DOC_RELS.as_bytes())?;
    zip.add_file("word/styles.xml", DOCX_STYLES_XML.as_bytes())?;
    zip.add_file("word/document.xml", doc.as_bytes())?;
    zip.finish()
}

fn write_docx_heading(doc: &mut String, style_id: &str, text: &str) {
    let escaped = xml_escape_text(text);
    let _ = writeln!(
        doc,
        "    <w:p><w:pPr><w:pStyle w:val=\"{style_id}\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{escaped}</w:t></w:r></w:p>"
    );
}

fn write_docx_plain_para(doc: &mut String, text: &str) {
    let escaped = xml_escape_text(text);
    let _ = writeln!(
        doc,
        "    <w:p><w:r><w:t xml:space=\"preserve\">{escaped}</w:t></w:r></w:p>"
    );
}

fn write_docx_bold_para(doc: &mut String, text: &str) {
    let escaped = xml_escape_text(text);
    let _ = writeln!(
        doc,
        "    <w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\">{escaped}</w:t></w:r></w:p>"
    );
}

fn write_docx_multiline_para(doc: &mut String, text: &str) {
    doc.push_str("    <w:p>");
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            doc.push_str("<w:r><w:br/></w:r>");
        }
        let escaped = xml_escape_text(line.trim_end_matches('\r'));
        let _ = write!(
            doc,
            "<w:r><w:t xml:space=\"preserve\">{escaped}</w:t></w:r>"
        );
    }
    doc.push_str("</w:p>\n");
}

fn build_session_txt_string(
    account_name: &str,
    account_id: &str,
    session_title: &str,
    session_id: &str,
    is_group: bool,
    messages: &[ExportMessageRecord],
) -> String {
    let mut out = String::with_capacity(messages.len().saturating_mul(160) + 512);
    let kind_label = if is_group { "群聊" } else { "单聊" };
    let _ = writeln!(out, "会话：{session_title}（{kind_label}）");
    let _ = writeln!(out, "账号：{account_name} ({account_id})");
    let _ = writeln!(out, "会话ID：{session_id}");
    let _ = writeln!(out, "消息数：{}", messages.len());
    let _ = writeln!(out);

    let mut by_date: BTreeMap<String, Vec<&ExportMessageRecord>> = BTreeMap::new();
    for msg in messages {
        by_date
            .entry(date_ymd_from_timestamp(msg.timestamp))
            .or_default()
            .push(msg);
    }

    for (day, day_msgs) in by_date {
        let _ = writeln!(out, "=== {day} ===");
        let _ = writeln!(out);
        for msg in day_msgs {
            let (kind_label, summary, media_ref) = format_message_summary(&msg.content);
            let time_part = msg
                .time_label
                .split_once(' ')
                .map_or(msg.time_label.as_str(), |(_, hms)| hms);
            let self_tag = if msg.is_self { "（我）" } else { "" };
            let _ = writeln!(out, "[{time_part}] {}{self_tag} [{kind_label}]", msg.sender_name);
            let _ = writeln!(out, "{summary}");
            if !media_ref.is_empty() {
                let _ = writeln!(out, "媒体引用：{media_ref}");
            }
            let _ = writeln!(out);
        }
    }
    out
}

fn build_readme_txt(
    format: OfficeExportFormat,
    overviews: &[OfficeSessionOverview],
    totals: &ExportRunTotals,
    media: MediaExportOptions,
) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(out, "ChatFolio 离线导出归档索引（{}）", format.as_str().to_uppercase());
    let _ = writeln!(out, "导出账号数：{}", totals.account_count);
    let _ = writeln!(out, "导出会话数：{}", totals.session_count);
    let _ = writeln!(out, "导出消息总数：{}", totals.total_messages);
    let _ = writeln!(out, "媒体纯文本开关：{}", if media.is_text_only() { "纯文本模式" } else { "包含允许的离线媒体" });
    let _ = writeln!(out);
    let _ = writeln!(out, "会话文件清单：");
    for ov in overviews {
        let kind = if ov.is_group { "群聊" } else { "单聊" };
        let _ = writeln!(
            out,
            "- [{}] {} ({}) · {} 条 -> {}",
            ov.account_id, ov.session_title, kind, ov.message_count, ov.rel_file
        );
    }
    out
}

fn format_message_summary(content: &ExportMessageContent) -> (&'static str, String, String) {
    match content {
        ExportMessageContent::Text { text } => ("文本", text.clone(), String::new()),
        ExportMessageContent::Image { md5, media, .. } => (
            "图片",
            format_media_text("图片", media, md5.as_deref()),
            media_rel_path(media),
        ),
        ExportMessageContent::Voice {
            length_ms,
            media,
            transcript,
            ..
        } => {
            let dur = length_ms
                .map(|ms| {
                    let whole = ms / 1000;
                    let tenths = (ms % 1000) / 100;
                    format!("（{whole}.{tenths} 秒）")
                })
                .unwrap_or_default();
            let base = format_media_text(&format!("语音{dur}"), media, None);
            let text = match transcript.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(t) => format!("{base}\n转文字：{t}"),
                None => base,
            };
            ("语音", text, media_rel_path(media))
        }
        ExportMessageContent::Video {
            play_length_sec,
            media,
            ..
        } => {
            let dur = play_length_sec
                .map(|s| format!("（{s} 秒）"))
                .unwrap_or_default();
            ("视频", format_media_text(&format!("视频{dur}"), media, None), media_rel_path(media))
        }
        ExportMessageContent::File {
            file_name,
            size_bytes,
            media,
            ..
        } => {
            let size_part = size_bytes
                .map(|sz| format!("（{sz} 字节）"))
                .unwrap_or_default();
            let rel = media.as_ref().map_or_else(String::new, media_rel_path);
            ("文件", format!("[文件] {file_name}{size_part}"), rel)
        }
        ExportMessageContent::Link {
            title,
            description,
            url,
            source_name,
            ..
        } => (
            "链接",
            format_link_text(title, description.as_deref(), url.as_deref(), source_name.as_deref()),
            String::new(),
        ),
        ExportMessageContent::Quote {
            text,
            quoted_sender,
            quoted_content,
            ..
        } => {
            let prefix = quoted_sender
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| "引用".to_owned(), |s| format!("引用 {s}"));
            ("引用", format!("[{prefix}] {quoted_content}\n回复：{text}"), String::new())
        }
        ExportMessageContent::MergedForward {
            title,
            items,
            truncated_by_depth,
        } => (
            "合并转发",
            format_merged_forward_text(title, items, *truncated_by_depth),
            String::new(),
        ),
        ExportMessageContent::System { text } => ("系统消息", text.clone(), String::new()),
        ExportMessageContent::Emoji { card, media, .. } => {
            let title_part = if card.title.trim().is_empty() {
                "表情".to_owned()
            } else {
                format!("表情：{}", card.title.trim())
            };
            ("表情", format_media_text(&title_part, media, None), media_rel_path(media))
        }
        ExportMessageContent::RedPacket { card } => ("红包", format_card_text("红包", card), String::new()),
        ExportMessageContent::Transfer { card } => ("转账", format_card_text("转账", card), String::new()),
        ExportMessageContent::Call { card } => ("通话", format_card_text("通话", card), String::new()),
        ExportMessageContent::Location { card } => ("位置", format_card_text("位置", card), String::new()),
        ExportMessageContent::MiniProgram { card } => ("小程序", format_card_text("小程序", card), String::new()),
        ExportMessageContent::Unknown { raw_type, summary } => {
            ("未知类型", format!("[type={raw_type}] {summary}"), String::new())
        }
    }
}

fn format_link_text(
    title: &str,
    description: Option<&str>,
    url: Option<&str>,
    source_name: Option<&str>,
) -> String {
    let mut lines = vec![format!("[链接] {title}")];
    if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("摘要：{desc}"));
    }
    if let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = u.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            lines.push(format!("URL：{u}"));
        }
    }
    if let Some(src) = source_name.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("来源：{src}"));
    }
    lines.join("\n")
}

fn format_merged_forward_text(
    title: &str,
    items: &[ExportForwardedItem],
    truncated_by_depth: bool,
) -> String {
    let mut lines = vec![format!("[合并转发] {title}")];
    for item in items {
        append_forwarded_lines(&mut lines, item, 1);
    }
    if truncated_by_depth {
        lines.push("  （嵌套转发层级过深，已截断）".to_owned());
    }
    lines.join("\n")
}

fn format_media_text(label: &str, media: &ExportMediaRef, md5: Option<&str>) -> String {
    let status = match media.status {
        ExportMediaStatus::Decoded => "已导出".to_owned(),
        ExportMediaStatus::FallbackThumbnail => media
            .reason
            .as_deref()
            .map_or_else(|| "缩略图降级".to_owned(), |r| format!("缩略图降级：{r}")),
        ExportMediaStatus::Missing => media
            .reason
            .as_deref()
            .map_or_else(|| "本地缺失".to_owned(), |r| format!("本地缺失：{r}")),
        ExportMediaStatus::Skipped => media
            .reason
            .as_deref()
            .map_or_else(|| "已跳过".to_owned(), |r| format!("已跳过：{r}")),
    };
    let md5_part = md5
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(" · MD5:{s}"))
        .unwrap_or_default();
    format!("[{label}]（{status}{md5_part}）")
}

fn media_rel_path(media: &ExportMediaRef) -> String {
    media
        .asset_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(String::new, |p| {
            format!("../../{}", p.trim_start_matches('/'))
        })
}

fn format_card_text(label: &str, card: &ExportInfoCard) -> String {
    let mut parts = vec![format!("[{label}] {}", card.title)];
    if let Some(sub) = card.subtitle.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(sub.to_owned());
    }
    for (k, v) in &card.details {
        parts.push(format!("{k}: {v}"));
    }
    parts.join(" · ")
}

fn append_forwarded_lines(lines: &mut Vec<String>, item: &ExportForwardedItem, depth: usize) {
    let indent = "  ".repeat(depth);
    let trimmed_time = item.timestamp_label.trim();
    let time_part = if trimmed_time.is_empty() {
        "未知时间"
    } else {
        trimmed_time
    };
    lines.push(format!(
        "{indent}- [{time_part}] {}：{}",
        item.sender_name, item.summary
    ));
    for child in &item.children {
        append_forwarded_lines(lines, child, depth + 1);
    }
}

const fn index_filename_for(format: OfficeExportFormat) -> &'static str {
    match format {
        OfficeExportFormat::Csv => "index.csv",
        OfficeExportFormat::Xlsx => "index.xlsx",
        OfficeExportFormat::Docx | OfficeExportFormat::Txt => "README.txt",
        OfficeExportFormat::Contacts => "contacts.xlsx",
    }
}

const fn file_ext_for(format: OfficeExportFormat) -> &'static str {
    match format {
        OfficeExportFormat::Csv => "csv",
        OfficeExportFormat::Xlsx | OfficeExportFormat::Contacts => "xlsx",
        OfficeExportFormat::Docx => "docx",
        OfficeExportFormat::Txt => "txt",
    }
}

#[allow(clippy::too_many_arguments)]
fn build_office_report(
    format: OfficeExportFormat,
    output_dir: &Path,
    index_path: &Path,
    contact_count: usize,
    files_written: usize,
    totals: ExportRunTotals,
    store: &ExportAssetStore,
    cancelled: bool,
) -> OfficeExportReport {
    OfficeExportReport {
        format,
        output_dir: output_dir.to_path_buf(),
        index_path: index_path.to_path_buf(),
        account_count: totals.account_count,
        session_count: totals.session_count,
        contact_count,
        total_messages: totals.total_messages,
        files_written,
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

const XLSX_ROOT_RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
  <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\n\
</Relationships>\n";

const XLSX_STYLES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n\
  <fonts count=\"2\">\n\
    <font><sz val=\"11\"/><name val=\"Calibri\"/></font>\n\
    <font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font>\n\
  </fonts>\n\
  <fills count=\"3\">\n\
    <fill><patternFill patternType=\"none\"/></fill>\n\
    <fill><patternFill patternType=\"gray125\"/></fill>\n\
    <fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFF1F5F9\"/></patternFill></fill>\n\
  </fills>\n\
  <borders count=\"1\">\n\
    <border><left/><right/><top/><bottom/><diagonal/></border>\n\
  </borders>\n\
  <cellStyleXfs count=\"1\">\n\
    <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/>\n\
  </cellStyleXfs>\n\
  <cellXfs count=\"2\">\n\
    <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\n\
    <xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"0\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\"/>\n\
  </cellXfs>\n\
</styleSheet>\n";

const DOCX_CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
  <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
  <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n\
  <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n\
  <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\n\
</Types>\n";

const DOCX_ROOT_RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
  <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\n\
</Relationships>\n";

const DOCX_DOC_RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
  <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\n\
</Relationships>\n";

const DOCX_STYLES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n\
  <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\n\
    <w:name w:val=\"Normal\"/>\n\
    <w:rPr><w:sz w:val=\"21\"/></w:rPr>\n\
  </w:style>\n\
  <w:style w:type=\"paragraph\" w:styleId=\"Heading1\">\n\
    <w:name w:val=\"heading 1\"/>\n\
    <w:basedOn w:val=\"Normal\"/>\n\
    <w:pPr><w:spacing w:before=\"200\" w:after=\"120\"/></w:pPr>\n\
    <w:rPr><w:b/><w:sz w:val=\"32\"/></w:rPr>\n\
  </w:style>\n\
  <w:style w:type=\"paragraph\" w:styleId=\"Heading2\">\n\
    <w:name w:val=\"heading 2\"/>\n\
    <w:basedOn w:val=\"Normal\"/>\n\
    <w:pPr><w:spacing w:before=\"160\" w:after=\"80\"/></w:pPr>\n\
    <w:rPr><w:b/><w:sz w:val=\"26\"/></w:rPr>\n\
  </w:style>\n\
</w:styles>\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_link_url_scheme_and_relative_media_path() {
        let safe = format_link_text("标题", None, Some("https://example.invalid/a"), None);
        assert!(safe.contains("URL：https://example.invalid/a"));

        let unsafe_js = format_link_text("危险", None, Some("javascript:alert(1)"), None);
        assert!(!unsafe_js.contains("javascript:"));
        assert!(!unsafe_js.contains("URL："));

        let m = ExportMediaRef {
            status: ExportMediaStatus::Decoded,
            asset_path: Some("assets/ab/cd.jpg".to_owned()),
            mime_type: Some("image/jpeg".to_owned()),
            reason: None,
            poster_path: None,
        };
        assert_eq!(media_rel_path(&m), "../../assets/ab/cd.jpg");
    }
}
