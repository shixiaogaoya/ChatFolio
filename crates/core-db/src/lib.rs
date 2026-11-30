//! 微信 4.x 账号、会话与多类型消息核心领域模型及纯离线只读数据库读取层。

pub mod discovery;
pub mod error;
pub mod fts;
pub mod model;
pub mod parser;
pub mod reader;
pub mod schema;
pub mod synthetic;

mod md5;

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
pub use model::{
    AccountProfile, AccountSelfIdentity, AttachmentCategory, CONTACT_FLAG_FOLDED, CardCategory,
    ChatSession, ContactInfo, CursorBatch, ForwardedItem, HardlinkAttachment, HeadImageEntry,
    InfoCard, MessageCursor, MessageKind, MessageRecord, ParsedContent, RichMessageRecord,
    SessionKind, SessionMessagePage, SessionMessagesAround, TimelineCursor, VoiceBlobEntry,
};
pub use parser::{
    DecodedMessagePayload, MAX_DECOMPRESSED_BYTES, MAX_FORWARD_DEPTH, PackedInfoHints, ZSTD_MAGIC,
    decompress_zstd, extract_packed_info_hints, maybe_decompress_payload, parse_message_payload,
};
pub use reader::{AccountDb, read_account_self_avatar, read_account_self_identity};
pub use schema::{
    AccountDbInventory, TableSchema, inspect_table_schemas, open_readonly_sqlite,
    scan_account_db_dir,
};
