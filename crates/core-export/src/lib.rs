//! V1 离线导出格式（HTML / Markdown / 游标 JSON）领域契约与离线导出引擎。

pub mod ai_corpus;
pub mod annual_report_html;
pub mod assets;
mod common;
pub mod error;
pub mod html;
mod html_template;
pub mod json_export;
pub mod markdown;
pub mod model;
pub mod office;
mod ooxml_zip;

pub use ai_corpus::{
    AiCorpusContextCollection, AiCorpusExportReport, AiCorpusExportRequest, AiCorpusFormat,
    AiCorpusOptions, AiCorpusPreview, AiCorpusTurn, AiCorpusWindow, AiCorpusWindowEntry,
    PrivacyRedactionConfig, PrivacyRedactionStats, build_ai_corpus_preview,
    collect_ai_corpus_context, estimate_token_count, export_accounts_ai_corpus,
    format_ai_corpus_preview_json, format_ai_corpus_report_json, redact_text_with_config,
};
pub use annual_report_html::{
    AnnualReportExportReport, AnnualReportHtmlRequest, export_annual_report_html,
};
pub use assets::{
    AccountMediaResolver, ExportAssetStore, StoreAssetOutcome, validate_export_output_dir,
};
pub use error::ExportError;
pub use html::{
    escape_json_for_script, export_accounts_html, sanitize_account_key, session_hash_for,
};
pub use json_export::export_accounts_json;
pub use markdown::export_accounts_markdown;
pub use model::{
    ExportAccountSource, ExportCursorFile, ExportForwardedItem, ExportInfoCard,
    ExportInfoCardCategory, ExportMediaRef, ExportMediaStatus, ExportMessageContent,
    ExportMessageKind, ExportMessageRecord, ExportProgress, ExportSessionCursor,
    HtmlExportReport, HtmlExportRequest, HtmlThemeDefault, JsonExportReport, JsonExportRequest,
    MarkdownExportReport, MarkdownExportRequest, MediaExportOptions, OfficeExportFormat,
    OfficeExportReport, OfficeExportRequest, SessionExportWatermark, date_ymd_from_timestamp,
    format_timestamp_label, sanitize_rich_message, year_month_from_timestamp,
};
pub use office::{export_accounts_office, sanitize_csv_cell};
pub use ooxml_zip::xml_escape_text;

use chatfolio_core_db::MessageRecord;
use chatfolio_core_media::DecodeOutcome;

/// V1/V2 支持的离线导出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// 离线 HTML 目录（`index.html` + `assets/` 媒体目录）。
    Html,
    /// Markdown 文档 + 相对路径媒体引用。
    Markdown,
    /// 结构化 JSON，支持 `since` / `next_since` 增量游标。
    Json,
    /// 含 UTF-8 BOM 与公式注入防护的 CSV 表格。
    Csv,
    /// 标准 OOXML Excel 工作簿（`.xlsx`）。
    Xlsx,
    /// 标准 OOXML Word 文档（`.docx`）。
    Docx,
    /// 纯文本对话归档（`.txt`）。
    Txt,
    /// 离线联系人名录（`.csv` + `.xlsx`）。
    Contacts,
}

/// 增量导出游标状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportCursor {
    pub session_id: String,
    pub since_timestamp: Option<i64>,
    pub next_since: Option<i64>,
}

/// 导出任务统计汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSummary {
    pub format: ExportFormat,
    pub exported_messages: usize,
    pub decoded_media: usize,
    pub fallback_media: usize,
}

/// 将单条消息与关联媒体状态汇总为最小导出统计单元。
#[must_use]
pub fn summarize_single_record(
    format: ExportFormat,
    _record: &MessageRecord,
    media: Option<&DecodeOutcome>,
) -> ExportSummary {
    let (decoded_media, fallback_media) = match media {
        Some(DecodeOutcome::Decoded { .. }) => (1, 0),
        Some(DecodeOutcome::FallbackThumbnail { .. }) => (0, 1),
        None => (0, 0),
    };
    ExportSummary {
        format,
        exported_messages: 1,
        decoded_media,
        fallback_media,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chatfolio_core_db::MessageKind;

    #[test]
    fn summarize_counts_fallback_honestly() {
        let msg = MessageRecord {
            local_id: 1,
            server_id: 2,
            session_id: "s1".to_owned(),
            sender_id: "u1".to_owned(),
            sender_name: "U1".to_owned(),
            is_self: true,
            timestamp: 100,
            kind: MessageKind::Image,
            text: String::new(),
        };
        let fallback = DecodeOutcome::FallbackThumbnail {
            thumbnail_path: None,
            reason: "过期文件已被微信清理".to_owned(),
        };
        let summary = summarize_single_record(ExportFormat::Json, &msg, Some(&fallback));
        assert_eq!(summary.exported_messages, 1);
        assert_eq!(summary.decoded_media, 0);
        assert_eq!(summary.fallback_media, 1);
    }
}
