//! 离线导出公共路径校验、会话收集、媒体解析与原子写盘共享辅助模块。

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chatfolio_core_db::{ChatSession, SessionKind, TimelineCursor};

use crate::assets::{AccountMediaResolver, ExportAssetStore};
use crate::error::ExportError;
use crate::model::{
    ExportAccountSource, ExportMessageContent, ExportMessageRecord, ExportProgress,
    ExportSessionCursor, MediaExportOptions, normalize_unix_secs, sanitize_rich_message,
};

pub(crate) const MESSAGE_PAGE_SIZE: usize = 500;
pub(crate) const MANIFEST_SCHEMA_VERSION: u32 = 1;
const MAX_WARNINGS: usize = 64;

/// 多格式导出共享累计计数器。
pub(crate) struct ExportRunTotals {
    pub(crate) account_count: usize,
    pub(crate) session_count: usize,
    pub(crate) chunk_count: usize,
    pub(crate) total_messages: usize,
    pub(crate) skipped_by_cursor: usize,
    pub(crate) decoded_media: usize,
    pub(crate) fallback_media: usize,
    pub(crate) missing_media: usize,
    pub(crate) warnings: Vec<String>,
}

impl ExportRunTotals {
    pub(crate) const fn new() -> Self {
        Self {
            account_count: 0,
            session_count: 0,
            chunk_count: 0,
            total_messages: 0,
            skipped_by_cursor: 0,
            decoded_media: 0,
            fallback_media: 0,
            missing_media: 0,
            warnings: Vec::new(),
        }
    }

    pub(crate) fn merge_resolver(&mut self, resolver: AccountMediaResolver<'_>) {
        self.decoded_media += resolver.decoded_media;
        self.fallback_media += resolver.fallback_media;
        self.missing_media += resolver.missing_media;
        for w in resolver.warnings {
            if self.warnings.len() < MAX_WARNINGS && !self.warnings.contains(&w) {
                self.warnings.push(w);
            }
        }
    }
}

/// 会话消息筛选窗口与游标约束。
pub(crate) struct SessionCollectOptions<'a> {
    pub(crate) start_timestamp: Option<i64>,
    pub(crate) end_timestamp: Option<i64>,
    pub(crate) since_timestamp: Option<i64>,
    pub(crate) watermark: Option<&'a ExportSessionCursor>,
    pub(crate) media: MediaExportOptions,
}

/// 单会话过滤与脱敏收集结果。
pub(crate) struct CollectedSessionMessages {
    pub(crate) messages: Vec<ExportMessageRecord>,
    pub(crate) skipped_by_cursor: usize,
}

/// 校验账号列表非空且时间范围合法。
pub(crate) fn validate_accounts_and_range(
    accounts: &[ExportAccountSource],
    start_timestamp: Option<i64>,
    end_timestamp: Option<i64>,
) -> Result<(), ExportError> {
    if accounts.is_empty() {
        return Err(ExportError::InvalidArgument(
            "至少需要指定一个待导出账号".to_owned(),
        ));
    }
    if let (Some(start), Some(end)) = (start_timestamp, end_timestamp)
        && start > end
    {
        return Err(ExportError::InvalidArgument(format!(
            "开始时间戳 ({start}) 不能大于结束时间戳 ({end})"
        )));
    }
    Ok(())
}

/// 收集全部账号关联的只读受保护目录（微信源目录与工作区 `db/`）。
pub(crate) fn collect_protected_dirs(accounts: &[ExportAccountSource]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for acc in accounts {
        if !acc.workspace_db_dir.as_os_str().is_empty() {
            dirs.push(acc.workspace_db_dir.clone());
        }
        let binding_db = &acc.db.binding().decrypted_db_dir;
        if !binding_db.as_os_str().is_empty() {
            dirs.push(binding_db.clone());
        }
        if let Some(src) = &acc.source_account_dir
            && !src.as_os_str().is_empty()
        {
            dirs.push(src.clone());
        }
        if let Some(src) = &acc.db.binding().source_account_dir
            && !src.as_os_str().is_empty()
        {
            dirs.push(src.clone());
        }
    }
    dirs
}

/// 校验文件型路径（如游标文件路径）不为空、不是目录/符号链接，且不得落入任何受保护目录。
pub(crate) fn validate_export_file_path(
    file_path: &Path,
    protected_dirs: &[PathBuf],
    label: &str,
) -> Result<PathBuf, ExportError> {
    if file_path.as_os_str().is_empty() {
        return Err(ExportError::InvalidArgument(format!("{label}不能为空")));
    }

    let norm_file = normalize_path_for_compare(file_path);
    for protected in protected_dirs {
        if protected.as_os_str().is_empty() {
            continue;
        }
        let norm_prot = normalize_path_for_compare(protected);
        if paths_overlap(&norm_file, &norm_prot) {
            return Err(ExportError::PathOverlap {
                output_dir: file_path.to_path_buf(),
                protected_dir: protected.clone(),
                reason: format!("{label}严禁与微信源目录或工作区数据库目录重叠或相互包含"),
            });
        }
    }

    if let Ok(meta) = fs::symlink_metadata(file_path) {
        if meta.file_type().is_symlink() {
            return Err(ExportError::InvalidArgument(format!(
                "{label}不允许指向符号链接：{}",
                file_path.display()
            )));
        }
        if meta.is_dir() {
            return Err(ExportError::InvalidArgument(format!(
                "{label}不能指向目录：{}",
                file_path.display()
            )));
        }
    }

    Ok(norm_file)
}

pub(crate) fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

pub(crate) fn emit_progress(
    on_progress: Option<&dyn Fn(&ExportProgress)>,
    phase: &str,
    account_id: &str,
    session_title: Option<String>,
    totals: &ExportRunTotals,
    store: &ExportAssetStore,
) {
    if let Some(cb) = on_progress {
        cb(&ExportProgress {
            phase: phase.to_owned(),
            account_id: account_id.to_owned(),
            session_title,
            processed_messages: totals.total_messages,
            exported_chunks: totals.chunk_count,
            exported_assets: store.assets_written(),
        });
    }
}

pub(crate) fn normalize_session_filter(session_ids: Option<&[String]>) -> Option<HashSet<String>> {
    let list = session_ids?;
    let set: HashSet<String> = list
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if set.is_empty() { None } else { Some(set) }
}

pub(crate) fn collect_target_sessions(
    account: &ExportAccountSource,
    session_filter: Option<&HashSet<String>>,
) -> Result<Vec<ChatSession>, ExportError> {
    let all_sessions = account.db.list_sessions()?;
    let Some(filter) = session_filter else {
        return Ok(all_sessions);
    };

    let mut matched: Vec<ChatSession> = all_sessions
        .into_iter()
        .filter(|s| filter.contains(&s.session_id))
        .collect();

    let seen: HashSet<String> = matched.iter().map(|s| s.session_id.clone()).collect();
    let mut missing_ids: Vec<&String> = filter.iter().filter(|id| !seen.contains(*id)).collect();
    missing_ids.sort();

    for sid in missing_ids {
        let contact = account.db.resolve_contact(sid);
        let title = contact
            .map(|c| c.display_name().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sid.clone());
        let is_group = sid.ends_with("@chatroom");
        let is_folded =
            contact.is_some_and(|c| (c.flag & chatfolio_core_db::CONTACT_FLAG_FOLDED) != 0);
        let session_kind = if is_folded {
            SessionKind::FoldedGroup
        } else if is_group {
            SessionKind::Group
        } else {
            SessionKind::Normal
        };
        matched.push(ChatSession {
            session_id: sid.clone(),
            title,
            is_group,
            last_timestamp: 0,
            last_message_preview: None,
            is_folded,
            session_kind,
            unread_count: 0,
        });
    }

    Ok(matched)
}

/// 分页读取单会话消息、应用时间窗与游标全序过滤、解析媒体并脱敏。
pub(crate) fn collect_session_messages_filtered(
    account: &ExportAccountSource,
    session_id: &str,
    opts: &SessionCollectOptions<'_>,
    store: &mut ExportAssetStore,
    resolver: &mut AccountMediaResolver<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<Option<CollectedSessionMessages>, ExportError> {
    let mut messages = Vec::new();
    let mut skipped_by_cursor = 0_usize;
    let mut after: Option<TimelineCursor> = None;

    loop {
        if is_cancelled(cancel) {
            return Ok(None);
        }

        let page = account
            .db
            .read_session_messages(session_id, after.clone(), MESSAGE_PAGE_SIZE)?;
        if page.messages.is_empty() {
            break;
        }

        for rich in page.messages {
            if is_cancelled(cancel) {
                return Ok(None);
            }

            let ts = normalize_unix_secs(rich.record.timestamp);
            if opts
                .start_timestamp
                .map(normalize_unix_secs)
                .is_some_and(|start| ts < start)
            {
                continue;
            }
            if opts
                .end_timestamp
                .map(normalize_unix_secs)
                .is_some_and(|end| ts > end)
            {
                continue;
            }

            if !passes_cursor_filter(
                ts,
                rich.record.local_id,
                &rich.shard,
                opts.watermark,
                opts.since_timestamp.map(normalize_unix_secs),
            ) {
                skipped_by_cursor += 1;
                continue;
            }

            let sender_avatar = resolver.resolve_sender_avatar(
                store,
                &rich.record.sender_id,
                opts.media.include_avatars,
            );
            let media_ref = resolver.resolve_message_media(store, &rich, opts.media);
            let mut sanitized = sanitize_rich_message(rich, sender_avatar, media_ref);
            match &mut sanitized.content {
                ExportMessageContent::Link { url: Some(u), .. } => {
                    let trimmed = u.trim();
                    if trimmed.is_empty() {
                        *u = String::new();
                    }
                }
                ExportMessageContent::MergedForward { items, .. } => {
                    resolver.resolve_forwarded_items_media(
                        store,
                        session_id,
                        sanitized.timestamp,
                        items,
                        opts.media,
                    );
                }
                _ => {}
            }
            messages.push(sanitized);
        }

        if !page.has_more || page.next_cursor.is_none() {
            break;
        }
        after = page.next_cursor;
    }

    Ok(Some(CollectedSessionMessages {
        messages,
        skipped_by_cursor,
    }))
}

fn passes_cursor_filter(
    ts: i64,
    local_id: i64,
    shard: &str,
    watermark: Option<&ExportSessionCursor>,
    since_timestamp: Option<i64>,
) -> bool {
    if let Some(since) = since_timestamp
        && ts < since
    {
        return false;
    }
    if let Some(wm) = watermark {
        let wm_ts = normalize_unix_secs(wm.last_timestamp);
        let after_wm = ts > wm_ts
            || (ts == wm_ts
                && (local_id, shard) > (wm.last_local_id, wm.last_shard.as_str()));
        if !after_wm {
            return false;
        }
    }
    true
}

/// 生成跨平台安全、防 Windows 保留名与大小写冲突的路径段（适用于账号目录与会话文件名）。
#[must_use]
pub(crate) fn sanitize_path_segment<S: std::hash::BuildHasher>(
    raw: &str,
    empty_fallback: &str,
    reserved_prefix: &str,
    hash_len: usize,
    used_lower: &mut HashSet<String, S>,
) -> String {
    let mut clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    clean = clean.trim_matches(['_', '-']).to_owned();
    if clean.is_empty() || is_windows_reserved_name(&clean) {
        clean = if clean.is_empty() {
            empty_fallback.to_owned()
        } else {
            format!("{reserved_prefix}_{clean}")
        };
    }
    if clean.len() > 40 {
        clean.truncate(40);
    }

    let hash_full = ExportAssetStore::sha256_hex(raw.as_bytes());
    let len = hash_len.min(hash_full.len());
    let hash_short = &hash_full[..len];
    let base = format!("{clean}_{hash_short}");
    let mut candidate = base.clone();
    let mut seq = 1_usize;
    while !used_lower.insert(candidate.to_ascii_lowercase()) {
        seq += 1;
        candidate = format!("{base}_{seq}");
    }
    candidate
}

pub(crate) fn sanitize_session_key<S: std::hash::BuildHasher>(
    session_id: &str,
    used_lower: &mut HashSet<String, S>,
) -> String {
    sanitize_path_segment(session_id, "session", "sess", 12, used_lower)
}

fn is_windows_reserved_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.exists()
            && let Ok(canon_parent) = fs::canonicalize(parent)
        {
            let mut out = strip_win_verbatim_prefix(canon_parent);
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return lexical_clean_path(&out);
        }
        cur = parent;
    }

    lexical_clean_path(&abs)
}

fn strip_win_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn lexical_clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a_low = PathBuf::from(a.to_string_lossy().to_ascii_lowercase());
        let b_low = PathBuf::from(b.to_string_lossy().to_ascii_lowercase());
        a_low == b_low || a_low.starts_with(&b_low) || b_low.starts_with(&a_low)
    }
    #[cfg(not(windows))]
    {
        a == b || a.starts_with(b) || b.starts_with(a)
    }
}
