//! 微信 4.x 账号、会话与多类型消息核心领域模型及纯离线只读数据库读取层。

pub mod analytics;
pub mod annual_report;
pub mod discovery;
pub mod error;
pub mod fts;
pub mod model;
pub mod parser;
pub mod plaintext_import;
pub mod reader;
pub mod schema;
pub mod synthetic;

mod md5;

pub use analytics::{
    ChatStatsOverview, ChatStatsQuery, ChatStatsReport, ChatStreakStats, ContactInteractionRank,
    DailyMessageCount, GroupMemberRank, MediaKindStat, MonthlyMessageTrend, WordCloudEntry,
    compute_chat_stats, extract_wechat_emoticon_tokens, format_chat_stats_json,
    tokenize_for_wordcloud,
};
pub use annual_report::{
    AnnualHighlightMessage, AnnualReportData, AnnualReportMode, AnnualReportQuery,
    DuoInteractionMetrics, InteractionPersona, ScheduleProfile, compute_annual_report,
    format_annual_report_json,
};
pub use discovery::{
    AccountBinding, DiscoverConfig, DiscoveredAccount, SourceKind, discover_accounts,
    discover_accounts_in_root, open_offline_source,
};
pub use error::DbError;
pub use fts::{
    DEFAULT_FTS_BATCH_SIZE, DEFAULT_FTS_SEARCH_LIMIT, FTS_SCHEMA_VERSION, FTS_TOKENIZER_VERSION,
    FtsIndex, FtsQuery, FtsSearchHit, FtsSearchResult, FtsSnippetSegment, FtsSortOrder, FtsStatus,
    FtsSyncOptions, FtsSyncPhase, FtsSyncProgress, FtsSyncReport, MAX_MERGED_FORWARD_TEXT_BYTES,
    build_fts_match_query, build_snippet_segments, compute_source_db_fingerprint,
    extract_searchable_text, fts_db_path, is_cjk_char, message_kind_key, tokenize_for_fts,
    validate_account_id,
};
pub use md5::msg_table_name_for_session;
pub use model::{
    AccountProfile, AccountSelfIdentity, AttachmentCategory, CONTACT_FLAG_FOLDED, CardCategory,
    ChatSession, ContactInfo, CursorBatch, EmoticonRecord, ForwardedItem, HardlinkAttachment,
    HeadImageEntry, InfoCard, MessageCursor, MessageKind, MessageRecord, ParsedContent,
    RichMessageRecord, SessionKind, SessionMessagePage, SessionMessagesAround, TimelineCursor,
    VoiceBlobEntry,
};
pub use parser::{
    DecodedMessagePayload, MAX_DECOMPRESSED_BYTES, MAX_FORWARD_DEPTH, MAX_VOICE_TRANSCRIPT_BYTES,
    PackedInfoHints, ZSTD_MAGIC, decompress_zstd, extract_packed_info_hints,
    extract_voice_transcript_from_packed_info, maybe_decompress_payload, parse_message_payload,
    sanitize_voice_transcript,
};
pub use plaintext_import::{
    PLAINTEXT_IMPORT_FILENAME, PLAINTEXT_IMPORT_SCHEMA_VERSION, PlaintextImportMetadata,
    PlaintextImportOptions, PlaintextImportReport, SQLITE_HEADER_MAGIC, import_plaintext_db_dir,
    plaintext_import_metadata_path, read_plaintext_import_metadata,
};
pub use reader::{AccountDb, read_account_self_avatar, read_account_self_identity};
pub use schema::{
    AccountDbInventory, TableSchema, inspect_table_schemas, open_readonly_sqlite,
    scan_account_db_dir,
};
