//! 账号隔离只读 `SQLite` 读取器：聚合 `contact`、`session`、`message_*`、`media_*`、`head_image` 与 `hardlink`。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, Row, params_from_iter};
use walkdir::WalkDir;

use crate::discovery::AccountBinding;
use crate::error::DbError;
use crate::md5::{md5_hex, msg_table_name_for_session};
use crate::model::{
    AccountProfile, AccountSelfIdentity, AttachmentCategory, CONTACT_FLAG_FOLDED, ChatSession,
    ContactInfo, CursorBatch, EmoticonRecord, HardlinkAttachment, HeadImageEntry, MessageCursor,
    MessageRecord, RichMessageRecord, SessionKind, SessionMessagePage, SessionMessagesAround,
    TimelineCursor, VoiceBlobEntry,
};
use crate::parser::parse_message_payload;
use crate::schema::{
    AccountDbInventory, ShardPaths, TableSchema, inspect_table_schemas, open_readonly_sqlite,
    quote_ident, scan_account_db_dir, scan_shard_paths,
};

const SILK_HEADER_V3: &[u8] = b"#!SILK_V3";
const SILK_HEADER_WECHAT: &[u8] = b"\x02#!SILK_V3";
const STANDARD_THUMB_SUBDIRS: &[&str] = &[
    "msg/attach",
    "msg/video",
    "FileStorage/MsgAttach",
    "FileStorage/Image",
    "FileStorage/Cache",
];

/// 单个账号的只读数据库聚合读取入口。
#[derive(Debug, Clone)]
pub struct AccountDb {
    binding: AccountBinding,
    inventory: AccountDbInventory,
    contacts: BTreeMap<String, ContactInfo>,
    biz_types: HashMap<String, i64>,
    md5_to_session: HashMap<String, String>,
    handle_cache: Arc<Mutex<ShardHandleCache>>,
}

struct CachedDbHandle {
    conn: Connection,
    schemas: BTreeMap<String, TableSchema>,
    name2id: Option<HashMap<i64, String>>,
    dir2id: Option<HashMap<i64, String>>,
}

impl CachedDbHandle {
    fn open(path: &Path) -> Result<Self, DbError> {
        let conn = open_readonly_sqlite(path)?;
        let schemas = inspect_table_schemas(&conn)?;
        Ok(Self {
            conn,
            schemas,
            name2id: None,
            dir2id: None,
        })
    }

    fn populate_name2id(&mut self) -> Result<(), DbError> {
        if self.name2id.is_none() {
            let map = load_shard_name2id_from_schemas(&self.conn, &self.schemas)?;
            self.name2id = Some(map);
        }
        Ok(())
    }

    fn populate_dir2id(&mut self) -> Result<(), DbError> {
        if self.dir2id.is_none() {
            let map = load_dir2id(&self.conn, &self.schemas)?;
            self.dir2id = Some(map);
        }
        Ok(())
    }
}

struct ShardHandleCache {
    inventory_baseline: ShardPaths,
    manifest: ShardPaths,
    handles: HashMap<PathBuf, CachedDbHandle>,
    #[cfg(test)]
    open_count: usize,
}

impl fmt::Debug for ShardHandleCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShardHandleCache")
            .field("cached_connections", &self.handles.len())
            .finish_non_exhaustive()
    }
}

impl ShardHandleCache {
    fn new(inventory: &AccountDbInventory) -> Self {
        let initial = ShardPaths::from_inventory(inventory);
        Self {
            inventory_baseline: initial.clone(),
            manifest: initial,
            handles: HashMap::new(),
            #[cfg(test)]
            open_count: 0,
        }
    }

    fn clear(&mut self) {
        self.handles.clear();
    }

    fn ensure_manifest_consistent(&mut self, inventory: &AccountDbInventory) {
        let expected = ShardPaths::from_inventory(inventory);
        if self.inventory_baseline != expected {
            self.handles.clear();
            self.inventory_baseline = expected.clone();
            self.manifest = expected;
        }
        match scan_shard_paths(&inventory.db_dir) {
            Ok(disk_paths) => {
                if disk_paths != self.manifest {
                    self.handles.clear();
                    self.manifest = disk_paths;
                }
            }
            Err(_) => {
                self.handles.clear();
            }
        }
    }

    fn get_or_open(
        &mut self,
        inventory: &AccountDbInventory,
        path: &Path,
    ) -> Result<&mut CachedDbHandle, DbError> {
        self.ensure_manifest_consistent(inventory);
        if !self.manifest.contains_path(path) {
            return Err(DbError::InvalidSource {
                path: path.to_path_buf(),
                reason: "请求的数据库路径不在当前账号分片清单内".to_owned(),
            });
        }
        if !self.handles.contains_key(path) {
            let handle = CachedDbHandle::open(path)?;
            #[cfg(test)]
            {
                self.open_count = self.open_count.saturating_add(1);
            }
            self.handles.insert(path.to_path_buf(), handle);
        }
        self.handles.get_mut(path).ok_or_else(|| DbError::InvalidSource {
            path: path.to_path_buf(),
            reason: "只读数据库连接句柄缓存查找失败".to_owned(),
        })
    }
}

fn lock_cache_or_recover(cache: &Mutex<ShardHandleCache>) -> MutexGuard<'_, ShardHandleCache> {
    match cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.clear();
            guard
        }
    }
}

fn with_cache_entry<T, F>(
    cache: &Mutex<ShardHandleCache>,
    inventory: &AccountDbInventory,
    path: &Path,
    f: F,
) -> Result<T, DbError>
where
    F: FnOnce(&mut CachedDbHandle) -> Result<T, DbError>,
{
    let mut guard = lock_cache_or_recover(cache);
    let handle = guard.get_or_open(inventory, path)?;
    f(handle)
}

struct MessageTableUnit {
    shard_file: String,
    shard_path: PathBuf,
    table_name: String,
    shard_key: String,
    schema: TableSchema,
}

struct RawHardlinkRow {
    category: AttachmentCategory,
    md5: String,
    file_name: String,
    file_size: Option<u64>,
    dir1: Option<String>,
    dir2: Option<String>,
    explicit_rel: Option<String>,
}

impl AccountDb {
    /// 按账号绑定信息以严格只读模式打开 `accounts/<account_id>/db/`。
    pub fn open(mut binding: AccountBinding) -> Result<Self, DbError> {
        let inventory = scan_account_db_dir(&binding.decrypted_db_dir)?;
        let contacts = load_contacts(&inventory)?;
        let biz_types = load_biz_types(&inventory)?;

        if let Some(self_contact) = contacts.get(&binding.wxid) {
            let resolved = self_contact.display_name().to_owned();
            if !resolved.is_empty() {
                binding.display_name = resolved;
            }
        }

        let mut md5_to_session = HashMap::new();
        for username in contacts.keys() {
            md5_to_session.insert(md5_hex(username.as_bytes()), username.clone());
        }

        let handle_cache = Arc::new(Mutex::new(ShardHandleCache::new(&inventory)));

        if let Some(session_path) = &inventory.session_db {
            let usernames = with_cache_entry(&handle_cache, &inventory, session_path, |handle| {
                collect_session_usernames_from_schemas(&handle.conn, &handle.schemas)
            })?;
            for username in usernames {
                md5_to_session.insert(md5_hex(username.as_bytes()), username);
            }
        }

        for (_, shard_path) in &inventory.message_shards {
            let usernames = with_cache_entry(&handle_cache, &inventory, shard_path, |handle| {
                handle.populate_name2id()?;
                Ok(handle
                    .name2id
                    .as_ref()
                    .map_or_else(Vec::new, |map| map.values().cloned().collect()))
            })?;
            for username in usernames {
                md5_to_session
                    .entry(md5_hex(username.as_bytes()))
                    .or_insert(username);
            }
        }

        Ok(Self {
            binding,
            inventory,
            contacts,
            biz_types,
            md5_to_session,
            handle_cache,
        })
    }

    /// 直接通过明文 `db/` 目录、`wxid` 及可选只读源账号目录打开读取器。
    pub fn open_db_dir(
        decrypted_db_dir: &Path,
        wxid: &str,
        source_account_dir: Option<&Path>,
    ) -> Result<Self, DbError> {
        let binding = AccountBinding {
            account_id: wxid.to_owned(),
            wxid: wxid.to_owned(),
            display_name: wxid.to_owned(),
            source_account_dir: source_account_dir.map(Path::to_path_buf),
            decrypted_db_dir: decrypted_db_dir.to_path_buf(),
        };
        Self::open(binding)
    }

    /// 立即关闭并清空当前 `AccountDb` 缓存的全部只读 `SQLite` 连接与元数据句柄。
    ///
    /// 调用后释放所有文件句柄（便于 `Windows` 下重跑解密并原子替换明文库）；若后续继续查询将按需重新只读打开。
    pub fn close_connections(&self) {
        let mut guard = lock_cache_or_recover(&self.handle_cache);
        guard.clear();
    }

    fn with_cached_db<T, F>(&self, path: &Path, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&mut CachedDbHandle) -> Result<T, DbError>,
    {
        with_cache_entry(&self.handle_cache, &self.inventory, path, f)
    }

    /// 返回只读账号摘要信息。
    #[must_use]
    pub fn profile(&self) -> AccountProfile {
        AccountProfile {
            wxid: self.binding.wxid.clone(),
            display_name: self.binding.display_name.clone(),
            source_data_dir: self
                .binding
                .source_account_dir
                .as_ref()
                .map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
            message_shard_count: self.inventory.message_shards.len(),
        }
    }

    /// 返回当前账号工作目录数据库清单及附属库缺失情况。
    #[must_use]
    pub const fn inventory(&self) -> &AccountDbInventory {
        &self.inventory
    }

    /// 返回当前账号绑定描述。
    #[must_use]
    pub const fn binding(&self) -> &AccountBinding {
        &self.binding
    }

    /// 列出已加载的全部联系人（按 `username` 排序）。
    #[must_use]
    pub fn list_contacts(&self) -> Vec<ContactInfo> {
        self.contacts.values().cloned().collect()
    }

    /// 按 `username` 查找联系人元数据。
    #[must_use]
    pub fn resolve_contact(&self, username: &str) -> Option<&ContactInfo> {
        self.contacts.get(username)
    }

    /// 列出全部会话（按最后消息时间戳倒序排列）；若 `session.db` 缺失则优雅降级为空列表。
    pub fn list_sessions(&self) -> Result<Vec<ChatSession>, DbError> {
        let Some(session_path) = &self.inventory.session_db else {
            return Ok(Vec::new());
        };
        let raw_rows = self.with_cached_db(session_path, |handle| {
            let Some(schema) = handle
                .schemas
                .get("sessiontable")
                .or_else(|| handle.schemas.get("session"))
            else {
                return Ok(Vec::new());
            };

            let Some(col_user) = schema.find_column(&["username", "user_name", "talker"]) else {
                return Ok(Vec::new());
            };
            let col_ts = schema.find_column(&["last_timestamp", "sort_timestamp", "create_time"]);
            let col_sender_name = schema.find_column(&["last_sender_display_name", "title"]);
            let col_preview = schema.find_column(&["summary", "digest"]);
            let col_unread = schema.find_column(&["unread_count", "un_read_count"]);

            let ts_expr = col_ts.map_or_else(|| "0".to_owned(), quote_ident);
            let name_expr = col_sender_name.map_or_else(|| "''".to_owned(), quote_ident);
            let preview_expr = col_preview.map_or_else(|| "NULL".to_owned(), quote_ident);
            let unread_expr = col_unread.map_or_else(|| "0".to_owned(), quote_ident);
            let sql = format!(
                "SELECT {}, {ts_expr}, {name_expr}, {preview_expr}, {unread_expr} FROM {}",
                quote_ident(col_user),
                quote_ident(&schema.name)
            );

            let mut stmt = handle.conn.prepare(&sql)?;
            let rows = stmt.query_map([], |row| {
                let session_id = value_ref_to_string(row.get_ref(0)?).unwrap_or_default();
                let last_timestamp = value_ref_to_i64(row.get_ref(1)?).unwrap_or(0);
                let fallback_name = value_ref_to_string(row.get_ref(2)?).unwrap_or_default();
                let last_message_preview = value_ref_to_string(row.get_ref(3)?)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let unread_count = value_ref_to_i64(row.get_ref(4)?)
                    .map_or(0, |v| if v <= 0 { 0 } else { u32::try_from(v).unwrap_or(u32::MAX) });
                Ok((
                    session_id,
                    last_timestamp,
                    fallback_name,
                    last_message_preview,
                    unread_count,
                ))
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;

        let has_subscription_child = raw_rows
            .iter()
            .any(|(sid, _, _, _, _)| self.biz_types.get(sid) == Some(&0));

        let mut sessions = Vec::with_capacity(raw_rows.len());
        for (session_id, last_timestamp, fallback_name, last_message_preview, unread_count) in raw_rows {
            if session_id.is_empty()
                || session_id.starts_with("@placeholder_")
                || session_id.eq_ignore_ascii_case("brandservicesessionholder")
                || (has_subscription_child && session_id.eq_ignore_ascii_case("brandsessionholder"))
            {
                continue;
            }
            let contact = self.contacts.get(&session_id);
            let is_system = is_builtin_system_session(&session_id);
            let title = contact
                .map(|c| c.display_name().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| (!is_system && !fallback_name.is_empty()).then_some(fallback_name))
                .unwrap_or_else(|| session_id.clone());
            let is_group = session_id.ends_with("@chatroom");
            let is_folded = contact.is_some_and(|c| (c.flag & CONTACT_FLAG_FOLDED) != 0);
            let session_kind = if is_folded {
                SessionKind::FoldedGroup
            } else if is_group {
                SessionKind::Group
            } else if is_system {
                SessionKind::System
            } else {
                match self.biz_types.get(&session_id).copied() {
                    Some(1) => SessionKind::ServiceAccount,
                    Some(0) => SessionKind::SubscriptionAccount,
                    _ => SessionKind::Normal,
                }
            };
            sessions.push(ChatSession {
                session_id,
                title,
                is_group,
                last_timestamp,
                last_message_preview,
                is_folded,
                session_kind,
                unread_count,
            });
        }

        sessions.sort_by(|a, b| {
            b.last_timestamp
                .cmp(&a.last_timestamp)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        Ok(sessions)
    }

    /// 按 `(timestamp, local_id)` 升序分页读取跨分片会话消息。
    pub fn read_session_messages(
        &self,
        session_id: &str,
        after: Option<TimelineCursor>,
        limit: usize,
    ) -> Result<SessionMessagePage, DbError> {
        self.read_session_messages_directed(session_id, after, limit, false)
    }

    /// 按 `(timestamp, local_id)` 倒序分页读取跨分片会话消息（适用于最新消息优先视图）。
    pub fn read_session_messages_desc(
        &self,
        session_id: &str,
        before: Option<TimelineCursor>,
        limit: usize,
    ) -> Result<SessionMessagePage, DbError> {
        self.read_session_messages_directed(session_id, before, limit, true)
    }

    /// 围绕指定锚点 `(timestamp, local_id, shard)` 拉取同会话前 `before` 条与后 `after` 条（含锚点）升序上下文窗口。
    pub fn get_session_messages_around(
        &self,
        session_id: &str,
        anchor: &TimelineCursor,
        before: usize,
        after: usize,
    ) -> Result<SessionMessagesAround, DbError> {
        let target_lower = msg_table_name_for_session(session_id).to_ascii_lowercase();
        let anchor_shard = anchor
            .shard
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (mut older_or_anchor, mut newer) =
            self.collect_session_around_sides(session_id, &target_lower, anchor, anchor_shard, before, after)?;

        older_or_anchor.sort_by(|a, b| {
            b.record
                .timestamp
                .cmp(&a.record.timestamp)
                .then_with(|| b.record.local_id.cmp(&a.record.local_id))
                .then_with(|| b.shard.cmp(&a.shard))
        });

        let anchor_found = older_or_anchor.first().is_some_and(|m| {
            m.record.timestamp == anchor.timestamp
                && m.record.local_id == anchor.local_id
                && anchor_shard.is_none_or(|cs| m.shard == cs)
        });

        let max_older_len = if anchor_found {
            before.saturating_add(1)
        } else {
            before
        };
        let has_older = older_or_anchor.len() > max_older_len;
        older_or_anchor.truncate(max_older_len);
        older_or_anchor.reverse();

        newer.sort_by(|a, b| {
            a.record
                .timestamp
                .cmp(&b.record.timestamp)
                .then_with(|| a.record.local_id.cmp(&b.record.local_id))
                .then_with(|| a.shard.cmp(&b.shard))
        });
        let has_newer = newer.len() > after;
        newer.truncate(after);

        let mut messages = older_or_anchor;
        messages.extend(newer);

        let older_cursor = if has_older {
            messages.first().map(|m| TimelineCursor {
                timestamp: m.record.timestamp,
                local_id: m.record.local_id,
                shard: Some(m.shard.clone()),
            })
        } else {
            None
        };

        Ok(SessionMessagesAround {
            messages,
            older_cursor,
            has_older,
            has_newer,
            anchor_found,
        })
    }

    fn collect_session_around_sides(
        &self,
        session_id: &str,
        target_lower: &str,
        anchor: &TimelineCursor,
        anchor_shard: Option<&str>,
        before: usize,
        after: usize,
    ) -> Result<(Vec<RichMessageRecord>, Vec<RichMessageRecord>), DbError> {
        let older_limit = before.saturating_add(2);
        let newer_limit = after.saturating_add(1);
        let mut older_or_anchor = Vec::new();
        let mut newer = Vec::new();
        let empty_name2id = HashMap::new();

        for (shard_file, shard_path) in &self.inventory.message_shards {
            let (shard_older, shard_newer) = self.with_cached_db(shard_path, |handle| {
                if !handle.schemas.contains_key(target_lower) {
                    return Ok((Vec::new(), Vec::new()));
                }
                handle.populate_name2id()?;
                let Some(schema) = handle.schemas.get(target_lower) else {
                    return Ok((Vec::new(), Vec::new()));
                };
                let name2id = handle.name2id.as_ref().unwrap_or(&empty_name2id);
                let shard_key = format!("{shard_file}::{}", schema.name);
                let include_eq_in_older = anchor_shard.is_none_or(|cs| shard_key.as_str() <= cs);

                let older_rows = query_session_around_side(
                    &handle.conn,
                    &shard_key,
                    schema,
                    session_id,
                    anchor,
                    include_eq_in_older,
                    true,
                    older_limit,
                    name2id,
                    &self.contacts,
                    &self.binding.wxid,
                    &self.binding.display_name,
                )?;
                let newer_rows = query_session_around_side(
                    &handle.conn,
                    &shard_key,
                    schema,
                    session_id,
                    anchor,
                    !include_eq_in_older,
                    false,
                    newer_limit,
                    name2id,
                    &self.contacts,
                    &self.binding.wxid,
                    &self.binding.display_name,
                )?;
                Ok((older_rows, newer_rows))
            })?;
            older_or_anchor.extend(shard_older);
            newer.extend(shard_newer);
        }

        Ok((older_or_anchor, newer))
    }

    fn read_session_messages_directed(
        &self,
        session_id: &str,
        cursor: Option<TimelineCursor>,
        limit: usize,
        descending: bool,
    ) -> Result<SessionMessagePage, DbError> {
        if limit == 0 {
            return Ok(SessionMessagePage {
                messages: Vec::new(),
                next_cursor: cursor,
                has_more: false,
            });
        }

        let target_lower = msg_table_name_for_session(session_id).to_ascii_lowercase();
        let per_shard_limit = limit.saturating_add(1);
        let mut combined = Vec::new();
        let empty_name2id = HashMap::new();

        for (shard_file, shard_path) in &self.inventory.message_shards {
            let rows = self.with_cached_db(shard_path, |handle| {
                if !handle.schemas.contains_key(&target_lower) {
                    return Ok(Vec::new());
                }
                handle.populate_name2id()?;
                let Some(schema) = handle.schemas.get(&target_lower) else {
                    return Ok(Vec::new());
                };
                let name2id = handle.name2id.as_ref().unwrap_or(&empty_name2id);
                query_session_rows(
                    &handle.conn,
                    shard_file,
                    schema,
                    session_id,
                    cursor.as_ref(),
                    per_shard_limit,
                    descending,
                    name2id,
                    &self.contacts,
                    &self.binding.wxid,
                    &self.binding.display_name,
                )
            })?;
            combined.extend(rows);
        }

        combined.sort_by(|a, b| {
            let ord = a
                .record
                .timestamp
                .cmp(&b.record.timestamp)
                .then_with(|| a.record.local_id.cmp(&b.record.local_id))
                .then_with(|| a.shard.cmp(&b.shard));
            if descending { ord.reverse() } else { ord }
        });

        let has_more = combined.len() > limit;
        if has_more {
            combined.truncate(limit);
        }

        let next_cursor = combined.last().map(|m| TimelineCursor {
            timestamp: m.record.timestamp,
            local_id: m.record.local_id,
            shard: Some(m.shard.clone()),
        });

        Ok(SessionMessagePage {
            messages: combined,
            next_cursor,
            has_more,
        })
    }

    /// 轻量采集指定会话全部消息的时间戳（仅查询 `create_time`/`timestamp` 列，跳过正文解压）。
    pub(crate) fn collect_session_timestamps(&self, session_id: &str) -> Result<Vec<i64>, DbError> {
        let target_lower = msg_table_name_for_session(session_id).to_ascii_lowercase();
        let mut out = Vec::new();
        for (_, shard_path) in &self.inventory.message_shards {
            self.with_cached_db(shard_path, |handle| {
                let Some(schema) = handle.schemas.get(&target_lower) else {
                    return Ok(());
                };
                let Some(col_ts) = schema.find_column(&["create_time", "timestamp", "createtime"]) else {
                    return Ok(());
                };
                let quoted_col = col_ts.replace('"', "\"\"");
                let quoted_table = schema.name.replace('"', "\"\"");
                let sql = format!("SELECT \"{quoted_col}\" FROM \"{quoted_table}\"");
                let mut stmt = handle.conn.prepare(&sql)?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    if let Some(ts) = value_ref_to_i64(row.get_ref(0)?) {
                        out.push(ts);
                    }
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// 按各 `(shard_file::table)` 独立水位增量拉取消息（供 `add-fts-search` 断点续建）。
    pub fn read_messages_after_cursor(
        &self,
        cursor: Option<&MessageCursor>,
        limit: usize,
    ) -> Result<CursorBatch, DbError> {
        if limit == 0 {
            return Ok(CursorBatch {
                messages: Vec::new(),
                next_cursor: cursor.cloned(),
                has_more: false,
            });
        }

        let mut units = self.collect_message_table_units()?;
        units.sort_by(|a, b| a.shard_key.cmp(&b.shard_key));

        let mut watermarks = cursor.map_or_else(BTreeMap::new, |c| {
            let mut map = c.table_watermarks.clone();
            if map.is_empty() && !c.shard.is_empty() {
                if c.shard.contains("::") {
                    map.insert(c.shard.clone(), c.local_id);
                } else {
                    for unit in &units {
                        if unit.shard_file == c.shard {
                            map.insert(unit.shard_key.clone(), c.local_id);
                        }
                    }
                }
            }
            map
        });

        let mut collected = Vec::new();
        let target_need = limit.saturating_add(1);
        let empty_name2id = HashMap::new();

        for unit in units {
            let min_local_id = watermarks.get(&unit.shard_key).copied();
            let session_id = self.resolve_session_for_msg_table(&unit.table_name);
            let remaining = target_need.saturating_sub(collected.len());

            let batch = self.with_cached_db(&unit.shard_path, |handle| {
                handle.populate_name2id()?;
                let name2id = handle.name2id.as_ref().unwrap_or(&empty_name2id);
                query_cursor_rows(
                    &handle.conn,
                    &unit,
                    &session_id,
                    min_local_id,
                    remaining,
                    name2id,
                    &self.contacts,
                    &self.binding.wxid,
                    &self.binding.display_name,
                )
            })?;
            collected.extend(batch);
            if collected.len() >= target_need {
                break;
            }
        }

        let has_more = collected.len() > limit;
        if has_more {
            collected.truncate(limit);
        }
        for msg in &collected {
            watermarks
                .entry(msg.shard.clone())
                .and_modify(|max_id| *max_id = (*max_id).max(msg.record.local_id))
                .or_insert(msg.record.local_id);
        }

        let next_cursor = collected.last().map_or_else(
            || cursor.cloned(),
            |m| {
                Some(MessageCursor {
                    shard: m.shard.clone(),
                    local_id: m.record.local_id,
                    table_watermarks: watermarks,
                })
            },
        );

        Ok(CursorBatch {
            messages: collected,
            next_cursor,
            has_more,
        })
    }

    /// 列出全部 `media_*.db` 中可用的语音 `SILK` 条目索引；缺失 `media_*.db` 时返回空列表。
    pub fn list_voice_blobs(&self) -> Result<Vec<VoiceBlobEntry>, DbError> {
        let mut entries = Vec::new();
        let empty_name2id = HashMap::new();
        for (shard_name, media_path) in &self.inventory.media_shards {
            let shard_entries = self.with_cached_db(media_path, |handle| {
                handle.populate_name2id()?;
                let name2id = handle.name2id.as_ref().unwrap_or(&empty_name2id);
                let mut shard_out = Vec::new();
                for schema in handle.schemas.values() {
                    if !is_voice_table(schema) {
                        continue;
                    }
                    shard_out.extend(scan_voice_table(&handle.conn, shard_name, schema, name2id)?);
                }
                Ok(shard_out)
            })?;
            entries.extend(shard_entries);
        }
        entries.sort_by(|a, b| {
            a.shard
                .cmp(&b.shard)
                .then_with(|| a.create_time.cmp(&b.create_time))
                .then_with(|| a.local_id.cmp(&b.local_id))
        });
        Ok(entries)
    }

    /// 从 `media_*.db` 按 SQL `WHERE` 条件下推提取内嵌语音 `SILK` `BLOB` 字节切片（供 `core-media` 内存直转 `WAV`）。
    pub fn read_voice_silk_blob(
        &self,
        session_id: Option<&str>,
        local_id: Option<i64>,
        server_id: Option<i64>,
    ) -> Result<Option<Vec<u8>>, DbError> {
        if session_id.is_none() && local_id.is_none() && server_id.is_none() {
            return Err(DbError::InvalidArgument(
                "读取语音 BLOB 时至少需提供 session_id、local_id 或 server_id 之一".to_owned(),
            ));
        }

        let empty_name2id = HashMap::new();
        for (_, media_path) in &self.inventory.media_shards {
            let found = self.with_cached_db(media_path, |handle| {
                handle.populate_name2id()?;
                let name2id = handle.name2id.as_ref().unwrap_or(&empty_name2id);
                for schema in handle.schemas.values() {
                    if !is_voice_table(schema) {
                        continue;
                    }
                    if let Some(bytes) = find_voice_blob_in_table(
                        &handle.conn,
                        schema,
                        name2id,
                        session_id,
                        local_id,
                        server_id,
                    )? {
                        return Ok(Some(bytes));
                    }
                }
                Ok(None)
            })?;
            if found.is_some() {
                return Ok(found);
            }
        }

        Ok(None)
    }

    /// 从 `head_image.db` 读取联系人本地头像缓存字节，缺失时返回 `Ok(None)`，绝不联网。
    pub fn read_head_image(&self, username: &str) -> Result<Option<HeadImageEntry>, DbError> {
        let Some(head_path) = &self.inventory.head_image_db else {
            return Ok(None);
        };
        let fallback_md5 = self
            .contacts
            .get(username)
            .and_then(|c| c.head_img_md5.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.with_cached_db(head_path, |handle| {
            query_head_image_from_schemas(
                &handle.conn,
                &handle.schemas,
                username,
                fallback_md5.as_deref(),
            )
        })
    }

    /// 列出 `hardlink.db` 中的附件本地磁盘映射并核验本地文件存在性（绝不联网）。
    pub fn list_hardlink_attachments(
        &self,
        category_filter: Option<AttachmentCategory>,
    ) -> Result<Vec<HardlinkAttachment>, DbError> {
        let Some(hardlink_path) = &self.inventory.hardlink_db else {
            return Ok(Vec::new());
        };
        let empty_dir2id = HashMap::new();
        let raw_rows = self.with_cached_db(hardlink_path, |handle| {
            handle.populate_dir2id()?;
            let dir2id = handle.dir2id.as_ref().unwrap_or(&empty_dir2id);
            let mut rows = Vec::new();
            for schema in handle.schemas.values() {
                let Some(category) = classify_hardlink_table(&schema.name) else {
                    continue;
                };
                if category_filter.is_some_and(|want| want != category) {
                    continue;
                }
                rows.extend(query_hardlink_table_rows(
                    &handle.conn,
                    schema,
                    category,
                    dir2id,
                    None,
                )?);
            }
            Ok(rows)
        })?;

        Ok(materialize_hardlink_attachments(
            raw_rows,
            self.binding.source_account_dir.as_deref(),
        ))
    }

    /// 按 `MD5` 通过 SQL `WHERE` 条件下推从 `hardlink.db` 解析同一 `MD5` 的全部本地磁盘候选（如原图与缩略图）。
    ///
    /// 返回路径严格限制在 `binding.source_account_dir` 安全边界内，越界或重解析点逃逸路径仅保留 `resolved_path = None`。
    pub fn resolve_hardlinks_by_md5(&self, md5: &str) -> Result<Vec<HardlinkAttachment>, DbError> {
        let target = md5.trim().to_ascii_lowercase();
        if target.is_empty() {
            return Ok(Vec::new());
        }
        let Some(hardlink_path) = &self.inventory.hardlink_db else {
            return Ok(Vec::new());
        };
        let empty_dir2id = HashMap::new();
        let raw_rows = self.with_cached_db(hardlink_path, |handle| {
            handle.populate_dir2id()?;
            let dir2id = handle.dir2id.as_ref().unwrap_or(&empty_dir2id);
            let mut rows = Vec::new();
            for schema in handle.schemas.values() {
                let Some(category) = classify_hardlink_table(&schema.name) else {
                    continue;
                };
                rows.extend(query_hardlink_table_rows(
                    &handle.conn,
                    schema,
                    category,
                    dir2id,
                    Some(&target),
                )?);
            }
            Ok(rows)
        })?;

        Ok(materialize_hardlink_attachments(
            raw_rows,
            self.binding.source_account_dir.as_deref(),
        ))
    }

    /// 按 `MD5` 通过 SQL `WHERE` 条件下推从 `hardlink.db` 解析单个附件本地磁盘路径及存在状态，缺失时返回 `None` 或 `exists_locally = false`。
    pub fn resolve_hardlink_by_md5(&self, md5: &str) -> Result<Option<HardlinkAttachment>, DbError> {
        Ok(self.resolve_hardlinks_by_md5(md5)?.into_iter().next())
    }

    /// 只读查询 `emoticon.db` 中指定 `MD5` 对应的脱敏表情包元数据；
    /// 缺失 `emoticon.db` 或无记录时返回 `Ok(None)`，绝不提取外链 URL 或解密密钥列。
    pub fn lookup_emoticon_by_md5(&self, md5: &str) -> Result<Option<EmoticonRecord>, DbError> {
        let target = md5.trim().to_ascii_lowercase();
        if !is_safe_hex_md5(&target) {
            return Ok(None);
        }
        let Some(emoticon_path) = self.verified_emoticon_db_path()? else {
            return Ok(None);
        };
        self.with_cached_db(&emoticon_path, |db_handle| {
            query_emoticon_by_md5(&db_handle.conn, &db_handle.schemas, &target)
        })
    }

    /// 只读列举 `emoticon.db` 中最多 `limit` 条脱敏表情包元数据（按 `md5` 去重）；
    /// 缺失 `emoticon.db` 时优雅降级为空列表。
    pub fn list_emoticon_records(&self, limit: usize) -> Result<Vec<EmoticonRecord>, DbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(emoticon_path) = self.verified_emoticon_db_path()? else {
            return Ok(Vec::new());
        };
        self.with_cached_db(&emoticon_path, |db_handle| {
            query_emoticon_records(&db_handle.conn, &db_handle.schemas, limit)
        })
    }

    fn verified_emoticon_db_path(&self) -> Result<Option<PathBuf>, DbError> {
        let Some(emoticon_path) = self.inventory.emoticon_db.as_deref() else {
            return Ok(None);
        };
        let Ok(canonical_db_dir) = fs::canonicalize(&self.inventory.db_dir) else {
            return Ok(None);
        };
        let Ok(meta) = fs::symlink_metadata(emoticon_path) else {
            return Ok(None);
        };
        if meta.file_type().is_symlink() {
            return Err(DbError::InvalidSource {
                path: emoticon_path.to_path_buf(),
                reason: "emoticon.db 不允许为符号链接".to_owned(),
            });
        }
        if verify_existing_file_within_root(&canonical_db_dir, emoticon_path).is_none() {
            return Err(DbError::InvalidSource {
                path: emoticon_path.to_path_buf(),
                reason: "emoticon.db 路径越界，不在当前账号 db 目录内".to_owned(),
            });
        }
        Ok(Some(emoticon_path.to_path_buf()))
    }

    /// 在 `binding.source_account_dir` 规范化安全边界内只读探测指定 `MD5` 的本地缩略图候选。
    ///
    /// 优先检查 `hardlink.db` 关联缩略图路径及同目录 `*_t.dat`/`*_thumb.dat` 变体，必要时在标准附件子目录内受限深度只读探测；
    /// 严格拒绝路径穿越、非十六进制 `MD5` 输入及符号链接/重解析点逃逸。
    pub fn probe_local_thumbnail_by_md5(&self, md5: &str) -> Result<Option<PathBuf>, DbError> {
        let target = md5.trim().to_ascii_lowercase();
        if !is_safe_hex_md5(&target) {
            return Ok(None);
        }
        let Some(source_root) = self.binding.source_account_dir.as_deref() else {
            return Ok(None);
        };
        let Ok(canonical_root) = fs::canonicalize(source_root) else {
            return Ok(None);
        };
        if !canonical_root.is_dir() {
            return Ok(None);
        }

        let candidates = self.resolve_hardlinks_by_md5(&target)?;

        for att in &candidates {
            if att.exists_locally
                && is_thumbnail_filename(&att.file_name)
                && let Some(path) = att.resolved_path.as_deref()
                && let Some(verified) = verify_existing_file_within_root(&canonical_root, path)
            {
                return Ok(Some(verified));
            }
        }

        for att in &candidates {
            let Some(path) = att.resolved_path.as_deref() else {
                continue;
            };
            let Some(parent) = path.parent() else {
                continue;
            };
            if !is_path_within_root(&canonical_root, parent) {
                continue;
            }
            if let Some(found) = probe_sibling_thumbnails(&canonical_root, parent, path, &target) {
                return Ok(Some(found));
            }
        }

        Ok(probe_thumbnail_in_standard_dirs(&canonical_root, &target))
    }

    /// 按 `packed_info_data` 提取出的本地图片 `stem` 在 `msg/attach/<md5(session_id)>/` 安全边界内只读探测原图与缩略图候选。
    ///
    /// 返回 `(original_path, thumb_path)`；严格校验 `stem` 为 16..=64 位十六进制并经 `canonical_root` 防穿越与重解析点逃逸。
    pub fn probe_image_candidates_by_packed_stem(
        &self,
        session_id: &str,
        timestamp: Option<i64>,
        stem: &str,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>), DbError> {
        let clean_stem = stem.trim().to_ascii_lowercase();
        if session_id.is_empty()
            || !(16..=64).contains(&clean_stem.len())
            || !clean_stem.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok((None, None));
        }

        let Some(source_root) = self.binding.source_account_dir.as_deref() else {
            return Ok((None, None));
        };
        let Ok(canonical_root) = fs::canonicalize(source_root) else {
            return Ok((None, None));
        };
        if !canonical_root.is_dir() {
            return Ok((None, None));
        }

        let sess_md5 = md5_hex(session_id.as_bytes());
        let sess_attach_raw = canonical_root.join("msg").join("attach").join(&sess_md5);
        let Ok(sess_attach_dir) = fs::canonicalize(&sess_attach_raw) else {
            return Ok((None, None));
        };
        if !sess_attach_dir.starts_with(&canonical_root)
            || sess_attach_dir == canonical_root
            || !sess_attach_dir.is_dir()
        {
            return Ok((None, None));
        }

        let orig_names = [
            format!("{clean_stem}_h.dat"),
            format!("{clean_stem}.dat"),
            format!("{clean_stem}_c.dat"),
            format!("{clean_stem}.jpg"),
            format!("{clean_stem}.jpeg"),
            format!("{clean_stem}.png"),
            format!("{clean_stem}.webp"),
        ];
        let thumb_names = [
            format!("{clean_stem}_t.dat"),
            format!("{clean_stem}_thumb.dat"),
            format!("{clean_stem}_t.jpg"),
            format!("{clean_stem}_t.jpeg"),
            format!("{clean_stem}_t.png"),
            format!("{clean_stem}_t.webp"),
        ];

        let mut original_path: Option<PathBuf> = None;
        let mut thumb_path: Option<PathBuf> = None;
        let mut checked_subdirs: Vec<String> = Vec::new();

        if let Some(ts) = timestamp.filter(|&ts| ts > 0) {
            for ym in candidate_year_months_from_timestamp(ts) {
                let sub = sess_attach_dir.join(&ym);
                probe_image_pair_in_month_dir(
                    &canonical_root,
                    &sub,
                    &orig_names,
                    &thumb_names,
                    &mut original_path,
                    &mut thumb_path,
                );
                checked_subdirs.push(ym);
                if original_path.is_some() && thumb_path.is_some() {
                    return Ok((original_path, thumb_path));
                }
            }
        }

        let mut remaining_subdirs: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(&sess_attach_dir) {
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if name.is_empty()
                    || name == "."
                    || name == ".."
                    || name.contains(['/', '\\', '\0'])
                    || checked_subdirs.iter().any(|seen| seen == &name)
                {
                    continue;
                }
                remaining_subdirs.push(name);
            }
        }
        remaining_subdirs.sort_by(|a, b| b.cmp(a));

        for sub_name in remaining_subdirs {
            let sub = sess_attach_dir.join(&sub_name);
            probe_image_pair_in_month_dir(
                &canonical_root,
                &sub,
                &orig_names,
                &thumb_names,
                &mut original_path,
                &mut thumb_path,
            );
            if original_path.is_some() && thumb_path.is_some() {
                break;
            }
        }

        Ok((original_path, thumb_path))
    }

    /// 在 `source_account_dir` 规范化安全边界内只读探测本地视频原文件与缩略图候选 `(video_path, thumb_path)`。
    pub fn probe_local_video_candidates(
        &self,
        md5: Option<&str>,
        timestamp: Option<i64>,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>), DbError> {
        let Some(clean_key) = normalize_safe_hex_key(md5) else {
            return Ok((None, None));
        };
        let Some(source_root) = self.binding.source_account_dir.as_deref() else {
            return Ok((None, None));
        };
        let Ok(canonical_root) = fs::canonicalize(source_root) else {
            return Ok((None, None));
        };
        if !canonical_root.is_dir() {
            return Ok((None, None));
        }

        let mut video_path: Option<PathBuf> = None;
        let mut thumb_path: Option<PathBuf> = None;

        for att in self.resolve_hardlinks_by_md5(&clean_key)? {
            let Some(raw_path) = att.resolved_path.as_deref() else {
                continue;
            };
            if !att.exists_locally {
                continue;
            }
            let Some(verified) = verify_existing_file_within_root(&canonical_root, raw_path) else {
                continue;
            };
            if is_video_file_path(&verified) {
                if video_path.is_none() {
                    video_path = Some(verified);
                }
            } else if thumb_path.is_none()
                && (is_thumbnail_filename(&att.file_name) || is_image_thumb_path(&verified))
            {
                thumb_path = Some(verified);
            }
        }

        if let Some(vp) = video_path.as_deref()
            && thumb_path.is_none()
        {
            thumb_path = probe_video_sibling_thumb(&canonical_root, vp, &clean_key);
        }

        if video_path.is_none() || thumb_path.is_none() {
            let video_names = build_video_candidate_filenames(&clean_key);
            let thumb_names = build_video_thumb_filenames(&clean_key);
            let base_dirs = [
                canonical_root.join("msg").join("video"),
                canonical_root.join("FileStorage").join("Video"),
            ];
            for base in &base_dirs {
                probe_video_pair_in_base(
                    &canonical_root,
                    base,
                    timestamp,
                    &video_names,
                    &thumb_names,
                    &mut video_path,
                    &mut thumb_path,
                );
                if video_path.is_some() && thumb_path.is_some() {
                    break;
                }
            }
        }

        if thumb_path.is_none() && is_safe_hex_md5(&clean_key) {
            thumb_path = self.probe_local_thumbnail_by_md5(&clean_key)?;
        }

        Ok((video_path, thumb_path))
    }

    /// 在 `source_account_dir` 规范化安全边界内只读探测文件附件（优先 `hardlink.db`，缺失按安全文件名回退 `msg/file` 与 `FileStorage/File`）。
    pub fn probe_local_file_attachment(
        &self,
        md5: Option<&str>,
        file_name: Option<&str>,
        timestamp: Option<i64>,
    ) -> Result<Option<PathBuf>, DbError> {
        let Some(source_root) = self.binding.source_account_dir.as_deref() else {
            return Ok(None);
        };
        let Ok(canonical_root) = fs::canonicalize(source_root) else {
            return Ok(None);
        };
        if !canonical_root.is_dir() {
            return Ok(None);
        }

        if let Some(clean_key) = normalize_safe_hex_key(md5) {
            let mut non_file_fallback: Option<PathBuf> = None;
            for att in self.resolve_hardlinks_by_md5(&clean_key)? {
                let Some(raw_path) = att.resolved_path.as_deref() else {
                    continue;
                };
                if !att.exists_locally {
                    continue;
                }
                let Some(verified) = verify_existing_file_within_root(&canonical_root, raw_path)
                else {
                    continue;
                };
                if att.category == AttachmentCategory::File {
                    return Ok(Some(verified));
                }
                if non_file_fallback.is_none() && !is_thumbnail_filename(&att.file_name) {
                    non_file_fallback = Some(verified);
                }
            }
            if non_file_fallback.is_some() {
                return Ok(non_file_fallback);
            }
        }

        let Some(safe_name) = sanitize_single_filename(file_name) else {
            return Ok(None);
        };
        let base_dirs = [
            canonical_root.join("msg").join("file"),
            canonical_root.join("FileStorage").join("File"),
        ];
        for base in &base_dirs {
            if let Some(found) =
                probe_single_file_in_base(&canonical_root, base, timestamp, safe_name)
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// 在 `source_account_dir` 安全边界内探测合并转发子媒体（`msg/attach/<md5(session_id)>/<YYYY-MM>/Rec/`
    /// 与 `FileStorage/MsgAttach/<md5(session_id)>/Rec/` 等目录）的原图与缩略图候选。
    pub fn probe_record_media_candidates(
        &self,
        session_id: &str,
        record_data_id: Option<&str>,
        media_md5: Option<&str>,
        thumb_md5: Option<&str>,
        timestamp: Option<i64>,
    ) -> Result<(Option<PathBuf>, Option<PathBuf>), DbError> {
        let keys = collect_safe_record_media_keys(record_data_id, media_md5, thumb_md5);
        if session_id.is_empty() || keys.is_empty() {
            return Ok((None, None));
        }
        let Some(source_root) = self.binding.source_account_dir.as_deref() else {
            return Ok((None, None));
        };
        let Ok(canonical_root) = fs::canonicalize(source_root) else {
            return Ok((None, None));
        };
        if !canonical_root.is_dir() {
            return Ok((None, None));
        }

        let (orig_names, thumb_names) = build_record_media_filenames(&keys);
        let sess_md5 = md5_hex(session_id.as_bytes());
        let sess_dirs = [
            canonical_root.join("msg").join("attach").join(&sess_md5),
            canonical_root
                .join("FileStorage")
                .join("MsgAttach")
                .join(&sess_md5),
        ];

        let mut original_path: Option<PathBuf> = None;
        let mut thumb_path: Option<PathBuf> = None;
        for sess_raw in &sess_dirs {
            probe_record_session_dir(
                &canonical_root,
                sess_raw,
                timestamp,
                &orig_names,
                &thumb_names,
                &mut original_path,
                &mut thumb_path,
            );
            if original_path.is_some() && thumb_path.is_some() {
                break;
            }
        }
        Ok((original_path, thumb_path))
    }

    fn collect_message_table_units(&self) -> Result<Vec<MessageTableUnit>, DbError> {
        let mut units = Vec::new();
        for (shard_file, shard_path) in &self.inventory.message_shards {
            let shard_units = self.with_cached_db(shard_path, |handle| {
                let mut out = Vec::new();
                for (lower_name, schema) in &handle.schemas {
                    if !lower_name.starts_with("msg_")
                        || schema
                            .find_column(&["local_type", "type", "msg_type"])
                            .is_none()
                    {
                        continue;
                    }
                    let shard_key = format!("{shard_file}::{}", schema.name);
                    out.push(MessageTableUnit {
                        shard_file: shard_file.clone(),
                        shard_path: shard_path.clone(),
                        table_name: schema.name.clone(),
                        shard_key,
                        schema: schema.clone(),
                    });
                }
                Ok(out)
            })?;
            units.extend(shard_units);
        }
        Ok(units)
    }

    fn resolve_session_for_msg_table(&self, table_name: &str) -> String {
        let suffix = table_name
            .strip_prefix("Msg_")
            .or_else(|| table_name.strip_prefix("msg_"))
            .unwrap_or(table_name)
            .to_ascii_lowercase();
        self.md5_to_session
            .get(&suffix)
            .cloned()
            .unwrap_or_else(|| format!("unknown:{suffix}"))
    }
}

const BUILTIN_SYSTEM_SESSION_IDS: &[&str] = &[
    "brandsessionholder",
    "brandservicesessionholder",
    "notifymessage",
    "filehelper",
    "weixin",
    "newsapp",
    "mphelper",
    "fmessage",
    "qmessage",
    "qqmail",
    "floatbottle",
    "medianote",
    "wa_app_kefu_message",
    "opencustomerservicemsg",
    "weixingame",
    "tmessage",
];

fn is_builtin_system_session(session_id: &str) -> bool {
    BUILTIN_SYSTEM_SESSION_IDS
        .iter()
        .any(|known| session_id.eq_ignore_ascii_case(known))
}

fn load_biz_types(inventory: &AccountDbInventory) -> Result<HashMap<String, i64>, DbError> {
    let mut biz_types = HashMap::new();
    let Some(contact_path) = &inventory.contact_db else {
        return Ok(biz_types);
    };
    let conn = open_readonly_sqlite(contact_path)?;
    let schemas = inspect_table_schemas(&conn)?;
    let Some(schema) = schemas.get("biz_info") else {
        return Ok(biz_types);
    };
    let Some(col_user) = schema.find_column(&["username", "user_name"]) else {
        return Ok(biz_types);
    };
    let Some(col_type) = schema.find_column(&["type", "biz_type"]) else {
        return Ok(biz_types);
    };

    let sql = format!(
        "SELECT {}, {} FROM {}",
        quote_ident(col_user),
        quote_ident(col_type),
        quote_ident(&schema.name),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let username = value_ref_to_string(row.get_ref(0)?).unwrap_or_default();
        let biz_type = value_ref_to_i64(row.get_ref(1)?);
        Ok((username, biz_type))
    })?;
    for row_res in rows {
        let (username, biz_type) = row_res?;
        if !username.is_empty()
            && let Some(bt) = biz_type
        {
            biz_types.insert(username, bt);
        }
    }
    Ok(biz_types)
}

fn query_head_image_from_schemas(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
    username: &str,
    fallback_md5: Option<&str>,
) -> Result<Option<HeadImageEntry>, DbError> {
    let Some(schema) = schemas.get("head_image").or_else(|| {
        schemas
            .values()
            .find(|s| s.name.to_ascii_lowercase().contains("head"))
    }) else {
        return Ok(None);
    };

    let Some(col_user) = schema.find_column(&["username", "user_name", "usrname"]) else {
        return Ok(None);
    };
    let Some(col_blob) =
        schema.find_column(&["image_buffer", "data", "head_img", "buffer", "image_data"])
    else {
        return Ok(None);
    };
    let col_md5 = schema.find_column(&["md5", "head_img_md5"]);
    let col_ts = schema.find_column(&["update_time", "create_time"]);

    let md5_expr = col_md5.map_or_else(|| "NULL".to_owned(), quote_ident);
    let ts_expr = col_ts.map_or_else(|| "NULL".to_owned(), quote_ident);

    let by_user_sql = format!(
        "SELECT {}, {md5_expr}, {}, {ts_expr} FROM {} WHERE {} = ?1 LIMIT 1",
        quote_ident(col_user),
        quote_ident(col_blob),
        quote_ident(&schema.name),
        quote_ident(col_user),
    );

    if let Some(entry) = run_single_head_image_query(conn, &by_user_sql, username, username)? {
        return Ok(Some(entry));
    }

    if let Some(md5_col) = col_md5
        && let Some(target_md5) = fallback_md5.map(str::trim).filter(|s| !s.is_empty())
    {
        let by_md5_sql = format!(
            "SELECT {}, {md5_expr}, {}, {ts_expr} FROM {} WHERE {} = ?1 LIMIT 1",
            quote_ident(col_user),
            quote_ident(col_blob),
            quote_ident(&schema.name),
            quote_ident(md5_col),
        );
        if let Some(entry) = run_single_head_image_query(conn, &by_md5_sql, target_md5, username)? {
            return Ok(Some(entry));
        }
    }

    Ok(None)
}

fn run_single_head_image_query(
    conn: &Connection,
    sql: &str,
    param: &str,
    default_username: &str,
) -> Result<Option<HeadImageEntry>, DbError> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([param])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let user = value_ref_to_string(row.get_ref(0)?).unwrap_or_else(|| default_username.to_owned());
    let md5 = value_ref_to_hex_or_string(row.get_ref(1)?);
    let bytes = value_ref_to_bytes(row.get_ref(2)?).unwrap_or_default();
    if bytes.is_empty() {
        return Ok(None);
    }
    let update_time = value_ref_to_i64(row.get_ref(3)?);
    Ok(Some(HeadImageEntry {
        username: user,
        md5,
        bytes,
        update_time,
    }))
}

#[derive(Default)]
struct SelfContactFields {
    nick_name: Option<String>,
    alias: Option<String>,
    remark: Option<String>,
    head_md5: Option<String>,
}

fn query_self_contact_fields(
    contact_db_path: &Path,
    wxid: &str,
) -> Result<SelfContactFields, DbError> {
    let conn = open_readonly_sqlite(contact_db_path)?;
    let schemas = inspect_table_schemas(&conn)?;
    let Some(schema) = schemas.get("contact") else {
        return Ok(SelfContactFields::default());
    };
    let Some(col_user) = schema.find_column(&["username", "user_name"]) else {
        return Ok(SelfContactFields::default());
    };
    let col_nick = schema.find_column(&["nick_name", "nickname"]);
    let col_alias = schema.find_column(&["alias"]);
    let col_remark = schema.find_column(&["remark"]);
    let col_md5 = schema.find_column(&["head_img_md5"]);

    let nick_expr = col_nick.map_or_else(|| "NULL".to_owned(), quote_ident);
    let alias_expr = col_alias.map_or_else(|| "NULL".to_owned(), quote_ident);
    let remark_expr = col_remark.map_or_else(|| "NULL".to_owned(), quote_ident);
    let md5_expr = col_md5.map_or_else(|| "NULL".to_owned(), quote_ident);

    let sql = format!(
        "SELECT {nick_expr}, {alias_expr}, {remark_expr}, {md5_expr} FROM {} WHERE {} = ?1 LIMIT 1",
        quote_ident(&schema.name),
        quote_ident(col_user),
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([wxid])?;
    let Some(row) = rows.next()? else {
        return Ok(SelfContactFields::default());
    };
    let nick_name = value_ref_to_string(row.get_ref(0)?)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let alias = value_ref_to_string(row.get_ref(1)?)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let remark = value_ref_to_string(row.get_ref(2)?)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let head_md5 = value_ref_to_string(row.get_ref(3)?)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Ok(SelfContactFields {
        nick_name,
        alias,
        remark,
        head_md5,
    })
}

/// 轻量只读读取已解密账号目录中本人的微信昵称、微信号与头像存在状态（不加载全量联系人，查完即释放连接）。
pub fn read_account_self_identity(
    db_dir: &Path,
    wxid: &str,
) -> Result<AccountSelfIdentity, DbError> {
    let trimmed_wxid = wxid.trim();
    if trimmed_wxid.is_empty() || !db_dir.is_dir() {
        return Ok(AccountSelfIdentity::default());
    }
    let paths = scan_shard_paths(db_dir)?;
    let fields = match paths.contact_db.as_deref() {
        Some(contact_path) => query_self_contact_fields(contact_path, trimmed_wxid)?,
        None => SelfContactFields::default(),
    };
    let display_name = fields
        .nick_name
        .clone()
        .or_else(|| fields.alias.clone())
        .or(fields.remark);
    let has_avatar = match paths.head_image_db.as_deref() {
        Some(head_path) => {
            let conn = open_readonly_sqlite(head_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            query_head_image_from_schemas(&conn, &schemas, trimmed_wxid, fields.head_md5.as_deref())?
                .is_some()
        }
        None => false,
    };
    Ok(AccountSelfIdentity {
        nick_name: fields.nick_name,
        alias: fields.alias,
        display_name,
        has_avatar,
    })
}

/// 轻量只读读取已解密账号目录中本人的本地头像缓存字节（查完立即关闭 `SQLite` 连接，绝不联网）。
pub fn read_account_self_avatar(
    db_dir: &Path,
    wxid: &str,
) -> Result<Option<HeadImageEntry>, DbError> {
    let trimmed_wxid = wxid.trim();
    if trimmed_wxid.is_empty() || !db_dir.is_dir() {
        return Ok(None);
    }
    let paths = scan_shard_paths(db_dir)?;
    let Some(head_path) = paths.head_image_db.as_deref() else {
        return Ok(None);
    };
    let fallback_md5 = match paths.contact_db.as_deref() {
        Some(contact_path) => query_self_contact_fields(contact_path, trimmed_wxid)?.head_md5,
        None => None,
    };
    let conn = open_readonly_sqlite(head_path)?;
    let schemas = inspect_table_schemas(&conn)?;
    query_head_image_from_schemas(&conn, &schemas, trimmed_wxid, fallback_md5.as_deref())
}

fn load_contacts(inventory: &AccountDbInventory) -> Result<BTreeMap<String, ContactInfo>, DbError> {
    let mut contacts = BTreeMap::new();
    let Some(contact_path) = &inventory.contact_db else {
        return Ok(contacts);
    };
    let conn = open_readonly_sqlite(contact_path)?;
    let schemas = inspect_table_schemas(&conn)?;

    for table_key in ["stranger", "contact"] {
        let Some(schema) = schemas.get(table_key) else {
            continue;
        };
        let Some(col_user) = schema.find_column(&["username", "user_name"]) else {
            continue;
        };
        let col_alias = schema.find_column(&["alias"]);
        let col_nick = schema.find_column(&["nick_name", "nickname"]);
        let col_remark = schema.find_column(&["remark"]);
        let col_head = schema.find_column(&["head_img_md5", "small_head_url"]);
        let col_flag = schema.find_column(&["flag"]);

        let alias_expr = col_alias.map_or_else(|| "NULL".to_owned(), quote_ident);
        let nick_expr = col_nick.map_or_else(|| "NULL".to_owned(), quote_ident);
        let remark_expr = col_remark.map_or_else(|| "NULL".to_owned(), quote_ident);
        let head_expr = col_head.map_or_else(|| "NULL".to_owned(), quote_ident);
        let flag_expr = col_flag.map_or_else(|| "0".to_owned(), quote_ident);

        let sql = format!(
            "SELECT {}, {alias_expr}, {nick_expr}, {remark_expr}, {head_expr}, {flag_expr} FROM {}",
            quote_ident(col_user),
            quote_ident(&schema.name),
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let username = value_ref_to_string(row.get_ref(0)?).unwrap_or_default();
            let alias = value_ref_to_string(row.get_ref(1)?).filter(|s| !s.is_empty());
            let nick_name = value_ref_to_string(row.get_ref(2)?).filter(|s| !s.is_empty());
            let remark = value_ref_to_string(row.get_ref(3)?).filter(|s| !s.is_empty());
            let head_img_md5 = value_ref_to_string(row.get_ref(4)?).filter(|s| !s.is_empty());
            let flag = value_ref_to_i64(row.get_ref(5)?).unwrap_or(0);
            Ok(ContactInfo {
                username,
                alias,
                nick_name,
                remark,
                head_img_md5,
                flag,
            })
        })?;
        for row_res in rows {
            let info = row_res?;
            if !info.username.is_empty() {
                contacts.insert(info.username.clone(), info);
            }
        }
    }

    Ok(contacts)
}

fn collect_session_usernames_from_schemas(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
) -> Result<Vec<String>, DbError> {
    let Some(schema) = schemas
        .get("sessiontable")
        .or_else(|| schemas.get("session"))
    else {
        return Ok(Vec::new());
    };
    let Some(col_user) = schema.find_column(&["username", "user_name", "talker"]) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        "SELECT {} FROM {}",
        quote_ident(col_user),
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(value_ref_to_string(row.get_ref(0)?).unwrap_or_default())
    })?;
    let mut out = Vec::new();
    for r in rows {
        let s = r?;
        if !s.is_empty() {
            out.push(s);
        }
    }
    Ok(out)
}

fn load_shard_name2id_from_schemas(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
) -> Result<HashMap<i64, String>, DbError> {
    let Some(schema) = schemas.get("name2id") else {
        return Ok(HashMap::new());
    };
    let Some(col_user) = schema.find_column(&["user_name", "username", "name"]) else {
        return Ok(HashMap::new());
    };
    let id_expr = schema
        .find_column(&["id", "row_id", "rowid"])
        .map_or_else(|| "rowid".to_owned(), quote_ident);

    let sql = format!(
        "SELECT {id_expr}, {} FROM {}",
        quote_ident(col_user),
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let id = value_ref_to_i64(row.get_ref(0)?).unwrap_or(-1);
        let user = value_ref_to_string(row.get_ref(1)?).unwrap_or_default();
        Ok((id, user))
    })?;

    let mut map = HashMap::new();
    for r in rows {
        let (id, user) = r?;
        if id >= 0 && !user.is_empty() {
            map.insert(id, user);
        }
    }
    Ok(map)
}

struct MsgSelectColumns {
    sql_select: String,
    ts_col: String,
    local_id_col: String,
}

fn build_msg_select_columns(schema: &TableSchema) -> Result<MsgSelectColumns, DbError> {
    let local_id_col = schema
        .find_column(&["local_id", "localid", "id"])
        .map_or_else(|| "rowid".to_owned(), quote_ident);
    let server_id_col = schema
        .find_column(&["server_id", "serverid", "msgsvrid"])
        .map_or_else(|| "0".to_owned(), quote_ident);
    let type_col = schema
        .find_column(&["local_type", "type", "msg_type"])
        .ok_or_else(|| DbError::SchemaMismatch {
            db: schema.name.clone(),
            detail: "缺少 local_type/type 列".to_owned(),
        })?;
    let ts_col = schema
        .find_column(&["create_time", "timestamp", "createtime"])
        .map_or_else(|| "0".to_owned(), quote_ident);
    let sender_id_col = schema
        .find_column(&["real_sender_id", "sender_id", "talker"])
        .map_or_else(|| "NULL".to_owned(), quote_ident);
    let content_col = schema
        .find_column(&["message_content", "compress_content", "content", "str_content"])
        .map_or_else(|| "''".to_owned(), quote_ident);
    let compress_col = schema
        .find_column(&["WCDB_CT_message_content", "compress_flag", "compress_type"])
        .map_or_else(|| "0".to_owned(), quote_ident);
    let packed_col = schema
        .find_column(&["packed_info_data", "extra_buffer"])
        .map_or_else(|| "NULL".to_owned(), quote_ident);
    let is_sender_col = schema
        .find_column(&["is_sender", "is_self"])
        .map_or_else(|| "NULL".to_owned(), quote_ident);

    let sql_select = format!(
        "{local_id_col}, {server_id_col}, {}, {ts_col}, {sender_id_col}, {content_col}, {compress_col}, {packed_col}, {is_sender_col}",
        quote_ident(type_col)
    );
    Ok(MsgSelectColumns {
        sql_select,
        ts_col,
        local_id_col,
    })
}

#[allow(clippy::too_many_arguments)]
fn query_session_rows(
    conn: &Connection,
    shard_file: &str,
    schema: &TableSchema,
    session_id: &str,
    cursor: Option<&TimelineCursor>,
    limit: usize,
    descending: bool,
    name2id: &HashMap<i64, String>,
    contacts: &BTreeMap<String, ContactInfo>,
    self_wxid: &str,
    self_display_name: &str,
) -> Result<Vec<RichMessageRecord>, DbError> {
    let cols = build_msg_select_columns(schema)?;
    let shard_key = format!("{shard_file}::{}", schema.name);
    let (where_clause, params_vec) = match cursor {
        Some(c) if descending => {
            let include_same_key = c
                .shard
                .as_deref()
                .is_some_and(|cs| shard_key.as_str() < cs);
            let lid_cmp = if include_same_key { "<=" } else { "<" };
            (
                format!(
                    "WHERE ({} < ?1) OR ({} = ?1 AND {} {lid_cmp} ?2)",
                    cols.ts_col, cols.ts_col, cols.local_id_col
                ),
                vec![c.timestamp, c.local_id],
            )
        }
        Some(c) => {
            let include_same_key = c
                .shard
                .as_deref()
                .is_some_and(|cs| shard_key.as_str() > cs);
            let lid_cmp = if include_same_key { ">=" } else { ">" };
            (
                format!(
                    "WHERE ({} > ?1) OR ({} = ?1 AND {} {lid_cmp} ?2)",
                    cols.ts_col, cols.ts_col, cols.local_id_col
                ),
                vec![c.timestamp, c.local_id],
            )
        }
        None => (String::new(), Vec::new()),
    };

    execute_session_msg_query(
        conn,
        &shard_key,
        schema,
        &cols,
        session_id,
        &where_clause,
        &params_vec,
        limit,
        descending,
        name2id,
        contacts,
        self_wxid,
        self_display_name,
    )
}

#[allow(clippy::too_many_arguments)]
fn query_session_around_side(
    conn: &Connection,
    shard_key: &str,
    schema: &TableSchema,
    session_id: &str,
    anchor: &TimelineCursor,
    include_eq: bool,
    descending: bool,
    limit: usize,
    name2id: &HashMap<i64, String>,
    contacts: &BTreeMap<String, ContactInfo>,
    self_wxid: &str,
    self_display_name: &str,
) -> Result<Vec<RichMessageRecord>, DbError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let cols = build_msg_select_columns(schema)?;
    let (ts_cmp, lid_cmp) = match (descending, include_eq) {
        (true, true) => ("<", "<="),
        (true, false) => ("<", "<"),
        (false, true) => (">", ">="),
        (false, false) => (">", ">"),
    };
    let where_clause = format!(
        "WHERE ({} {ts_cmp} ?1) OR ({} = ?1 AND {} {lid_cmp} ?2)",
        cols.ts_col, cols.ts_col, cols.local_id_col
    );
    let params_vec = [anchor.timestamp, anchor.local_id];

    execute_session_msg_query(
        conn,
        shard_key,
        schema,
        &cols,
        session_id,
        &where_clause,
        &params_vec,
        limit,
        descending,
        name2id,
        contacts,
        self_wxid,
        self_display_name,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_session_msg_query(
    conn: &Connection,
    shard_key: &str,
    schema: &TableSchema,
    cols: &MsgSelectColumns,
    session_id: &str,
    where_clause: &str,
    params_vec: &[i64],
    limit: usize,
    descending: bool,
    name2id: &HashMap<i64, String>,
    contacts: &BTreeMap<String, ContactInfo>,
    self_wxid: &str,
    self_display_name: &str,
) -> Result<Vec<RichMessageRecord>, DbError> {
    let order_dir = if descending { "DESC" } else { "ASC" };
    let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
    let sql = format!(
        "SELECT {} FROM {} {where_clause} ORDER BY {} {order_dir}, {} {order_dir} LIMIT {limit_i64}",
        cols.sql_select,
        quote_ident(&schema.name),
        cols.ts_col,
        cols.local_id_col
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params_vec.iter()), |row| {
        parse_msg_row(
            row,
            shard_key,
            session_id,
            name2id,
            contacts,
            self_wxid,
            self_display_name,
        )
    })?;

    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

#[allow(clippy::too_many_arguments)]
fn query_cursor_rows(
    conn: &Connection,
    unit: &MessageTableUnit,
    session_id: &str,
    min_local_id: Option<i64>,
    limit: usize,
    name2id: &HashMap<i64, String>,
    contacts: &BTreeMap<String, ContactInfo>,
    self_wxid: &str,
    self_display_name: &str,
) -> Result<Vec<RichMessageRecord>, DbError> {
    let cols = build_msg_select_columns(&unit.schema)?;
    let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
    let (where_clause, params_vec) = match min_local_id {
        Some(min_id) => (format!("WHERE {} > ?1", cols.local_id_col), vec![min_id]),
        None => (String::new(), Vec::new()),
    };

    let sql = format!(
        "SELECT {} FROM {} {where_clause} ORDER BY {} ASC LIMIT {limit_i64}",
        cols.sql_select,
        quote_ident(&unit.table_name),
        cols.local_id_col
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params_vec.iter()), |row| {
        parse_msg_row(
            row,
            &unit.shard_key,
            session_id,
            name2id,
            contacts,
            self_wxid,
            self_display_name,
        )
    })?;

    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

fn parse_msg_row(
    row: &Row<'_>,
    shard_key: &str,
    session_id: &str,
    name2id: &HashMap<i64, String>,
    contacts: &BTreeMap<String, ContactInfo>,
    self_wxid: &str,
    self_display_name: &str,
) -> rusqlite::Result<RichMessageRecord> {
    let local_id = value_ref_to_i64(row.get_ref(0)?).unwrap_or(0);
    let server_id = value_ref_to_i64(row.get_ref(1)?).unwrap_or(0);
    let full_local_type = value_ref_to_i64(row.get_ref(2)?).unwrap_or(0);
    let timestamp = value_ref_to_i64(row.get_ref(3)?).unwrap_or(0);
    let sender_ref = row.get_ref(4)?;
    let raw_payload = value_ref_to_bytes(row.get_ref(5)?).unwrap_or_default();
    let compress_flag =
        i32::try_from(value_ref_to_i64(row.get_ref(6)?).unwrap_or(0)).unwrap_or(0);
    let packed_info_data = value_ref_to_bytes(row.get_ref(7)?);
    let explicit_is_self = value_ref_to_i64(row.get_ref(8)?).map(|v| v != 0);

    let is_group = session_id.ends_with("@chatroom");
    let decoded = parse_message_payload(
        full_local_type,
        &raw_payload,
        compress_flag,
        packed_info_data.as_deref(),
        is_group,
    );

    let mut sender_id = match sender_ref {
        ValueRef::Integer(id) => name2id
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("id:{id}")),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    };
    if sender_id.is_empty()
        && let Some(prefix) = &decoded.group_sender_prefix
    {
        sender_id.clone_from(prefix);
    }
    if sender_id.is_empty() {
        if explicit_is_self == Some(true) {
            self_wxid.clone_into(&mut sender_id);
        } else if !is_group {
            session_id.clone_into(&mut sender_id);
        }
    }

    let is_self = explicit_is_self.unwrap_or_else(|| sender_id == self_wxid);
    let sender_name = contacts
        .get(&sender_id)
        .map(|c| c.display_name().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if is_self && !self_display_name.is_empty() {
                self_display_name.to_owned()
            } else {
                sender_id.clone()
            }
        });

    Ok(RichMessageRecord {
        record: MessageRecord {
            local_id,
            server_id,
            session_id: session_id.to_owned(),
            sender_id,
            sender_name,
            is_self,
            timestamp,
            kind: decoded.kind,
            text: decoded.text,
        },
        shard: shard_key.to_owned(),
        raw_type: decoded.raw_type,
        full_local_type,
        compress_flag,
        was_zstd_compressed: decoded.was_zstd_compressed,
        content: decoded.content,
    })
}

fn is_voice_table(schema: &TableSchema) -> bool {
    let lower = schema.name.to_ascii_lowercase();
    (lower == "voiceinfo" || lower.contains("voice"))
        && schema
            .find_column(&["voice_data", "data", "voice_blob", "silk_data"])
            .is_some()
}

fn scan_voice_table(
    conn: &Connection,
    shard_name: &str,
    schema: &TableSchema,
    name2id: &HashMap<i64, String>,
) -> Result<Vec<VoiceBlobEntry>, DbError> {
    let Some(col_data) = schema.find_column(&["voice_data", "data", "voice_blob", "silk_data"])
    else {
        return Ok(Vec::new());
    };
    let col_chat = schema.find_column(&["chat_name", "chat_name_id", "session_id"]);
    let col_local = schema.find_column(&["local_id", "msg_local_id"]);
    let col_server = schema.find_column(&["server_id", "svr_id", "msgsvrid"]);
    let col_ts = schema.find_column(&["create_time", "timestamp"]);

    let chat_expr = col_chat.map_or_else(|| "NULL".to_owned(), quote_ident);
    let local_expr = col_local.map_or_else(|| "NULL".to_owned(), quote_ident);
    let server_expr = col_server.map_or_else(|| "NULL".to_owned(), quote_ident);
    let ts_expr = col_ts.map_or_else(|| "0".to_owned(), quote_ident);

    let sql = format!(
        "SELECT {chat_expr}, {local_expr}, {server_expr}, {ts_expr}, {} FROM {}",
        quote_ident(col_data),
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let chat_name = match row.get_ref(0)? {
            ValueRef::Integer(id) => name2id.get(&id).cloned(),
            ValueRef::Text(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        };
        let local_id = value_ref_to_i64(row.get_ref(1)?);
        let server_id = value_ref_to_i64(row.get_ref(2)?);
        let create_time = value_ref_to_i64(row.get_ref(3)?).unwrap_or(0);
        let blob = value_ref_to_bytes(row.get_ref(4)?).unwrap_or_default();
        let is_silk_v3 = is_silk_v3_bytes(&blob);
        Ok(VoiceBlobEntry {
            shard: shard_name.to_owned(),
            chat_name,
            local_id,
            server_id,
            create_time,
            byte_len: blob.len(),
            is_silk_v3,
        })
    })?;

    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

fn push_param(params: &mut Vec<Value>, val: Value) -> usize {
    params.push(val);
    params.len()
}

fn find_voice_blob_in_table(
    conn: &Connection,
    schema: &TableSchema,
    name2id: &HashMap<i64, String>,
    session_id: Option<&str>,
    local_id: Option<i64>,
    server_id: Option<i64>,
) -> Result<Option<Vec<u8>>, DbError> {
    let Some(col_data) = schema.find_column(&["voice_data", "data", "voice_blob", "silk_data"])
    else {
        return Ok(None);
    };
    let col_chat = schema.find_column(&["chat_name", "chat_name_id", "session_id"]);
    let col_local = schema.find_column(&["local_id", "msg_local_id"]);
    let col_server = schema.find_column(&["server_id", "svr_id", "msgsvrid"]);

    let mut conditions: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    if let Some(want_svr) = server_id {
        let Some(col) = col_server else {
            return Ok(None);
        };
        let q_col = quote_ident(col);
        let p_int = push_param(&mut params, Value::Integer(want_svr));
        let p_txt = push_param(&mut params, Value::Text(want_svr.to_string()));
        conditions.push(format!("({q_col} = ?{p_int} OR {q_col} = ?{p_txt})"));
    }

    if let Some(want_local) = local_id {
        let Some(col) = col_local else {
            return Ok(None);
        };
        let q_col = quote_ident(col);
        let p_int = push_param(&mut params, Value::Integer(want_local));
        let p_txt = push_param(&mut params, Value::Text(want_local.to_string()));
        conditions.push(format!("({q_col} = ?{p_int} OR {q_col} = ?{p_txt})"));
    }

    if let Some(want_session) = session_id {
        let Some(col) = col_chat else {
            return Ok(None);
        };
        let q_col = quote_ident(col);
        let session_md5 = md5_hex(want_session.as_bytes());
        let p_sess = push_param(&mut params, Value::Text(want_session.to_owned()));
        let p_md5 = push_param(&mut params, Value::Text(session_md5.clone()));

        let mut matching_ids: Vec<i64> = name2id
            .iter()
            .filter_map(|(&id, name)| {
                (name == want_session || name == &session_md5).then_some(id)
            })
            .collect();
        matching_ids.sort_unstable();

        let text_branch = format!(
            "(({q_col} = ?{p_sess} OR {q_col} = ?{p_md5}) AND typeof({q_col}) = 'text')"
        );
        if matching_ids.is_empty() {
            conditions.push(text_branch);
        } else {
            let mut id_placeholders = Vec::with_capacity(matching_ids.len());
            for id in matching_ids {
                let p_id = push_param(&mut params, Value::Integer(id));
                id_placeholders.push(format!("?{p_id}"));
            }
            let int_branch = format!(
                "({q_col} IN ({}) AND typeof({q_col}) = 'integer')",
                id_placeholders.join(", ")
            );
            conditions.push(format!("({text_branch} OR {int_branch})"));
        }
    }

    let q_data = quote_ident(col_data);
    conditions.push(format!("{q_data} IS NOT NULL AND length({q_data}) > 0"));

    let sql = format!(
        "SELECT {q_data} FROM {} WHERE {} LIMIT 1",
        quote_ident(&schema.name),
        conditions.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let bytes = value_ref_to_bytes(row.get_ref(0)?).filter(|b| !b.is_empty());
    Ok(bytes)
}

#[must_use]
fn is_silk_v3_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(SILK_HEADER_V3) || bytes.starts_with(SILK_HEADER_WECHAT)
}

fn load_dir2id(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
) -> Result<HashMap<i64, String>, DbError> {
    let mut map = HashMap::new();
    let Some(schema) = schemas.get("dir2id") else {
        return Ok(map);
    };
    let Some(col_dir) = schema.find_column(&["username", "dir_name", "path", "dir"]) else {
        return Ok(map);
    };
    let id_expr = schema
        .find_column(&["id", "dir_id", "rowid"])
        .map_or_else(|| "rowid".to_owned(), quote_ident);
    let sql = format!(
        "SELECT {id_expr}, {} FROM {}",
        quote_ident(col_dir),
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let id = value_ref_to_i64(row.get_ref(0)?).unwrap_or(-1);
        let dir = value_ref_to_string(row.get_ref(1)?).unwrap_or_default();
        Ok((id, dir))
    })?;
    for r in rows {
        let (id, dir) = r?;
        if id >= 0 && !dir.is_empty() {
            map.insert(id, dir.replace('\\', "/"));
        }
    }
    Ok(map)
}

fn classify_hardlink_table(table_name: &str) -> Option<AttachmentCategory> {
    let lower = table_name.to_ascii_lowercase();
    if lower.contains("image_hardlink") {
        Some(AttachmentCategory::Image)
    } else if lower.contains("video_hardlink") {
        Some(AttachmentCategory::Video)
    } else if lower.contains("file_hardlink") {
        Some(AttachmentCategory::File)
    } else if lower == "hardlink" || lower.contains("hardlink_info") {
        Some(AttachmentCategory::Other)
    } else {
        None
    }
}

fn query_hardlink_table_rows(
    conn: &Connection,
    schema: &TableSchema,
    category: AttachmentCategory,
    dir2id: &HashMap<i64, String>,
    md5_filter: Option<&str>,
) -> Result<Vec<RawHardlinkRow>, DbError> {
    let col_md5 = schema.find_column(&["md5"]);
    if md5_filter.is_some() && col_md5.is_none() {
        return Ok(Vec::new());
    }
    let col_name = schema.find_column(&["file_name", "filename", "name"]);
    let col_size = schema.find_column(&["file_size", "size"]);
    let col_dir1 = schema.find_column(&["dir1"]);
    let col_dir2 = schema.find_column(&["dir2"]);
    let col_rel = schema.find_column(&["relative_path", "file_path", "path"]);

    let md5_expr = col_md5.map_or_else(|| "NULL".to_owned(), quote_ident);
    let name_expr = col_name.map_or_else(|| "''".to_owned(), quote_ident);
    let size_expr = col_size.map_or_else(|| "NULL".to_owned(), quote_ident);
    let dir1_expr = col_dir1.map_or_else(|| "NULL".to_owned(), quote_ident);
    let dir2_expr = col_dir2.map_or_else(|| "NULL".to_owned(), quote_ident);
    let rel_expr = col_rel.map_or_else(|| "NULL".to_owned(), quote_ident);

    let mut params: Vec<Value> = Vec::new();
    let where_clause = if let (Some(target_lower), Some(md5_col)) = (md5_filter, col_md5) {
        let q_md5 = quote_ident(md5_col);
        let p_lower = push_param(&mut params, Value::Text(target_lower.to_owned()));
        let p_upper = push_param(&mut params, Value::Text(target_lower.to_ascii_uppercase()));
        if let Some(raw_16) = decode_md5_hex_16(target_lower) {
            let p_blob = push_param(&mut params, Value::Blob(raw_16.to_vec()));
            format!(
                " WHERE ({q_md5} = ?{p_lower} OR {q_md5} = ?{p_upper} OR ({q_md5} = ?{p_lower} COLLATE NOCASE) OR {q_md5} = ?{p_blob} OR (typeof({q_md5}) = 'blob' AND lower(trim(CAST({q_md5} AS TEXT))) = ?{p_lower}) OR (typeof({q_md5}) = 'text' AND lower(trim({q_md5})) = ?{p_lower}))"
            )
        } else {
            format!(
                " WHERE ({q_md5} = ?{p_lower} OR {q_md5} = ?{p_upper} OR ({q_md5} = ?{p_lower} COLLATE NOCASE) OR (typeof({q_md5}) = 'blob' AND lower(trim(CAST({q_md5} AS TEXT))) = ?{p_lower}) OR (typeof({q_md5}) = 'text' AND lower(trim({q_md5})) = ?{p_lower}))"
            )
        }
    } else {
        String::new()
    };

    let sql = format!(
        "SELECT {md5_expr}, {name_expr}, {size_expr}, {dir1_expr}, {dir2_expr}, {rel_expr} FROM {}{where_clause}",
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        let md5 = value_ref_to_hex_or_string(row.get_ref(0)?)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let file_name = value_ref_to_string(row.get_ref(1)?).unwrap_or_default();
        let file_size = value_ref_to_i64(row.get_ref(2)?).and_then(|v| u64::try_from(v).ok());
        let dir1 = resolve_dir_ref(row.get_ref(3)?, dir2id);
        let dir2 = resolve_dir_ref(row.get_ref(4)?, dir2id);
        let explicit_rel = value_ref_to_string(row.get_ref(5)?);
        Ok(RawHardlinkRow {
            category,
            md5,
            file_name,
            file_size,
            dir1,
            dir2,
            explicit_rel,
        })
    })?;

    let mut out = Vec::new();
    for r in rows {
        let row = r?;
        if let Some(target_lower) = md5_filter
            && row.md5 != target_lower
        {
            continue;
        }
        out.push(row);
    }
    Ok(out)
}

fn materialize_hardlink_attachments(
    raw_rows: Vec<RawHardlinkRow>,
    source_account_dir: Option<&Path>,
) -> Vec<HardlinkAttachment> {
    let mut results = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        let mut relative_path = compose_relative_path(
            row.explicit_rel.as_deref(),
            row.dir1.as_deref(),
            row.dir2.as_deref(),
            &row.file_name,
        );
        if relative_path.is_empty() && row.md5.is_empty() {
            continue;
        }
        let (mut resolved_path, mut exists_locally) =
            resolve_local_attachment_path(source_account_dir, &relative_path);

        if !exists_locally
            && resolved_path.is_some()
            && let Some(root) = source_account_dir
        {
            for candidate_rel in build_wechat4_hardlink_candidates(
                row.category,
                row.explicit_rel.as_deref(),
                row.dir1.as_deref(),
                row.dir2.as_deref(),
                &row.file_name,
                &relative_path,
            ) {
                let (cand_resolved, cand_exists) =
                    resolve_local_attachment_path(Some(root), &candidate_rel);
                if cand_exists && cand_resolved.is_some() {
                    relative_path = candidate_rel;
                    resolved_path = cand_resolved;
                    exists_locally = true;
                    break;
                }
            }
        }

        results.push(HardlinkAttachment {
            category: row.category,
            md5: row.md5,
            file_name: row.file_name,
            relative_path,
            resolved_path,
            exists_locally,
            file_size: row.file_size,
        });
    }

    results.sort_by(|a, b| {
        a.relative_path
            .cmp(&b.relative_path)
            .then_with(|| a.md5.cmp(&b.md5))
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    results
}

fn clean_hardlink_segment(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.starts_with('/') || s.starts_with('\\') || s.contains(':') {
        return None;
    }
    let normalized = s.replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn push_unique_candidate(candidates: &mut Vec<String>, direct_rel: &str, candidate: String) {
    if !candidate.is_empty()
        && candidate != direct_rel
        && !candidates.iter().any(|existing| existing == &candidate)
    {
        candidates.push(candidate);
    }
}

fn push_image_wechat4_candidates(
    candidates: &mut Vec<String>,
    direct_rel: &str,
    d1: Option<&str>,
    d2: Option<&str>,
    file_name: &str,
) {
    match (d1, d2) {
        (Some(a), Some(b)) => {
            push_unique_candidate(
                candidates,
                direct_rel,
                format!("msg/attach/{a}/{b}/Img/{file_name}"),
            );
            push_unique_candidate(
                candidates,
                direct_rel,
                format!("msg/attach/{a}/{b}/{file_name}"),
            );
        }
        (Some(d), None) | (None, Some(d)) => {
            push_unique_candidate(candidates, direct_rel, format!("msg/attach/{d}/Img/{file_name}"));
            push_unique_candidate(candidates, direct_rel, format!("msg/attach/{d}/{file_name}"));
        }
        (None, None) => {
            push_unique_candidate(candidates, direct_rel, format!("msg/attach/Img/{file_name}"));
            push_unique_candidate(candidates, direct_rel, format!("msg/attach/{file_name}"));
        }
    }
}

fn push_prefixed_wechat4_candidates(
    candidates: &mut Vec<String>,
    direct_rel: &str,
    prefix: &str,
    d1: Option<&str>,
    d2: Option<&str>,
    file_name: &str,
) {
    match (d1, d2) {
        (Some(a), Some(b)) => {
            push_unique_candidate(candidates, direct_rel, format!("{prefix}/{a}/{file_name}"));
            push_unique_candidate(candidates, direct_rel, format!("{prefix}/{b}/{file_name}"));
            push_unique_candidate(
                candidates,
                direct_rel,
                format!("{prefix}/{a}/{b}/{file_name}"),
            );
        }
        (Some(d), None) | (None, Some(d)) => {
            push_unique_candidate(candidates, direct_rel, format!("{prefix}/{d}/{file_name}"));
        }
        (None, None) => {
            push_unique_candidate(candidates, direct_rel, format!("{prefix}/{file_name}"));
        }
    }
}

fn build_wechat4_hardlink_candidates(
    category: AttachmentCategory,
    explicit_rel: Option<&str>,
    dir1: Option<&str>,
    dir2: Option<&str>,
    file_name: &str,
    direct_rel: &str,
) -> Vec<String> {
    let Some(clean_name) = clean_hardlink_segment(Some(file_name)) else {
        return Vec::new();
    };
    let d1 = clean_hardlink_segment(dir1);
    let d2 = clean_hardlink_segment(dir2);
    let explicit = clean_hardlink_segment(explicit_rel);

    let mut candidates = Vec::new();
    match category {
        AttachmentCategory::Image => {
            push_image_wechat4_candidates(
                &mut candidates,
                direct_rel,
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
            if d1.is_none()
                && d2.is_none()
                && let Some(rel) = explicit.as_deref()
            {
                push_unique_candidate(&mut candidates, direct_rel, format!("msg/attach/{rel}"));
            }
        }
        AttachmentCategory::File => {
            push_prefixed_wechat4_candidates(
                &mut candidates,
                direct_rel,
                "msg/file",
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
            if d1.is_none()
                && d2.is_none()
                && let Some(rel) = explicit.as_deref()
            {
                push_unique_candidate(&mut candidates, direct_rel, format!("msg/file/{rel}"));
            }
        }
        AttachmentCategory::Video => {
            push_prefixed_wechat4_candidates(
                &mut candidates,
                direct_rel,
                "msg/video",
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
            if d1.is_none()
                && d2.is_none()
                && let Some(rel) = explicit.as_deref()
            {
                push_unique_candidate(&mut candidates, direct_rel, format!("msg/video/{rel}"));
            }
        }
        AttachmentCategory::Other => {
            push_image_wechat4_candidates(
                &mut candidates,
                direct_rel,
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
            push_prefixed_wechat4_candidates(
                &mut candidates,
                direct_rel,
                "msg/file",
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
            push_prefixed_wechat4_candidates(
                &mut candidates,
                direct_rel,
                "msg/video",
                d1.as_deref(),
                d2.as_deref(),
                &clean_name,
            );
        }
    }
    candidates
}

fn decode_md5_hex_16(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    let (chunks, _) = hex.as_bytes().as_chunks::<2>();
    for (idx, chunk) in chunks.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[idx] = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_safe_hex_md5(md5: &str) -> bool {
    !md5.is_empty() && md5.len() <= 64 && md5.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_thumbnail_filename(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    let stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    stem.ends_with("_t")
        || stem.ends_with("_thumb")
        || Path::new(stem)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("t"))
        || stem.ends_with("-t")
        || stem.ends_with("_thum")
}

fn is_path_within_root(canonical_root: &Path, candidate: &Path) -> bool {
    let Ok(resolved) = fs::canonicalize(candidate) else {
        return false;
    };
    resolved.starts_with(canonical_root)
}

fn verify_existing_file_within_root(canonical_root: &Path, candidate: &Path) -> Option<PathBuf> {
    if fs::symlink_metadata(candidate).is_err() {
        return None;
    }
    let Ok(resolved) = fs::canonicalize(candidate) else {
        return None;
    };
    if !resolved.starts_with(canonical_root) || resolved == canonical_root {
        return None;
    }
    let is_file = fs::metadata(&resolved).is_ok_and(|meta| meta.is_file());
    is_file.then_some(resolved)
}

fn push_thumbnail_variants(out: &mut Vec<String>, stem: &str) {
    for suffix in ["_t.dat", "_thumb.dat", "_t.jpg", "_t.jpeg", "_t.png", "_t.webp"] {
        let name = format!("{stem}{suffix}");
        if !out.iter().any(|existing| existing == &name) {
            out.push(name);
        }
    }
}

fn strip_image_size_suffix(stem: &str) -> Option<&str> {
    let bytes = stem.as_bytes();
    if bytes.len() > 2 && bytes[bytes.len() - 2] == b'_' {
        let last = bytes[bytes.len() - 1];
        if matches!(last, b'h' | b'H' | b'c' | b'C') {
            return Some(&stem[..stem.len() - 2]);
        }
    }
    None
}

fn probe_sibling_thumbnails(
    canonical_root: &Path,
    parent: &Path,
    anchor_path: &Path,
    target_md5: &str,
) -> Option<PathBuf> {
    let mut candidate_names: Vec<String> = Vec::new();
    if let Some(stem) = anchor_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\', '\0']))
        && !is_thumbnail_filename(stem)
    {
        push_thumbnail_variants(&mut candidate_names, stem);
        if let Some(base_stem) = strip_image_size_suffix(stem)
            && !base_stem.is_empty()
            && !is_thumbnail_filename(base_stem)
        {
            push_thumbnail_variants(&mut candidate_names, base_stem);
        }
    }
    push_thumbnail_variants(&mut candidate_names, target_md5);

    for name in candidate_names {
        let candidate = parent.join(&name);
        if let Some(verified) = verify_existing_file_within_root(canonical_root, &candidate) {
            return Some(verified);
        }
    }
    None
}

fn probe_image_pair_in_month_dir(
    canonical_root: &Path,
    month_dir: &Path,
    orig_names: &[String],
    thumb_names: &[String],
    original_path: &mut Option<PathBuf>,
    thumb_path: &mut Option<PathBuf>,
) {
    let Ok(canonical_month) = fs::canonicalize(month_dir) else {
        return;
    };
    if !canonical_month.starts_with(canonical_root)
        || canonical_month == canonical_root
        || !canonical_month.is_dir()
    {
        return;
    }

    let img_sub = canonical_month.join("Img");
    if let Ok(canonical_img) = fs::canonicalize(&img_sub)
        && canonical_img.starts_with(canonical_root)
        && canonical_img != canonical_root
        && canonical_img.is_dir()
    {
        probe_image_pair_in_dir(
            canonical_root,
            &canonical_img,
            orig_names,
            thumb_names,
            original_path,
            thumb_path,
        );
        if original_path.is_some() && thumb_path.is_some() {
            return;
        }
    }

    probe_image_pair_in_dir(
        canonical_root,
        &canonical_month,
        orig_names,
        thumb_names,
        original_path,
        thumb_path,
    );
}

fn probe_image_pair_in_dir(
    canonical_root: &Path,
    canonical_dir: &Path,
    orig_names: &[String],
    thumb_names: &[String],
    original_path: &mut Option<PathBuf>,
    thumb_path: &mut Option<PathBuf>,
) {
    if original_path.is_none() {
        for name in orig_names {
            let candidate = canonical_dir.join(name);
            if let Some(verified) = verify_existing_file_within_root(canonical_root, &candidate) {
                *original_path = Some(verified);
                break;
            }
        }
    }
    if thumb_path.is_none() {
        for name in thumb_names {
            let candidate = canonical_dir.join(name);
            if let Some(verified) = verify_existing_file_within_root(canonical_root, &candidate) {
                *thumb_path = Some(verified);
                break;
            }
        }
    }
}

fn candidate_year_months_from_timestamp(timestamp_sec: i64) -> [String; 3] {
    let secs = if timestamp_sec > 100_000_000_000 {
        timestamp_sec / 1000
    } else {
        timestamp_sec
    };
    let local_secs = secs.saturating_add(8 * 3600);
    let days = local_secs.div_euclid(86_400);
    let (year, month) = civil_year_month_from_days(days);
    let (prev_y, prev_m) = if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    };
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    [
        format!("{year:04}-{month:02}"),
        format!("{prev_y:04}-{prev_m:02}"),
        format!("{next_y:04}-{next_m:02}"),
    ]
}

fn civil_year_month_from_days(days_since_epoch: i64) -> (i64, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = u32::try_from(m).unwrap_or(1);
    (year, month)
}

fn probe_thumbnail_in_standard_dirs(canonical_root: &Path, target_md5: &str) -> Option<PathBuf> {
    let preferred_names = [
        format!("{target_md5}_t.dat"),
        format!("{target_md5}_thumb.dat"),
        format!("{target_md5}_t.jpg"),
        format!("{target_md5}_t.jpeg"),
        format!("{target_md5}_t.png"),
        format!("{target_md5}_t.webp"),
    ];

    let mut matches: Vec<(usize, PathBuf)> = Vec::new();
    for rel_dir in STANDARD_THUMB_SUBDIRS {
        let mut dir_path = canonical_root.to_path_buf();
        for seg in rel_dir.split('/') {
            dir_path.push(seg);
        }
        let Ok(canonical_sub) = fs::canonicalize(&dir_path) else {
            continue;
        };
        if !canonical_sub.starts_with(canonical_root) || !canonical_sub.is_dir() {
            continue;
        }

        for entry in WalkDir::new(&canonical_sub)
            .max_depth(5)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| is_path_within_root(canonical_root, e.path()))
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(file_name) = entry.file_name().to_str() else {
                continue;
            };
            let lower = file_name.to_ascii_lowercase();
            let Some(rank) = preferred_names.iter().position(|want| want == &lower) else {
                continue;
            };
            if let Some(verified) = verify_existing_file_within_root(canonical_root, entry.path()) {
                matches.push((rank, verified));
            }
        }
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().next().map(|(_, p)| p)
}

fn resolve_dir_ref(val: ValueRef<'_>, dir2id: &HashMap<i64, String>) -> Option<String> {
    match val {
        ValueRef::Integer(id) => dir2id.get(&id).cloned(),
        ValueRef::Text(b) => {
            let s = String::from_utf8_lossy(b).trim().replace('\\', "/");
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    }
}

fn compose_relative_path(
    explicit_rel: Option<&str>,
    dir1: Option<&str>,
    dir2: Option<&str>,
    file_name: &str,
) -> String {
    if let Some(rel) = explicit_rel.map(str::trim).filter(|s| !s.is_empty()) {
        if rel.starts_with('/') || rel.starts_with('\\') || rel.contains(':') {
            return rel.to_owned();
        }
        return rel.replace('\\', "/");
    }
    let mut parts: Vec<String> = Vec::new();
    for seg in [dir1, dir2].into_iter().flatten() {
        let clean = seg.trim();
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with('/') || clean.starts_with('\\') || clean.contains(':') {
            return clean.to_owned();
        }
        let trimmed = clean.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() {
            parts.push(trimmed.replace('\\', "/"));
        }
    }
    let name_clean = file_name.trim();
    if !name_clean.is_empty() {
        if name_clean.starts_with('/') || name_clean.starts_with('\\') || name_clean.contains(':') {
            return name_clean.to_owned();
        }
        parts.push(name_clean.replace('\\', "/"));
    }
    parts.join("/")
}

fn parse_safe_relative_segments(relative_path: &str) -> Option<Vec<&str>> {
    if relative_path.is_empty()
        || relative_path.contains('\0')
        || relative_path.contains(':')
        || relative_path.starts_with('/')
        || relative_path.starts_with('\\')
    {
        return None;
    }

    let mut segments = Vec::new();
    for seg in relative_path.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return None;
    }

    let normalized = segments.join("/");
    let mut comp_count = 0_usize;
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(_) => comp_count += 1,
            Component::Prefix(_) | Component::RootDir | Component::CurDir | Component::ParentDir => {
                return None;
            }
        }
    }
    if comp_count != segments.len() {
        return None;
    }

    Some(segments)
}

fn resolve_local_attachment_path(
    source_account_dir: Option<&Path>,
    relative_path: &str,
) -> (Option<PathBuf>, bool) {
    let Some(root) = source_account_dir else {
        return (None, false);
    };
    let Some(segments) = parse_safe_relative_segments(relative_path) else {
        return (None, false);
    };

    let Ok(canonical_root) = fs::canonicalize(root) else {
        return (None, false);
    };

    let mut candidate = canonical_root.clone();
    let mut all_exist_so_far = true;
    for seg in segments {
        candidate.push(seg);
        if all_exist_so_far {
            if fs::symlink_metadata(&candidate).is_ok() {
                let Ok(resolved_step) = fs::canonicalize(&candidate) else {
                    return (None, false);
                };
                if !resolved_step.starts_with(&canonical_root) {
                    return (None, false);
                }
                candidate = resolved_step;
            } else {
                all_exist_so_far = false;
            }
        }
    }

    if all_exist_so_far {
        let is_file = fs::metadata(&candidate).is_ok_and(|meta| meta.is_file());
        (Some(candidate), is_file)
    } else {
        (Some(candidate), false)
    }
}

fn value_ref_to_i64(val: ValueRef<'_>) -> Option<i64> {
    match val {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Text(b) => std::str::from_utf8(b).ok()?.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn value_ref_to_string(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(b) | ValueRef::Blob(b) => {
            Some(String::from_utf8_lossy(b).trim_end_matches('\0').to_owned())
        }
        ValueRef::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn value_ref_to_bytes(val: ValueRef<'_>) -> Option<Vec<u8>> {
    match val {
        ValueRef::Blob(b) | ValueRef::Text(b) => Some(b.to_vec()),
        _ => None,
    }
}

fn value_ref_to_hex_or_string(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(b) => {
            let s = String::from_utf8_lossy(b).trim().to_owned();
            (!s.is_empty()).then_some(s)
        }
        ValueRef::Blob(b) => {
            if b.len() == 16 {
                let mut hex = String::with_capacity(32);
                for byte in b {
                    let _ = write!(hex, "{byte:02x}");
                }
                Some(hex)
            } else {
                let s = String::from_utf8_lossy(b).trim().to_owned();
                (!s.is_empty()).then_some(s)
            }
        }
        _ => None,
    }
}

fn collect_safe_record_media_keys(
    record_data_id: Option<&str>,
    media_md5: Option<&str>,
    thumb_md5: Option<&str>,
) -> Vec<String> {
    let mut keys = Vec::new();
    for raw in [record_data_id, media_md5, thumb_md5].into_iter().flatten() {
        let clean = raw.trim();
        if clean.is_empty()
            || clean.len() > 64
            || clean.contains("..")
            || !clean
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            continue;
        }
        if !keys.iter().any(|existing: &String| existing.eq_ignore_ascii_case(clean)) {
            keys.push(clean.to_owned());
        }
    }
    keys
}

fn build_record_media_filenames(keys: &[String]) -> (Vec<String>, Vec<String>) {
    let mut orig_names = Vec::new();
    let mut thumb_names = Vec::new();
    for key in keys {
        for name in [
            format!("{key}_h.dat"),
            format!("{key}.dat"),
            key.clone(),
            format!("{key}.jpg"),
            format!("{key}.jpeg"),
            format!("{key}.png"),
            format!("{key}.gif"),
            format!("{key}.webp"),
        ] {
            if !orig_names.contains(&name) {
                orig_names.push(name);
            }
        }
        for tname in [
            format!("{key}_t.dat"),
            format!("{key}_thumb.dat"),
            format!("{key}_t.jpg"),
            format!("{key}_t.jpeg"),
            format!("{key}_t.png"),
            format!("{key}_t.gif"),
            format!("{key}_t.webp"),
        ] {
            if !thumb_names.contains(&tname) {
                thumb_names.push(tname);
            }
        }
    }
    (orig_names, thumb_names)
}

fn probe_record_session_dir(
    canonical_root: &Path,
    sess_raw: &Path,
    timestamp: Option<i64>,
    orig_names: &[String],
    thumb_names: &[String],
    original_path: &mut Option<PathBuf>,
    thumb_path: &mut Option<PathBuf>,
) {
    let Ok(sess_dir) = fs::canonicalize(sess_raw) else {
        return;
    };
    if !sess_dir.starts_with(canonical_root) || sess_dir == canonical_root || !sess_dir.is_dir() {
        return;
    }

    let mut candidate_dirs: Vec<PathBuf> = Vec::new();
    let mut seen_months = BTreeSet::new();
    if let Some(ts) = timestamp.filter(|&ts| ts > 0) {
        for ym in candidate_year_months_from_timestamp(ts) {
            seen_months.insert(ym.clone());
            let mdir = sess_dir.join(&ym);
            candidate_dirs.push(mdir.join("Rec"));
            candidate_dirs.push(mdir);
        }
    }
    candidate_dirs.push(sess_dir.join("Rec"));
    let mut extra_months: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&sess_dir) {
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.is_empty()
                || name == "."
                || name == ".."
                || name == "Rec"
                || name.contains(['/', '\\', '\0'])
                || seen_months.contains(&name)
            {
                continue;
            }
            extra_months.push(name);
        }
    }
    extra_months.sort_by(|a, b| {
        is_ym_dir_name(b)
            .cmp(&is_ym_dir_name(a))
            .then_with(|| b.cmp(a))
    });
    for ym in extra_months.into_iter().take(24) {
        let mdir = sess_dir.join(&ym);
        candidate_dirs.push(mdir.join("Rec"));
        candidate_dirs.push(mdir);
    }

    for dir in candidate_dirs {
        if original_path.is_none() {
            *original_path = orig_names
                .iter()
                .find_map(|name| verify_existing_file_within_root(canonical_root, &dir.join(name)));
        }
        if thumb_path.is_none() {
            *thumb_path = thumb_names
                .iter()
                .find_map(|name| verify_existing_file_within_root(canonical_root, &dir.join(name)));
        }
        if original_path.is_some() && thumb_path.is_some() {
            break;
        }
    }
}

fn normalize_safe_hex_key(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if (16..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn sanitize_single_filename(raw: Option<&str>) -> Option<&str> {
    let name = raw?.trim();
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0', ':'])
    {
        return None;
    }
    Some(name)
}

fn is_video_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi"
            )
        })
}

fn is_image_thumb_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "dat"
            )
        })
}

fn build_video_candidate_filenames(key: &str) -> Vec<String> {
    vec![
        format!("{key}.mp4"),
        format!("{key}_raw.mp4"),
        format!("{key}.m4v"),
        format!("{key}.mov"),
        format!("{key}.webm"),
        format!("{key}.mkv"),
        format!("{key}.avi"),
    ]
}

fn build_video_thumb_filenames(key: &str) -> Vec<String> {
    vec![
        format!("{key}.jpg"),
        format!("{key}_thumb.jpg"),
        format!("{key}_t.jpg"),
        format!("{key}.jpeg"),
        format!("{key}.png"),
        format!("{key}.webp"),
        format!("{key}_thumb.dat"),
        format!("{key}_t.dat"),
    ]
}

fn probe_video_sibling_thumb(
    canonical_root: &Path,
    video_path: &Path,
    key: &str,
) -> Option<PathBuf> {
    let parent = video_path.parent()?;
    if !is_path_within_root(canonical_root, parent) {
        return None;
    }
    let mut names = Vec::new();
    if let Some(stem) = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\', '\0']))
    {
        names.extend(build_video_thumb_filenames(stem));
    }
    for n in build_video_thumb_filenames(key) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
        .into_iter()
        .find_map(|name| verify_existing_file_within_root(canonical_root, &parent.join(name)))
}

fn is_ym_dir_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 7
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4] == b'-'
        && b[5].is_ascii_digit()
        && b[6].is_ascii_digit()
}

fn collect_ordered_month_and_root_dirs(
    canonical_root: &Path,
    base_raw: &Path,
    timestamp: Option<i64>,
) -> Vec<PathBuf> {
    let Ok(canonical_base) = fs::canonicalize(base_raw) else {
        return Vec::new();
    };
    if !canonical_base.starts_with(canonical_root)
        || canonical_base == canonical_root
        || !canonical_base.is_dir()
    {
        return Vec::new();
    }

    let mut dirs = Vec::new();
    let mut seen_months = BTreeSet::new();
    if let Some(ts) = timestamp.filter(|&ts| ts > 0) {
        for ym in candidate_year_months_from_timestamp(ts) {
            seen_months.insert(ym.clone());
            dirs.push(canonical_base.join(ym));
        }
    }
    dirs.push(canonical_base.clone());

    let mut extra_months = Vec::new();
    if let Ok(entries) = fs::read_dir(&canonical_base) {
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains(['/', '\\', '\0'])
                || seen_months.contains(&name)
            {
                continue;
            }
            extra_months.push(name);
        }
    }
    extra_months.sort_by(|a, b| {
        is_ym_dir_name(b)
            .cmp(&is_ym_dir_name(a))
            .then_with(|| b.cmp(a))
    });
    for ym in extra_months.into_iter().take(24) {
        dirs.push(canonical_base.join(ym));
    }
    dirs
}

fn probe_video_pair_in_base(
    canonical_root: &Path,
    base_raw: &Path,
    timestamp: Option<i64>,
    video_names: &[String],
    thumb_names: &[String],
    video_path: &mut Option<PathBuf>,
    thumb_path: &mut Option<PathBuf>,
) {
    for dir in collect_ordered_month_and_root_dirs(canonical_root, base_raw, timestamp) {
        let Ok(canonical_dir) = fs::canonicalize(&dir) else {
            continue;
        };
        if !canonical_dir.starts_with(canonical_root) || !canonical_dir.is_dir() {
            continue;
        }
        if video_path.is_none() {
            *video_path = video_names.iter().find_map(|name| {
                verify_existing_file_within_root(canonical_root, &canonical_dir.join(name))
            });
        }
        if thumb_path.is_none() {
            *thumb_path = thumb_names.iter().find_map(|name| {
                verify_existing_file_within_root(canonical_root, &canonical_dir.join(name))
            });
        }
        if video_path.is_some() && thumb_path.is_some() {
            break;
        }
    }
}

fn probe_single_file_in_base(
    canonical_root: &Path,
    base_raw: &Path,
    timestamp: Option<i64>,
    safe_name: &str,
) -> Option<PathBuf> {
    for dir in collect_ordered_month_and_root_dirs(canonical_root, base_raw, timestamp) {
        let Ok(canonical_dir) = fs::canonicalize(&dir) else {
            continue;
        };
        if !canonical_dir.starts_with(canonical_root) || !canonical_dir.is_dir() {
            continue;
        }
        if let Some(verified) =
            verify_existing_file_within_root(canonical_root, &canonical_dir.join(safe_name))
        {
            return Some(verified);
        }
    }
    None
}

fn candidate_emoticon_tables(
    schemas: &BTreeMap<String, TableSchema>,
) -> Vec<&TableSchema> {
    const PRIORITY_TABLES: &[&str] = &[
        "knonstoreemoticontable",
        "kcustomemoticonpackage",
        "emoticon",
        "emoticons",
        "custom_emoticon",
        "emoticon_package",
    ];
    let mut ordered = Vec::new();
    let mut seen = BTreeSet::new();
    for name in PRIORITY_TABLES {
        if let Some(schema) = schemas.get(*name)
            && schema
                .find_column(&["md5", "emoticon_md5", "file_md5", "emoji_md5"])
                .is_some()
        {
            seen.insert(schema.name.as_str());
            ordered.push(schema);
        }
    }
    for schema in schemas.values() {
        if !seen.contains(schema.name.as_str())
            && schema
                .find_column(&["md5", "emoticon_md5", "file_md5", "emoji_md5"])
                .is_some()
        {
            ordered.push(schema);
        }
    }
    ordered
}

fn sanitize_emoticon_text(raw: Option<String>) -> Option<String> {
    let text = raw?;
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("http://") || lower.contains("https://") || lower.contains("://") {
        return None;
    }
    Some(trimmed.to_owned())
}

fn sanitize_emoticon_ext(val: ValueRef<'_>) -> Option<String> {
    if let ValueRef::Integer(code) = val {
        return match code {
            1 => Some("png".to_owned()),
            2 => Some("gif".to_owned()),
            3 => Some("jpg".to_owned()),
            4 => Some("webp".to_owned()),
            _ => None,
        };
    }
    let text = sanitize_emoticon_text(value_ref_to_string(val))?;
    let trimmed = text.trim_start_matches('.');
    if trimmed.is_empty() || trimmed.len() > 10 {
        return None;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric())
        .then(|| trimmed.to_ascii_lowercase())
}

fn query_emoticon_table_rows(
    conn: &Connection,
    schema: &TableSchema,
    md5_filter: Option<&str>,
    limit: usize,
) -> Result<Vec<EmoticonRecord>, DbError> {
    let Some(md5_col) = schema.find_column(&["md5", "emoticon_md5", "file_md5", "emoji_md5"])
    else {
        return Ok(Vec::new());
    };
    let caption_col = schema.find_column(&[
        "caption",
        "desc",
        "description",
        "title",
        "name",
        "meaning",
        "text",
        "tag",
    ]);
    let width_col = schema.find_column(&["width", "w"]);
    let height_col = schema.find_column(&["height", "h"]);
    let product_col = schema.find_column(&[
        "product_id",
        "productid",
        "pid",
        "package_id",
        "pack_id",
        "group_id",
        "catalog_id",
    ]);
    let ext_col = schema.find_column(&["ext", "format", "file_ext", "media_ext", "type"]);

    let md5_expr = quote_ident(md5_col);
    let caption_expr = caption_col.map_or_else(|| "NULL".to_owned(), quote_ident);
    let width_expr = width_col.map_or_else(|| "NULL".to_owned(), quote_ident);
    let height_expr = height_col.map_or_else(|| "NULL".to_owned(), quote_ident);
    let product_expr = product_col.map_or_else(|| "NULL".to_owned(), quote_ident);
    let ext_expr = ext_col.map_or_else(|| "NULL".to_owned(), quote_ident);

    let mut params: Vec<Value> = Vec::new();
    let where_clause = if let Some(target_lower) = md5_filter {
        let q_md5 = quote_ident(md5_col);
        let p_lower = push_param(&mut params, Value::Text(target_lower.to_owned()));
        let p_upper = push_param(&mut params, Value::Text(target_lower.to_ascii_uppercase()));
        if let Some(raw_16) = decode_md5_hex_16(target_lower) {
            let p_blob = push_param(&mut params, Value::Blob(raw_16.to_vec()));
            format!(
                " WHERE ({q_md5} = ?{p_lower} OR {q_md5} = ?{p_upper} OR ({q_md5} = ?{p_lower} COLLATE NOCASE) OR {q_md5} = ?{p_blob})"
            )
        } else {
            format!(
                " WHERE ({q_md5} = ?{p_lower} OR {q_md5} = ?{p_upper} OR ({q_md5} = ?{p_lower} COLLATE NOCASE))"
            )
        }
    } else {
        String::new()
    };

    let lim = i64::try_from(limit.max(1)).unwrap_or(500);
    let sql = format!(
        "SELECT {md5_expr}, {caption_expr}, {width_expr}, {height_expr}, {product_expr}, {ext_expr} FROM {}{where_clause} LIMIT {lim}",
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        let md5_raw = value_ref_to_hex_or_string(row.get_ref(0)?).unwrap_or_default();
        let md5_norm = md5_raw.trim().to_ascii_lowercase();
        let caption = sanitize_emoticon_text(value_ref_to_string(row.get_ref(1)?));
        let width = value_ref_to_i64(row.get_ref(2)?)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0);
        let height = value_ref_to_i64(row.get_ref(3)?)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0);
        let product_id = sanitize_emoticon_text(value_ref_to_string(row.get_ref(4)?));
        let ext = sanitize_emoticon_ext(row.get_ref(5)?);
        Ok(EmoticonRecord {
            md5: md5_norm,
            caption,
            width,
            height,
            product_id,
            ext,
        })
    })?;

    let mut out = Vec::new();
    for item in rows {
        let rec = item?;
        if !is_safe_hex_md5(&rec.md5) {
            continue;
        }
        if let Some(target_lower) = md5_filter
            && rec.md5 != target_lower
        {
            continue;
        }
        out.push(rec);
    }
    Ok(out)
}

fn query_emoticon_by_md5(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
    target_lower: &str,
) -> Result<Option<EmoticonRecord>, DbError> {
    for schema in candidate_emoticon_tables(schemas) {
        let rows = query_emoticon_table_rows(conn, schema, Some(target_lower), 1)?;
        if let Some(rec) = rows.into_iter().next() {
            return Ok(Some(rec));
        }
    }
    Ok(None)
}

fn query_emoticon_records(
    conn: &Connection,
    schemas: &BTreeMap<String, TableSchema>,
    limit: usize,
) -> Result<Vec<EmoticonRecord>, DbError> {
    let mut out = Vec::new();
    let mut seen_md5 = BTreeSet::new();
    for schema in candidate_emoticon_tables(schemas) {
        if out.len() >= limit {
            break;
        }
        let remaining = limit.saturating_sub(out.len());
        for rec in query_emoticon_table_rows(conn, schema, None, remaining)? {
            if seen_md5.insert(rec.md5.clone()) {
                out.push(rec);
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::generate_synthetic_account;
    use tempfile::tempdir;

    #[test]
    fn shard_handle_cache_reuses_connections_across_clones_and_invalidates_on_close_or_manifest_drift()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let synth = generate_synthetic_account(tmp.path())?;
        let db = AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        )?;
        let db_clone = db.clone();

        // open() 已预热 session.db + message_0.db + message_1.db（共 3 次只读打开）
        let open_after_init = {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.handles.len(), 3);
            guard.open_count
        };
        assert_eq!(open_after_init, 3);

        // 通过原句柄与克隆句柄重复查询会话、跨分片消息，不应再次打开 SQLite 连接
        let sessions = db.list_sessions()?;
        assert_eq!(sessions.len(), 2);
        let _ = db_clone.read_session_messages_desc(&synth.group_session_id, None, 10)?;
        let _ = db.read_session_messages(&synth.direct_session_id, None, 10)?;
        {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.open_count, 3, "重复查询应复用已打开的只读连接与元数据");
            assert_eq!(guard.handles.len(), 3);
        }

        // 首次访问 hardlink / head_image / media 各自仅打开一次，二次访问直接命中缓存
        let _ = db.resolve_hardlinks_by_md5(&synth.existing_image_md5)?;
        let _ = db_clone.resolve_hardlink_by_md5(&synth.existing_image_md5)?;
        let _ = db.read_head_image("wxid_synthetic_alice")?;
        let _ = db_clone.read_head_image("wxid_synthetic_alice")?;
        let _ = db.read_voice_silk_blob(
            Some(&synth.direct_session_id),
            Some(synth.voice_local_id),
            Some(synth.voice_server_id),
        )?;
        let _ = db_clone.read_voice_silk_blob(None, None, Some(synth.voice_server_id))?;
        {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.open_count, 6);
            assert_eq!(guard.handles.len(), 6);
        }

        // 显式关闭后立即清空全部连接句柄，克隆句柄同步可见
        db.close_connections();
        {
            let guard = lock_cache_or_recover(&db_clone.handle_cache);
            assert_eq!(guard.handles.len(), 0);
        }

        // 关闭后再次查询会按需重新只读打开并重新缓存
        let _ = db_clone.list_sessions()?;
        {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.handles.len(), 1);
            assert_eq!(guard.open_count, 7);
        }

        // 磁盘分片清单发生变化（新增 message_2.db）时，复用前核验清单不一致会清空旧缓存并重新打开
        fs::copy(
            synth.decrypted_db_dir.join("message_0.db"),
            synth.decrypted_db_dir.join("message_2.db"),
        )?;
        let _ = db.list_sessions()?;
        {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.open_count, 8, "分片清单漂移后应清空旧句柄重新打开");
        }
        // 更新清单后的后续查询应继续命中缓存，不再每次冷开库
        let _ = db.list_sessions()?;
        {
            let guard = lock_cache_or_recover(&db.handle_cache);
            assert_eq!(guard.open_count, 8, "同步更新清单后后续查询应继续复用缓存句柄");
        }

        Ok(())
    }

    #[test]
    fn shard_handle_cache_recovers_cleanly_from_mutex_poison()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let synth = generate_synthetic_account(tmp.path())?;
        let db = AccountDb::open_db_dir(
            &synth.decrypted_db_dir,
            &synth.wxid,
            Some(&synth.source_account_dir),
        )?;

        let poisoned_cache = Arc::clone(&db.handle_cache);
        let join_res = std::thread::spawn(move || {
            if let Ok(_guard) = poisoned_cache.lock() {
                panic!("simulated panic while holding ShardHandleCache lock");
            }
        })
        .join();
        assert!(join_res.is_err());

        // Mutex 处于 poisoned 状态时，close_connections 与常规只读查询均应安全恢复而不 panic
        db.close_connections();
        let sessions = db.list_sessions()?;
        assert_eq!(sessions.len(), 2);
        let debug_str = format!("{db:?}");
        assert!(debug_str.contains("AccountDb"));

        Ok(())
    }
}
