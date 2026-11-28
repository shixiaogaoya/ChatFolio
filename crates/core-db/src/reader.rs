//! 账号隔离只读 `SQLite` 读取器：聚合 `contact`、`session`、`message_*`、`media_*`、`head_image` 与 `hardlink`。

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row, params_from_iter};

use crate::discovery::AccountBinding;
use crate::error::DbError;
use crate::md5::{md5_hex, msg_table_name_for_session};
use crate::model::{
    AccountProfile, AttachmentCategory, ChatSession, ContactInfo, CursorBatch, HardlinkAttachment,
    HeadImageEntry, MessageCursor, MessageRecord, RichMessageRecord, SessionMessagePage,
    TimelineCursor, VoiceBlobEntry,
};
use crate::parser::parse_message_payload;
use crate::schema::{
    AccountDbInventory, TableSchema, inspect_table_schemas, open_readonly_sqlite, quote_ident,
    scan_account_db_dir,
};

const SILK_HEADER_V3: &[u8] = b"#!SILK_V3";
const SILK_HEADER_WECHAT: &[u8] = b"\x02#!SILK_V3";

/// 单个账号的只读数据库聚合读取入口。
#[derive(Debug, Clone)]
pub struct AccountDb {
    binding: AccountBinding,
    inventory: AccountDbInventory,
    contacts: BTreeMap<String, ContactInfo>,
    md5_to_session: HashMap<String, String>,
}

struct MessageTableUnit {
    shard_file: String,
    shard_path: PathBuf,
    table_name: String,
    shard_key: String,
    schema: TableSchema,
}

impl AccountDb {
    /// 按账号绑定信息以严格只读模式打开 `accounts/<account_id>/db/`。
    pub fn open(mut binding: AccountBinding) -> Result<Self, DbError> {
        let inventory = scan_account_db_dir(&binding.decrypted_db_dir)?;
        let contacts = load_contacts(&inventory)?;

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

        if let Some(session_path) = &inventory.session_db {
            let conn = open_readonly_sqlite(session_path)?;
            for username in collect_session_usernames(&conn)? {
                md5_to_session.insert(md5_hex(username.as_bytes()), username);
            }
        }

        for (_, shard_path) in &inventory.message_shards {
            let conn = open_readonly_sqlite(shard_path)?;
            for username in load_shard_name2id(&conn)?.into_values() {
                md5_to_session
                    .entry(md5_hex(username.as_bytes()))
                    .or_insert(username);
            }
        }

        Ok(Self {
            binding,
            inventory,
            contacts,
            md5_to_session,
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
        let conn = open_readonly_sqlite(session_path)?;
        let schemas = inspect_table_schemas(&conn)?;
        let Some(schema) = schemas
            .get("sessiontable")
            .or_else(|| schemas.get("session"))
        else {
            return Ok(Vec::new());
        };

        let Some(col_user) = schema.find_column(&["username", "user_name", "talker"]) else {
            return Ok(Vec::new());
        };
        let col_ts = schema.find_column(&["last_timestamp", "sort_timestamp", "create_time"]);
        let col_sender_name = schema.find_column(&["last_sender_display_name", "title"]);

        let ts_expr = col_ts.map_or_else(|| "0".to_owned(), quote_ident);
        let name_expr = col_sender_name.map_or_else(|| "''".to_owned(), quote_ident);
        let sql = format!(
            "SELECT {}, {ts_expr}, {name_expr} FROM {}",
            quote_ident(col_user),
            quote_ident(&schema.name)
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            let session_id = value_ref_to_string(row.get_ref(0)?).unwrap_or_default();
            let last_timestamp = value_ref_to_i64(row.get_ref(1)?).unwrap_or(0);
            let fallback_name = value_ref_to_string(row.get_ref(2)?).unwrap_or_default();
            Ok((session_id, last_timestamp, fallback_name))
        })?;

        let mut sessions = Vec::new();
        for row_res in rows {
            let (session_id, last_timestamp, fallback_name) = row_res?;
            if session_id.is_empty() {
                continue;
            }
            let title = self
                .contacts
                .get(&session_id)
                .map(|c| c.display_name().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| (!fallback_name.is_empty()).then_some(fallback_name))
                .unwrap_or_else(|| session_id.clone());
            let is_group = session_id.ends_with("@chatroom");
            sessions.push(ChatSession {
                session_id,
                title,
                is_group,
                last_timestamp,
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

        for (shard_file, shard_path) in &self.inventory.message_shards {
            let conn = open_readonly_sqlite(shard_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            let Some(schema) = schemas.get(&target_lower) else {
                continue;
            };
            let name2id = load_shard_name2id(&conn)?;
            let rows = query_session_rows(
                &conn,
                shard_file,
                schema,
                session_id,
                cursor.as_ref(),
                per_shard_limit,
                descending,
                &name2id,
                &self.contacts,
                &self.binding.wxid,
                &self.binding.display_name,
            )?;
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
        let mut name2id_cache: HashMap<String, HashMap<i64, String>> = HashMap::new();
        let target_need = limit.saturating_add(1);

        for unit in units {
            let min_local_id = watermarks.get(&unit.shard_key).copied();

            let conn = open_readonly_sqlite(&unit.shard_path)?;
            if !name2id_cache.contains_key(&unit.shard_file) {
                name2id_cache.insert(unit.shard_file.clone(), load_shard_name2id(&conn)?);
            }
            let Some(name2id) = name2id_cache.get(&unit.shard_file) else {
                continue;
            };

            let session_id = self.resolve_session_for_msg_table(&unit.table_name);
            let remaining = target_need.saturating_sub(collected.len());
            let batch = query_cursor_rows(
                &conn,
                &unit,
                &session_id,
                min_local_id,
                remaining,
                name2id,
                &self.contacts,
                &self.binding.wxid,
                &self.binding.display_name,
            )?;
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
        for (shard_name, media_path) in &self.inventory.media_shards {
            let conn = open_readonly_sqlite(media_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            let name2id = load_shard_name2id(&conn)?;
            for schema in schemas.values() {
                if !is_voice_table(schema) {
                    continue;
                }
                entries.extend(scan_voice_table(&conn, shard_name, schema, &name2id)?);
            }
        }
        entries.sort_by(|a, b| {
            a.shard
                .cmp(&b.shard)
                .then_with(|| a.create_time.cmp(&b.create_time))
                .then_with(|| a.local_id.cmp(&b.local_id))
        });
        Ok(entries)
    }

    /// 从 `media_*.db` 提取内嵌语音 `SILK` `BLOB` 字节切片（供 `core-media` 内存直转 `WAV`）。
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

        for (_, media_path) in &self.inventory.media_shards {
            let conn = open_readonly_sqlite(media_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            let name2id = load_shard_name2id(&conn)?;
            for schema in schemas.values() {
                if !is_voice_table(schema) {
                    continue;
                }
                if let Some(bytes) =
                    find_voice_blob_in_table(&conn, schema, &name2id, session_id, local_id, server_id)?
                {
                    return Ok(Some(bytes));
                }
            }
        }

        Ok(None)
    }

    /// 从 `head_image.db` 读取联系人本地头像缓存字节，缺失时返回 `Ok(None)`，绝不联网。
    pub fn read_head_image(&self, username: &str) -> Result<Option<HeadImageEntry>, DbError> {
        let Some(head_path) = &self.inventory.head_image_db else {
            return Ok(None);
        };
        let conn = open_readonly_sqlite(head_path)?;
        let schemas = inspect_table_schemas(&conn)?;
        let Some(schema) = schemas
            .get("head_image")
            .or_else(|| schemas.values().find(|s| s.name.to_ascii_lowercase().contains("head")))
        else {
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
        let sql = format!(
            "SELECT {}, {md5_expr}, {}, {ts_expr} FROM {} WHERE {} = ?1 LIMIT 1",
            quote_ident(col_user),
            quote_ident(col_blob),
            quote_ident(&schema.name),
            quote_ident(col_user),
        );

        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([username])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let user = value_ref_to_string(row.get_ref(0)?).unwrap_or_else(|| username.to_owned());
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

    /// 列出 `hardlink.db` 中的附件本地磁盘映射并核验本地文件存在性（绝不联网）。
    pub fn list_hardlink_attachments(
        &self,
        category_filter: Option<AttachmentCategory>,
    ) -> Result<Vec<HardlinkAttachment>, DbError> {
        let Some(hardlink_path) = &self.inventory.hardlink_db else {
            return Ok(Vec::new());
        };
        let conn = open_readonly_sqlite(hardlink_path)?;
        let schemas = inspect_table_schemas(&conn)?;
        let dir2id = load_dir2id(&conn, &schemas)?;
        let mut results = Vec::new();

        for schema in schemas.values() {
            let Some(category) = classify_hardlink_table(&schema.name) else {
                continue;
            };
            if category_filter.is_some_and(|want| want != category) {
                continue;
            }
            results.extend(read_hardlink_table(
                &conn,
                schema,
                category,
                &dir2id,
                self.binding.source_account_dir.as_deref(),
            )?);
        }

        results.sort_by(|a, b| {
            a.relative_path
                .cmp(&b.relative_path)
                .then_with(|| a.md5.cmp(&b.md5))
        });
        Ok(results)
    }

    /// 按 `MD5` 从 `hardlink.db` 解析附件本地磁盘路径及存在状态，缺失时返回 `None` 或 `exists_locally = false`。
    pub fn resolve_hardlink_by_md5(&self, md5: &str) -> Result<Option<HardlinkAttachment>, DbError> {
        let target = md5.trim().to_ascii_lowercase();
        if target.is_empty() {
            return Ok(None);
        }
        let all = self.list_hardlink_attachments(None)?;
        Ok(all.into_iter().find(|item| item.md5 == target))
    }

    fn collect_message_table_units(&self) -> Result<Vec<MessageTableUnit>, DbError> {
        let mut units = Vec::new();
        for (shard_file, shard_path) in &self.inventory.message_shards {
            let conn = open_readonly_sqlite(shard_path)?;
            let schemas = inspect_table_schemas(&conn)?;
            for (lower_name, schema) in schemas {
                if !lower_name.starts_with("msg_") {
                    continue;
                }
                let shard_key = format!("{shard_file}::{}", schema.name);
                units.push(MessageTableUnit {
                    shard_file: shard_file.clone(),
                    shard_path: shard_path.clone(),
                    table_name: schema.name.clone(),
                    shard_key,
                    schema,
                });
            }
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

        let alias_expr = col_alias.map_or_else(|| "NULL".to_owned(), quote_ident);
        let nick_expr = col_nick.map_or_else(|| "NULL".to_owned(), quote_ident);
        let remark_expr = col_remark.map_or_else(|| "NULL".to_owned(), quote_ident);
        let head_expr = col_head.map_or_else(|| "NULL".to_owned(), quote_ident);

        let sql = format!(
            "SELECT {}, {alias_expr}, {nick_expr}, {remark_expr}, {head_expr} FROM {}",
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
            Ok(ContactInfo {
                username,
                alias,
                nick_name,
                remark,
                head_img_md5,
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

fn collect_session_usernames(conn: &Connection) -> Result<Vec<String>, DbError> {
    let schemas = inspect_table_schemas(conn)?;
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

fn load_shard_name2id(conn: &Connection) -> Result<HashMap<i64, String>, DbError> {
    let schemas = inspect_table_schemas(conn)?;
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
            &shard_key,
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

    let chat_expr = col_chat.map_or_else(|| "NULL".to_owned(), quote_ident);
    let local_expr = col_local.map_or_else(|| "NULL".to_owned(), quote_ident);
    let server_expr = col_server.map_or_else(|| "NULL".to_owned(), quote_ident);

    let sql = format!(
        "SELECT {chat_expr}, {local_expr}, {server_expr}, {} FROM {}",
        quote_ident(col_data),
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let session_md5 = session_id.map(|s| md5_hex(s.as_bytes()));

    while let Some(row) = rows.next()? {
        let row_chat = match row.get_ref(0)? {
            ValueRef::Integer(id) => name2id.get(&id).cloned(),
            ValueRef::Text(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        };
        let row_local = value_ref_to_i64(row.get_ref(1)?);
        let row_server = value_ref_to_i64(row.get_ref(2)?);

        if let Some(want_svr) = server_id
            && row_server != Some(want_svr)
        {
            continue;
        }
        if let Some(want_local) = local_id
            && row_local != Some(want_local)
        {
            continue;
        }
        if let Some(want_session) = session_id {
            let matched = row_chat.as_deref().is_some_and(|c| {
                c == want_session || session_md5.as_deref().is_some_and(|m| c == m)
            });
            if !matched {
                continue;
            }
        }

        if let Some(bytes) = value_ref_to_bytes(row.get_ref(3)?)
            && !bytes.is_empty()
        {
            return Ok(Some(bytes));
        }
    }

    Ok(None)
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

fn read_hardlink_table(
    conn: &Connection,
    schema: &TableSchema,
    category: AttachmentCategory,
    dir2id: &HashMap<i64, String>,
    source_account_dir: Option<&Path>,
) -> Result<Vec<HardlinkAttachment>, DbError> {
    let col_md5 = schema.find_column(&["md5"]);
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

    let sql = format!(
        "SELECT {md5_expr}, {name_expr}, {size_expr}, {dir1_expr}, {dir2_expr}, {rel_expr} FROM {}",
        quote_ident(&schema.name)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let md5 = value_ref_to_hex_or_string(row.get_ref(0)?)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let file_name = value_ref_to_string(row.get_ref(1)?).unwrap_or_default();
        let file_size = value_ref_to_i64(row.get_ref(2)?).and_then(|v| u64::try_from(v).ok());
        let dir1 = resolve_dir_ref(row.get_ref(3)?, dir2id);
        let dir2 = resolve_dir_ref(row.get_ref(4)?, dir2id);
        let explicit_rel = value_ref_to_string(row.get_ref(5)?);
        Ok((md5, file_name, file_size, dir1, dir2, explicit_rel))
    })?;

    let mut out = Vec::new();
    for r in rows {
        let (md5, file_name, file_size, dir1, dir2, explicit_rel) = r?;
        let relative_path =
            compose_relative_path(explicit_rel.as_deref(), dir1.as_deref(), dir2.as_deref(), &file_name);
        if relative_path.is_empty() && md5.is_empty() {
            continue;
        }
        let (resolved_path, exists_locally) =
            resolve_local_attachment_path(source_account_dir, &relative_path);
        out.push(HardlinkAttachment {
            category,
            md5,
            file_name,
            relative_path,
            resolved_path,
            exists_locally,
            file_size,
        });
    }
    Ok(out)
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
