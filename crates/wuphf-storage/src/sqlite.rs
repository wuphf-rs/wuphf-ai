//! SQLite-backed [`Storage`]. Rows hold JSON-encoded model values keyed by id;
//! dispatch state is denormalized into columns so pending work can be queried.

use crate::shared::{acknowledged_copy, release_blocked, wall_clock_ms};
use crate::{
    AnnouncementLog, ChatProfileStore, DispatchStore, HealthStore, HeldDispatch, MediaStore,
    MessageStore, ObservationStore, PanelTokens, ProvisioningStash, PurgeableMedia, ReactionStore,
    SettingsDeclaration, SettingsDeclarations, SettingsOverrides, SettingsOwner, StorageError,
    StorageResult, StoredMediaInfo, StoredProblem, StoredReaction, StoredSetting, StoredSummary,
    TopologyStore,
};
use async_trait::async_trait;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqliteConnection, SqlitePool};
use std::collections::{BTreeSet, HashSet};
use std::str::FromStr;
use wuphf_model::{
    AddressLink, Alias, ChatAddress, ChatListPage, ChatProfile, ConnectorId, Conversation,
    ConversationId, DedupKey, Dispatch, DispatchId, DispatchState, Endpoint, EndpointId,
    HealthPause, ListedChat, MediaBlob, MediaId, Message, MessageCopy, MessageId, ObservedChat,
    ObservedDirection, ObservedMessage, RuleId,
};

/// The schema migrations, embedded at build time. Shared with the migration
/// tests so they can stop partway and seed rows in an older shape.
pub(crate) static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

pub struct SqliteStorage {
    pool: SqlitePool,
}

impl SqliteStorage {
    pub async fn connect(database_url: &str) -> StorageResult<Self> {
        let options = SqliteConnectOptions::from_str(database_url)?.create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    /// The message whose sent copy at `endpoint_id` has `native_id` among its
    /// parts (plan 098), if any.
    async fn part_message_id(
        &self,
        endpoint_id: EndpointId,
        native_id: &str,
    ) -> StorageResult<Option<MessageId>> {
        let row = sqlx::query(
            "SELECT message_id FROM message_copy_parts \
             WHERE endpoint_id = ? AND platform_message_id = ?",
        )
        .bind(endpoint_id.to_string())
        .bind(native_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| parse_message_id(row.get("message_id")))
            .transpose()
    }

    /// Whether the database gives freed pages back to the operating system on
    /// [`MediaStore::reclaim_space`] (`auto_vacuum = INCREMENTAL`).
    pub async fn incremental_vacuum_enabled(&self) -> StorageResult<bool> {
        let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
            .fetch_one(&self.pool)
            .await?;
        Ok(mode == 2)
    }

    /// Switch the database to `auto_vacuum = INCREMENTAL` (plan 096). An
    /// existing database only takes the mode through a full `VACUUM`, which
    /// rewrites the file: it needs free disk space the size of the database
    /// and holds the database for as long as it runs. Done once; a database
    /// already in the mode is left alone.
    pub async fn enable_incremental_vacuum(&self) -> StorageResult<()> {
        if self.incremental_vacuum_enabled().await? {
            return Ok(());
        }
        // One pooled connection: the pragma and the VACUUM share it.
        sqlx::query("PRAGMA auto_vacuum = INCREMENTAL")
            .execute(&self.pool)
            .await?;
        sqlx::query("VACUUM").execute(&self.pool).await?;
        Ok(())
    }

    /// Write a consistent copy of the whole database to `path`, which must not
    /// exist yet (SQLite's `VACUUM INTO`). Taken before an import writes, so
    /// a failed one can be undone by putting the copy back (plan 093).
    pub async fn backup_to(&self, path: &std::path::Path) -> StorageResult<()> {
        let path = path
            .to_str()
            .ok_or_else(|| StorageError::Identifier(format!("{} is not UTF-8", path.display())))?;
        sqlx::query("VACUUM INTO ?")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The file a database URL names (`sqlite://wuphf.sqlite` is
    /// `wuphf.sqlite`); `None` for an in-memory database or a URL that does
    /// not parse.
    pub fn database_file(database_url: &str) -> Option<std::path::PathBuf> {
        // sqlx names an in-memory database after a placeholder file.
        if database_url.contains(":memory:") || database_url.contains("mode=memory") {
            return None;
        }
        let options = SqliteConnectOptions::from_str(database_url).ok()?;
        let file = options.get_filename();
        (!file.as_os_str().is_empty()).then(|| file.to_owned())
    }
}

#[async_trait]
impl TopologyStore for SqliteStorage {
    async fn put_endpoint(&self, endpoint: Endpoint) -> StorageResult<()> {
        upsert_json(
            &self.pool,
            "endpoints",
            "id",
            endpoint.id.to_string(),
            &endpoint,
        )
        .await
    }

    async fn endpoint(&self, endpoint_id: EndpointId) -> StorageResult<Endpoint> {
        get_json(&self.pool, "endpoints", "id", endpoint_id.to_string())
            .await?
            .ok_or(StorageError::EndpointNotFound(endpoint_id))
    }

    async fn put_alias(&self, alias: Alias) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        if alias.is_canonical {
            sqlx::query("UPDATE aliases SET is_canonical = 0 WHERE endpoint_id = ?")
                .bind(alias.endpoint_id.to_string())
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query(
            "INSERT INTO aliases (connector_id, chat_id, thread_key, endpoint_id, is_canonical)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(connector_id, chat_id, thread_key) DO UPDATE SET
               endpoint_id = excluded.endpoint_id,
               is_canonical = excluded.is_canonical",
        )
        .bind(alias.connector_id.to_string())
        .bind(&alias.address.chat_id)
        .bind(thread_key(&alias.address))
        .bind(alias.endpoint_id.to_string())
        .bind(i64::from(alias.is_canonical))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn resolve_endpoint(
        &self,
        connector_id: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<EndpointId>> {
        let row = sqlx::query(
            "SELECT endpoint_id FROM aliases WHERE connector_id = ? AND chat_id = ? AND thread_key = ?",
        )
        .bind(connector_id.to_string())
        .bind(&address.chat_id)
        .bind(thread_key(address))
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| parse_endpoint_id(row.get("endpoint_id")))
            .transpose()
    }

    async fn canonical_chat_id(&self, endpoint_id: EndpointId) -> StorageResult<Option<String>> {
        let row = sqlx::query(
            "SELECT chat_id FROM aliases WHERE endpoint_id = ? AND is_canonical = 1 LIMIT 1",
        )
        .bind(endpoint_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| row.get("chat_id")))
    }

    async fn thread_endpoints(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
    ) -> StorageResult<Vec<EndpointId>> {
        let rows = sqlx::query(
            "SELECT DISTINCT endpoint_id FROM aliases
             WHERE connector_id = ? AND chat_id = ? AND thread_key <> ''",
        )
        .bind(connector_id.to_string())
        .bind(chat_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| parse_endpoint_id(row.get("endpoint_id")))
            .collect()
    }

    async fn put_address_link(&self, link: AddressLink) -> StorageResult<()> {
        if link.address == link.linked_address {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        for (from, to) in [
            (&link.address, &link.linked_address),
            (&link.linked_address, &link.address),
        ] {
            sqlx::query(
                "INSERT INTO address_links
                   (connector_id, chat_id, thread_key, linked_chat_id, linked_thread_key)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT DO NOTHING",
            )
            .bind(link.connector_id.to_string())
            .bind(&from.chat_id)
            .bind(thread_key(from))
            .bind(&to.chat_id)
            .bind(thread_key(to))
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn linked_addresses(
        &self,
        connector_id: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Vec<ChatAddress>> {
        let rows = sqlx::query(
            "SELECT linked_chat_id, linked_thread_key FROM address_links
             WHERE connector_id = ? AND chat_id = ? AND thread_key = ?
             ORDER BY rowid",
        )
        .bind(connector_id.to_string())
        .bind(&address.chat_id)
        .bind(thread_key(address))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let thread: String = row.get("linked_thread_key");
                ChatAddress::new(
                    row.get::<String, _>("linked_chat_id"),
                    (!thread.is_empty()).then_some(thread),
                )
            })
            .collect())
    }

    async fn put_conversation(&self, conversation: Conversation) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO conversations
               (id, rule_id, source_connector, source_chat_id, source_thread_key, payload)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
        )
        .bind(conversation.id.to_string())
        .bind(conversation.rule_id.as_ref().map(ToString::to_string))
        .bind(conversation.source.connector_id.to_string())
        .bind(&conversation.source.address.chat_id)
        .bind(thread_key(&conversation.source.address))
        .bind(serde_json::to_string(&conversation)?)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM conversation_endpoints WHERE conversation_id = ?")
            .bind(conversation.id.to_string())
            .execute(&mut *transaction)
            .await?;
        for endpoint_id in &conversation.endpoints {
            insert_conversation_endpoint(&mut transaction, conversation.id, *endpoint_id).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn has_conversations(&self) -> StorageResult<bool> {
        let any: Option<i64> = sqlx::query_scalar("SELECT 1 FROM conversations LIMIT 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(any.is_some())
    }

    async fn threaded_conversations(&self) -> StorageResult<Vec<ConversationId>> {
        let rows = sqlx::query(
            "SELECT DISTINCT ce.conversation_id FROM conversation_endpoints ce
             JOIN aliases a ON a.endpoint_id = ce.endpoint_id
             WHERE a.thread_key <> ''",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                uuid::Uuid::parse_str(row.get("conversation_id"))
                    .map(ConversationId)
                    .map_err(|err| StorageError::Identifier(err.to_string()))
            })
            .collect()
    }

    async fn conversation(
        &self,
        conversation_id: ConversationId,
    ) -> StorageResult<Option<Conversation>> {
        get_json(
            &self.pool,
            "conversations",
            "id",
            conversation_id.to_string(),
        )
        .await
    }

    async fn conversation_for_endpoint(
        &self,
        endpoint_id: EndpointId,
    ) -> StorageResult<Option<Conversation>> {
        let row = sqlx::query(
            "SELECT conversations.payload
             FROM conversation_endpoints
             JOIN conversations ON conversations.id = conversation_endpoints.conversation_id
             WHERE conversation_endpoints.endpoint_id = ?",
        )
        .bind(endpoint_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }

    async fn conversation_for_source(
        &self,
        rule_id: &RuleId,
        connector_id: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<Conversation>> {
        let row = sqlx::query(
            "SELECT payload FROM conversations
             WHERE rule_id = ? AND source_connector = ? AND source_chat_id = ? AND source_thread_key = ?",
        )
        .bind(rule_id.to_string())
        .bind(connector_id.to_string())
        .bind(&address.chat_id)
        .bind(thread_key(address))
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }

    async fn add_conversation_endpoint(
        &self,
        conversation_id: ConversationId,
        endpoint_id: EndpointId,
    ) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        let mut conversation = conversation_in(&mut transaction, conversation_id).await?;
        if !conversation.endpoints.contains(&endpoint_id) {
            conversation.endpoints.push(endpoint_id);
            update_conversation_payload(&mut transaction, &conversation).await?;
        }
        insert_conversation_endpoint(&mut transaction, conversation_id, endpoint_id).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn set_conversation_name(
        &self,
        conversation_id: ConversationId,
        title: &str,
        icon: Option<&str>,
    ) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        let mut conversation = conversation_in(&mut transaction, conversation_id).await?;
        conversation.title = Some(title.to_owned());
        conversation.icon = icon.map(str::to_owned);
        update_conversation_payload(&mut transaction, &conversation).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn mark_conversation_introduced(
        &self,
        conversation_id: ConversationId,
    ) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        let mut conversation = conversation_in(&mut transaction, conversation_id).await?;
        conversation.introduced = true;
        update_conversation_payload(&mut transaction, &conversation).await?;
        transaction.commit().await?;
        Ok(())
    }
}

#[async_trait]
impl MessageStore for SqliteStorage {
    async fn claim_event(&self, key: DedupKey) -> StorageResult<bool> {
        let result = sqlx::query(
            "INSERT OR IGNORE INTO seen_events (connector_id, chat_id, platform_message_id) VALUES (?, ?, ?)",
        )
        .bind(key.connector_id.0)
        .bind(key.chat_id)
        .bind(key.native_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn put_message(&self, message: Message) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO messages (id, payload) VALUES (?, ?)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
        )
        .bind(message.id.to_string())
        .bind(serde_json::to_string(&message)?)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM message_media WHERE message_id = ?")
            .bind(message.id.to_string())
            .execute(&mut *transaction)
            .await?;
        for attachment in &message.attachments {
            sqlx::query(
                "INSERT INTO message_media (message_id, media_id, conversation_id)
                 VALUES (?, ?, ?)",
            )
            .bind(message.id.to_string())
            .bind(attachment.media_id.to_string())
            .bind(message.conversation_id.to_string())
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn message(&self, message_id: MessageId) -> StorageResult<Option<Message>> {
        get_json(&self.pool, "messages", "id", message_id.to_string()).await
    }

    async fn put_received_copy(&self, copy: MessageCopy) -> StorageResult<()> {
        put_sqlite_copy(&self.pool, copy, false).await
    }

    async fn record_sent_copy(&self, copy: MessageCopy) -> StorageResult<()> {
        put_sqlite_copy(&self.pool, copy, true).await
    }

    async fn is_sent_copy(&self, endpoint_id: EndpointId, native_id: &str) -> StorageResult<bool> {
        let row = sqlx::query(
            "SELECT sent FROM message_copies WHERE endpoint_id = ? AND platform_message_id = ?",
        )
        .bind(endpoint_id.to_string())
        .bind(native_id)
        .fetch_optional(&self.pool)
        .await?;
        if row.is_some_and(|row| row.get::<i64, _>("sent") != 0) {
            return Ok(true);
        }
        // A part of a sent copy (plan 098) was sent too.
        Ok(self
            .part_message_id(endpoint_id, native_id)
            .await?
            .is_some())
    }

    async fn message_id_for_copy(
        &self,
        endpoint_id: EndpointId,
        native_id: &str,
    ) -> StorageResult<Option<MessageId>> {
        let row = sqlx::query(
            "SELECT payload FROM message_copies WHERE endpoint_id = ? AND platform_message_id = ?",
        )
        .bind(endpoint_id.to_string())
        .bind(native_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = row {
            let copy: MessageCopy = serde_json::from_str(row.get("payload"))?;
            return Ok(Some(copy.message_id));
        }
        // A part of a copy (plan 098): a reply quoting a label message.
        self.part_message_id(endpoint_id, native_id).await
    }

    async fn message_id_for_chat_copy(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
        native_id: &str,
    ) -> StorageResult<Option<MessageId>> {
        let row = sqlx::query(
            "SELECT c.payload FROM message_copies c JOIN endpoints e ON e.id = c.endpoint_id \
             WHERE c.platform_message_id = ? \
             AND json_extract(e.payload, '$.connector_id') = ? \
             AND json_extract(e.payload, '$.chat_id') = ? LIMIT 1",
        )
        .bind(native_id)
        .bind(&connector_id.0)
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = row {
            let copy: MessageCopy = serde_json::from_str(row.get("payload"))?;
            return Ok(Some(copy.message_id));
        }
        // A part of a copy in that chat (plan 098).
        let part = sqlx::query(
            "SELECT p.message_id FROM message_copy_parts p JOIN endpoints e ON e.id = p.endpoint_id \
             WHERE p.platform_message_id = ? \
             AND json_extract(e.payload, '$.connector_id') = ? \
             AND json_extract(e.payload, '$.chat_id') = ? LIMIT 1",
        )
        .bind(native_id)
        .bind(&connector_id.0)
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        part.map(|row| parse_message_id(row.get("message_id")))
            .transpose()
    }

    async fn copy_at_endpoint(
        &self,
        message_id: MessageId,
        endpoint_id: EndpointId,
    ) -> StorageResult<Option<MessageCopy>> {
        let row = sqlx::query(
            "SELECT payload FROM message_copies WHERE message_id = ? AND endpoint_id = ?",
        )
        .bind(message_id.to_string())
        .bind(endpoint_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }

    async fn received_copy(&self, message_id: MessageId) -> StorageResult<Option<MessageCopy>> {
        let row = sqlx::query(
            "SELECT payload FROM message_copies WHERE message_id = ? AND sent = 0 LIMIT 1",
        )
        .bind(message_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }

    async fn record_expiry(&self, message_id: MessageId, expires_at_ms: i64) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO message_expiries (message_id, expires_at_ms) VALUES (?, ?) \
             ON CONFLICT (message_id) DO UPDATE SET expires_at_ms = excluded.expires_at_ms",
        )
        .bind(message_id.to_string())
        .bind(expires_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn due_expiries(&self, now_ms: i64, limit: usize) -> StorageResult<Vec<MessageId>> {
        let rows = sqlx::query(
            "SELECT message_id FROM message_expiries WHERE expires_at_ms <= ? \
             ORDER BY expires_at_ms LIMIT ?",
        )
        .bind(now_ms)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| parse_message_id(row.get("message_id")))
            .collect()
    }

    async fn forget_expiry(&self, message_id: MessageId) -> StorageResult<()> {
        sqlx::query("DELETE FROM message_expiries WHERE message_id = ?")
            .bind(message_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl MediaStore for SqliteStorage {
    async fn put_media(&self, media: MediaBlob, stored_at_ms: i64) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO media_blobs (id, metadata, contents, stored_at_ms) VALUES (?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
               metadata = excluded.metadata,
               contents = excluded.contents,
               stored_at_ms = excluded.stored_at_ms",
        )
        .bind(media.attachment.media_id.to_string())
        .bind(serde_json::to_string(&media.attachment)?)
        .bind(media.bytes)
        .bind(stored_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn media(&self, media_id: MediaId) -> StorageResult<Option<MediaBlob>> {
        let row = sqlx::query(
            "SELECT metadata, contents FROM media_blobs WHERE id = ? AND purged_at_ms IS NULL",
        )
        .bind(media_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(MediaBlob {
                attachment: serde_json::from_str(row.get("metadata"))?,
                bytes: row.get("contents"),
            })
        })
        .transpose()
    }

    async fn prune_unreferenced_media_before(&self, cutoff_ms: i64) -> StorageResult<u64> {
        let result = sqlx::query(
            "DELETE FROM media_blobs
             WHERE stored_at_ms IS NOT NULL
               AND stored_at_ms < ?
               AND NOT EXISTS (
                 SELECT 1 FROM message_media WHERE message_media.media_id = media_blobs.id
               )
               AND NOT EXISTS (
                 SELECT 1 FROM chat_profiles
                 WHERE chat_profiles.payload ->> '$.avatar.media_id' = media_blobs.id
               )",
        )
        .bind(cutoff_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    // The scan reads only `media_blobs_unpurged_idx` (ids, ages and sizes are
    // all in it), oldest first, never a row: a row's columns after `contents`
    // would cost reading the whole blob. The subqueries but the held one are
    // uncorrelated, so SQLite materializes each once per statement.
    async fn purgeable_media(&self, query: &PurgeableMedia) -> StorageResult<Vec<StoredMediaInfo>> {
        let conversation = query.conversation.map(|id| id.to_string());
        let rows = sqlx::query(
            "SELECT b.id, length(b.contents) AS size_bytes, b.stored_at_ms
             FROM media_blobs AS b INDEXED BY media_blobs_unpurged_idx
             WHERE b.purged_at_ms IS NULL
               AND (? IS NULL OR b.stored_at_ms IS NULL OR b.stored_at_ms < ?)
               AND b.id IN (
                 SELECT media_id FROM message_media
                 WHERE ? IS NULL OR conversation_id = ?
               )
               AND b.id NOT IN (
                 SELECT media_id FROM message_media
                 WHERE conversation_id IN (SELECT value FROM json_each(?))
                    OR message_id IN (
                      SELECT message_id FROM dispatches
                      WHERE state IN ('pending', 'blocked') AND message_id IS NOT NULL
                    )
                    OR message_id IN (SELECT message_id FROM provisioning_stash)
               )
               AND b.id NOT IN (
                 SELECT payload ->> '$.avatar.media_id' FROM chat_profiles
                 WHERE payload ->> '$.avatar.media_id' IS NOT NULL
               )
               AND NOT EXISTS (
                 SELECT 1 FROM held_dispatches WHERE instr(held_dispatches.payload, b.id) > 0
               )
             ORDER BY b.stored_at_ms, b.id
             LIMIT ?",
        )
        .bind(query.stored_before_ms)
        .bind(query.stored_before_ms)
        .bind(conversation.clone())
        .bind(conversation)
        .bind(json_ids(&query.except_conversations))
        .bind(i64::try_from(query.limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StoredMediaInfo {
                    media_id: parse_media_id(row.get("id"))?,
                    size_bytes: u64::try_from(row.get::<i64, _>("size_bytes")).unwrap_or(0),
                    stored_at_ms: row.get::<Option<i64>, _>("stored_at_ms").unwrap_or(0),
                })
            })
            .collect()
    }

    async fn purge_media(&self, media_ids: &[MediaId], purged_at_ms: i64) -> StorageResult<u64> {
        if media_ids.is_empty() {
            return Ok(0);
        }
        let ids = json_ids(media_ids);
        let mut transaction = self.pool.begin().await?;
        let freed: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(length(contents)), 0) FROM media_blobs
             WHERE id IN (SELECT value FROM json_each(?)) AND purged_at_ms IS NULL",
        )
        .bind(&ids)
        .fetch_one(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE media_blobs SET contents = x'', purged_at_ms = ?
             WHERE id IN (SELECT value FROM json_each(?)) AND purged_at_ms IS NULL",
        )
        .bind(purged_at_ms)
        .bind(&ids)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(u64::try_from(freed).unwrap_or(0))
    }

    async fn stored_media_bytes(&self) -> StorageResult<u64> {
        let total: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(length(contents)), 0)
             FROM media_blobs INDEXED BY media_blobs_unpurged_idx
             WHERE purged_at_ms IS NULL",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    async fn media_conversations(&self) -> StorageResult<Vec<ConversationId>> {
        let rows = sqlx::query(
            "SELECT DISTINCT conversation_id FROM message_media
             WHERE conversation_id IS NOT NULL
               AND media_id IN (
                 SELECT id FROM media_blobs INDEXED BY media_blobs_unpurged_idx
                 WHERE purged_at_ms IS NULL
               )
             ORDER BY conversation_id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| parse_conversation_id(row.get("conversation_id")))
            .collect()
    }

    async fn reclaim_space(&self) -> StorageResult<()> {
        sqlx::query("PRAGMA incremental_vacuum")
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl DispatchStore for SqliteStorage {
    async fn enqueue_dispatch(&self, dispatch: &Dispatch) -> StorageResult<()> {
        insert_dispatch(&self.pool, dispatch).await
    }

    async fn pending_dispatches(&self) -> StorageResult<Vec<Dispatch>> {
        let rows =
            sqlx::query("SELECT payload FROM dispatches WHERE state = 'pending' ORDER BY rowid")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|row| serde_json::from_str(row.get("payload")).map_err(Into::into))
            .collect()
    }

    async fn dispatch(&self, dispatch_id: DispatchId) -> StorageResult<Option<Dispatch>> {
        get_json(&self.pool, "dispatches", "id", dispatch_id.to_string()).await
    }

    async fn acknowledge_dispatch(
        &self,
        dispatch_id: DispatchId,
        native_id: String,
        parts: Vec<String>,
    ) -> StorageResult<Vec<Dispatch>> {
        let mut transaction = self.pool.begin().await?;
        let row = sqlx::query("SELECT payload FROM dispatches WHERE id = ?")
            .bind(dispatch_id.to_string())
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(StorageError::DispatchNotFound(dispatch_id))?;
        let mut dispatch: Dispatch = serde_json::from_str(row.get("payload"))?;
        dispatch.state = DispatchState::Acknowledged {
            native_id: native_id.clone(),
        };
        sqlx::query("UPDATE dispatches SET waiting_for = ?, state = ?, payload = ? WHERE id = ?")
            .bind(None::<String>)
            .bind(state_name(&dispatch.state))
            .bind(serde_json::to_string(&dispatch)?)
            .bind(dispatch.id.to_string())
            .execute(&mut *transaction)
            .await?;
        let Some(copy) = acknowledged_copy(&dispatch, &native_id, parts) else {
            transaction.commit().await?;
            return Ok(Vec::new());
        };
        let message_id = copy.message_id;
        sqlx::query(
            "INSERT INTO message_copies (message_id, endpoint_id, platform_message_id, sent, payload)
             VALUES (?, ?, ?, 1, ?)
             ON CONFLICT(message_id, endpoint_id) DO UPDATE SET
               platform_message_id = excluded.platform_message_id,
               sent = 1,
               payload = excluded.payload",
        )
        .bind(copy.message_id.to_string())
        .bind(copy.endpoint_id.to_string())
        .bind(&copy.native_id)
        .bind(serde_json::to_string(&copy)?)
        .execute(&mut *transaction)
        .await?;
        put_sqlite_parts(&mut transaction, &copy).await?;

        let rows = sqlx::query(
            "SELECT payload FROM dispatches WHERE state = 'blocked' AND waiting_for = ? AND target_endpoint = ?",
        )
        .bind(message_id.to_string())
        .bind(dispatch.to.endpoint_id.to_string())
        .fetch_all(&mut *transaction)
        .await?;
        let mut released = Vec::new();
        if rows.is_empty() {
            transaction.commit().await?;
            return Ok(released);
        }
        let parent_row = sqlx::query("SELECT payload FROM messages WHERE id = ?")
            .bind(message_id.to_string())
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(StorageError::MessageNotFound(message_id))?;
        let parent: Message = serde_json::from_str(parent_row.get("payload"))?;
        for row in rows {
            let mut blocked: Dispatch = serde_json::from_str(row.get("payload"))?;
            release_blocked(&mut blocked, parent.clone(), &copy);
            sqlx::query(
                "UPDATE dispatches SET waiting_for = ?, state = ?, payload = ? WHERE id = ?",
            )
            .bind(None::<String>)
            .bind(state_name(&blocked.state))
            .bind(serde_json::to_string(&blocked)?)
            .bind(blocked.id.to_string())
            .execute(&mut *transaction)
            .await?;
            released.push(blocked);
        }
        transaction.commit().await?;
        Ok(released)
    }

    async fn fail_dispatch(&self, dispatch_id: DispatchId, reason: String) -> StorageResult<()> {
        let row = sqlx::query("SELECT payload FROM dispatches WHERE id = ?")
            .bind(dispatch_id.to_string())
            .fetch_optional(&self.pool)
            .await?
            .ok_or(StorageError::DispatchNotFound(dispatch_id))?;
        let mut dispatch: Dispatch = serde_json::from_str(row.get("payload"))?;
        dispatch.state = DispatchState::Failed { reason };
        sqlx::query("UPDATE dispatches SET waiting_for = ?, state = ?, payload = ? WHERE id = ?")
            .bind(None::<String>)
            .bind(state_name(&dispatch.state))
            .bind(serde_json::to_string(&dispatch)?)
            .bind(dispatch.id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl ProvisioningStash for SqliteStorage {
    async fn stash_provisioning_message(
        &self,
        conversation_id: ConversationId,
        message_id: MessageId,
        origin_endpoint: EndpointId,
        provision_title: &str,
    ) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO provisioning_stash
                 (conversation_id, message_id, origin_endpoint, provision_title)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(conversation_id, message_id) DO NOTHING",
        )
        .bind(conversation_id.to_string())
        .bind(message_id.to_string())
        .bind(origin_endpoint.to_string())
        .bind(provision_title)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn drain_provisioning_stash(
        &self,
        conversation_id: ConversationId,
    ) -> StorageResult<Vec<(Message, EndpointId, String)>> {
        let mut transaction = self.pool.begin().await?;
        // Join the message body back on; ORDER BY rowid preserves insertion
        // order. Rows whose message vanished are dropped by the inner join.
        let rows = sqlx::query(
            "SELECT stash.origin_endpoint, stash.provision_title, messages.payload AS message
             FROM provisioning_stash AS stash
             JOIN messages ON messages.id = stash.message_id
             WHERE stash.conversation_id = ?
             ORDER BY stash.rowid",
        )
        .bind(conversation_id.to_string())
        .fetch_all(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM provisioning_stash WHERE conversation_id = ?")
            .bind(conversation_id.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;

        let mut drained = Vec::with_capacity(rows.len());
        for row in rows {
            let message: Message = serde_json::from_str(row.get("message"))?;
            let origin_endpoint = parse_endpoint_id(row.get("origin_endpoint"))?;
            let provision_title: String = row.get("provision_title");
            drained.push((message, origin_endpoint, provision_title));
        }
        Ok(drained)
    }

    async fn stashed_conversations(&self) -> StorageResult<Vec<ConversationId>> {
        let rows = sqlx::query("SELECT DISTINCT conversation_id FROM provisioning_stash")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                uuid::Uuid::parse_str(row.get("conversation_id"))
                    .map(ConversationId)
                    .map_err(|err| StorageError::Identifier(err.to_string()))
            })
            .collect()
    }
}

#[async_trait]
impl ObservationStore for SqliteStorage {
    async fn log_observed(
        &self,
        mut observed: ObservedMessage,
        chat_title: Option<String>,
    ) -> StorageResult<ObservedMessage> {
        let mut transaction = self.pool.begin().await?;
        // A row already recorded as outgoing stays outgoing: the platform
        // reporting our own send back must not relabel it as incoming.
        let existing_message = sqlx::query(
            "SELECT payload FROM observed_messages
             WHERE connector_id = ? AND chat_id = ? AND platform_message_id = ?",
        )
        .bind(observed.connector_id.to_string())
        .bind(&observed.chat_id)
        .bind(&observed.native_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(row) = existing_message {
            let stored: ObservedMessage = serde_json::from_str(row.get("payload"))?;
            if stored.direction == ObservedDirection::Outgoing {
                observed.direction = ObservedDirection::Outgoing;
                // So does the client that sent it: a client skips its own
                // messages by it, echoes included.
                observed.sent_by = observed.sent_by.or(stored.sent_by);
            }
        }
        sqlx::query(
            "INSERT INTO observed_messages
               (connector_id, chat_id, platform_message_id, timestamp_ms, payload)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(connector_id, chat_id, platform_message_id) DO UPDATE SET
               timestamp_ms = excluded.timestamp_ms,
               payload = excluded.payload",
        )
        .bind(observed.connector_id.to_string())
        .bind(&observed.chat_id)
        .bind(&observed.native_id)
        .bind(observed.timestamp_ms)
        .bind(serde_json::to_string(&observed)?)
        .execute(&mut *transaction)
        .await?;

        // Fold the message into the chat summary. The title updates only when the
        // message carried one (COALESCE keeps the stored title otherwise); the
        // preview and timestamp advance only when this message is at least as
        // recent as the stored one, so an out-of-order replay of an older message
        // does not rewind the summary.
        let summary = ObservedChat {
            connector_id: observed.connector_id.clone(),
            platform: observed.platform.clone(),
            chat_id: observed.chat_id.clone(),
            title: chat_title.clone(),
            last_message_ts: observed.timestamp_ms,
            last_message_preview: observed.preview(),
        };
        let existing = sqlx::query(
            "SELECT payload FROM observed_chats WHERE connector_id = ? AND chat_id = ?",
        )
        .bind(observed.connector_id.to_string())
        .bind(&observed.chat_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let merged = match existing {
            Some(row) => {
                let mut stored: ObservedChat = serde_json::from_str(row.get("payload"))?;
                if chat_title.is_some() {
                    stored.title = chat_title;
                }
                if summary.last_message_ts >= stored.last_message_ts {
                    stored.last_message_ts = summary.last_message_ts;
                    stored.last_message_preview = summary.last_message_preview;
                }
                stored
            }
            None => summary,
        };
        sqlx::query(
            "INSERT INTO observed_chats (connector_id, chat_id, last_message_ts, payload)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(connector_id, chat_id) DO UPDATE SET
               last_message_ts = excluded.last_message_ts,
               payload = excluded.payload",
        )
        .bind(merged.connector_id.to_string())
        .bind(&merged.chat_id)
        .bind(merged.last_message_ts)
        .bind(serde_json::to_string(&merged)?)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(observed)
    }

    async fn mark_observed_deleted(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
        native_id: &str,
    ) -> StorageResult<Option<ObservedMessage>> {
        update_observed(&self.pool, connector_id, chat_id, native_id, |observed| {
            observed.deleted = true;
        })
        .await
    }

    async fn mark_observed_edited(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
        native_id: &str,
        text: Option<String>,
    ) -> StorageResult<Option<ObservedMessage>> {
        update_observed(&self.pool, connector_id, chat_id, native_id, |observed| {
            observed.text = text;
            observed.edited = true;
        })
        .await
    }

    async fn rename_observed_chat(
        &self,
        connector_id: &ConnectorId,
        from_chat_id: &str,
        to_chat_id: &str,
    ) -> StorageResult<()> {
        if from_chat_id == to_chat_id {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;

        // The chat id lives in the payload as well as the key columns, so rows
        // are re-encoded rather than moved with a bare UPDATE. `OR IGNORE`
        // leaves a row already recorded under the destination alone: that is
        // the form the chat is known by now.
        let rows = sqlx::query(
            "SELECT payload FROM observed_messages WHERE connector_id = ? AND chat_id = ?",
        )
        .bind(connector_id.to_string())
        .bind(from_chat_id)
        .fetch_all(&mut *transaction)
        .await?;
        for row in rows {
            let mut observed: ObservedMessage = serde_json::from_str(row.get("payload"))?;
            observed.chat_id = to_chat_id.to_owned();
            sqlx::query(
                "INSERT OR IGNORE INTO observed_messages
                   (connector_id, chat_id, platform_message_id, timestamp_ms, payload)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(connector_id.to_string())
            .bind(to_chat_id)
            .bind(&observed.native_id)
            .bind(observed.timestamp_ms)
            .bind(serde_json::to_string(&observed)?)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query("DELETE FROM observed_messages WHERE connector_id = ? AND chat_id = ?")
            .bind(connector_id.to_string())
            .bind(from_chat_id)
            .execute(&mut *transaction)
            .await?;

        let summary = sqlx::query(
            "SELECT payload FROM observed_chats WHERE connector_id = ? AND chat_id = ?",
        )
        .bind(connector_id.to_string())
        .bind(from_chat_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(row) = summary {
            let mut moved: ObservedChat = serde_json::from_str(row.get("payload"))?;
            moved.chat_id = to_chat_id.to_owned();
            let existing = sqlx::query(
                "SELECT payload FROM observed_chats WHERE connector_id = ? AND chat_id = ?",
            )
            .bind(connector_id.to_string())
            .bind(to_chat_id)
            .fetch_optional(&mut *transaction)
            .await?;
            // Both forms have a summary: keep the more recent activity, and keep
            // whichever title is known.
            if let Some(existing) = existing {
                let existing: ObservedChat = serde_json::from_str(existing.get("payload"))?;
                if existing.last_message_ts >= moved.last_message_ts {
                    moved.last_message_ts = existing.last_message_ts;
                    moved.last_message_preview = existing.last_message_preview;
                }
                moved.title = existing.title.or(moved.title);
            }
            sqlx::query(
                "INSERT INTO observed_chats (connector_id, chat_id, last_message_ts, payload)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(connector_id, chat_id) DO UPDATE SET
                   last_message_ts = excluded.last_message_ts,
                   payload = excluded.payload",
            )
            .bind(connector_id.to_string())
            .bind(to_chat_id)
            .bind(moved.last_message_ts)
            .bind(serde_json::to_string(&moved)?)
            .execute(&mut *transaction)
            .await?;
            sqlx::query("DELETE FROM observed_chats WHERE connector_id = ? AND chat_id = ?")
                .bind(connector_id.to_string())
                .bind(from_chat_id)
                .execute(&mut *transaction)
                .await?;
        }

        transaction.commit().await?;
        Ok(())
    }

    async fn list_observed_chats(&self) -> StorageResult<Vec<ObservedChat>> {
        let rows = sqlx::query("SELECT payload FROM observed_chats ORDER BY last_message_ts DESC")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| serde_json::from_str(row.get("payload")).map_err(Into::into))
            .collect()
    }

    async fn observed_chat(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
    ) -> StorageResult<Option<ObservedChat>> {
        let row = sqlx::query(
            "SELECT payload FROM observed_chats WHERE connector_id = ? AND chat_id = ?",
        )
        .bind(connector_id.to_string())
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| serde_json::from_str(row.get("payload")).map_err(Into::into))
            .transpose()
    }

    async fn observed_messages(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
        before_ms: Option<i64>,
        limit: u32,
    ) -> StorageResult<Vec<ObservedMessage>> {
        let rows = sqlx::query(
            "SELECT payload FROM observed_messages
             WHERE connector_id = ? AND chat_id = ? AND (? IS NULL OR timestamp_ms < ?)
             ORDER BY timestamp_ms DESC
             LIMIT ?",
        )
        .bind(connector_id.to_string())
        .bind(chat_id)
        .bind(before_ms)
        .bind(before_ms)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| serde_json::from_str(row.get("payload")).map_err(Into::into))
            .collect()
    }
}

#[async_trait]
impl SettingsOverrides for SqliteStorage {
    async fn settings_overrides(&self) -> StorageResult<Vec<StoredSetting>> {
        let rows = sqlx::query("SELECT key, value, updated_by FROM settings ORDER BY key")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| StoredSetting {
                key: row.get("key"),
                value: row.get("value"),
                updated_by: row.get("updated_by"),
            })
            .collect())
    }

    async fn write_settings_overrides(
        &self,
        deleted: &[String],
        upserted: Option<&StoredSetting>,
        updated_at_ms: i64,
    ) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        for key in deleted {
            sqlx::query("DELETE FROM settings WHERE key = ?")
                .bind(key)
                .execute(&mut *transaction)
                .await?;
        }
        if let Some(setting) = upserted {
            sqlx::query(
                "INSERT INTO settings (key, value, updated_by, updated_at_ms) VALUES (?, ?, ?, ?)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value, updated_by = excluded.updated_by,
                   updated_at_ms = excluded.updated_at_ms",
            )
            .bind(&setting.key)
            .bind(&setting.value)
            .bind(&setting.updated_by)
            .bind(updated_at_ms)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

#[async_trait]
impl AnnouncementLog for SqliteStorage {
    async fn announced_ids(&self) -> StorageResult<HashSet<String>> {
        let rows = sqlx::query("SELECT id FROM announcements")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|row| row.get("id")).collect())
    }

    async fn record_announced(&self, ids: &[String], at_ms: i64) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        for id in ids {
            sqlx::query(
                "INSERT INTO announcements (id, announced_at_ms) VALUES (?, ?)
                 ON CONFLICT(id) DO NOTHING",
            )
            .bind(id)
            .bind(at_ms)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

#[async_trait]
impl PanelTokens for SqliteStorage {
    async fn put_panel_token(
        &self,
        key: &str,
        action: &str,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> StorageResult<bool> {
        // One statement: insert, or replace a row holding the same action or
        // an expired one. A live row with another action is left alone, and
        // no row is written.
        let result = sqlx::query(
            "INSERT INTO panel_tokens (key, action, expires_at) VALUES (?1, ?2, ?4)
             ON CONFLICT(key) DO UPDATE SET
               action = excluded.action, expires_at = excluded.expires_at
             WHERE panel_tokens.action = excluded.action OR panel_tokens.expires_at < ?3",
        )
        .bind(key)
        .bind(action)
        .bind(now_ms)
        .bind(expires_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn panel_token(&self, key: &str, now_ms: i64) -> StorageResult<Option<String>> {
        let row = sqlx::query("SELECT action FROM panel_tokens WHERE key = ? AND expires_at >= ?")
            .bind(key)
            .bind(now_ms)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| row.get("action")))
    }

    async fn purge_panel_tokens(&self, now_ms: i64) -> StorageResult<u64> {
        let result = sqlx::query("DELETE FROM panel_tokens WHERE expires_at < ?")
            .bind(now_ms)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}

#[async_trait]
impl SettingsDeclarations for SqliteStorage {
    async fn put_settings_declaration(
        &self,
        declaration: &SettingsDeclaration,
        updated_at_ms: i64,
    ) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO settings_declarations
               (owner_kind, owner_id, descriptor, json_schema, base_json, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(owner_kind, owner_id) DO UPDATE SET
               descriptor = excluded.descriptor, json_schema = excluded.json_schema,
               base_json = excluded.base_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(declaration.owner.kind())
        .bind(declaration.owner.id())
        .bind(&declaration.descriptor)
        .bind(&declaration.json_schema)
        .bind(&declaration.base_json)
        .bind(updated_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn settings_declarations(&self) -> StorageResult<Vec<SettingsDeclaration>> {
        let rows = sqlx::query(
            "SELECT owner_kind, owner_id, descriptor, json_schema, base_json
             FROM settings_declarations ORDER BY owner_kind, owner_id",
        )
        .fetch_all(&self.pool)
        .await?;
        // The table's CHECK admits only the kinds SettingsOwner knows.
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let kind: String = row.get("owner_kind");
                Some(SettingsDeclaration {
                    owner: SettingsOwner::from_parts(&kind, row.get("owner_id"))?,
                    descriptor: row.get("descriptor"),
                    json_schema: row.get("json_schema"),
                    base_json: row.get("base_json"),
                })
            })
            .collect())
    }
}

/// Load one observed message, apply a mutation, and persist it, returning the
/// updated row. A `None` result means the message was never observed. Used by the
/// edit/delete markers so their read-modify-write stays atomic in one place.
async fn update_observed(
    pool: &SqlitePool,
    connector_id: &ConnectorId,
    chat_id: &str,
    native_id: &str,
    mutate: impl FnOnce(&mut ObservedMessage),
) -> StorageResult<Option<ObservedMessage>> {
    let mut transaction = pool.begin().await?;
    let row = sqlx::query(
        "SELECT payload FROM observed_messages
         WHERE connector_id = ? AND chat_id = ? AND platform_message_id = ?",
    )
    .bind(connector_id.to_string())
    .bind(chat_id)
    .bind(native_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(row) = row else {
        transaction.commit().await?;
        return Ok(None);
    };
    let mut observed: ObservedMessage = serde_json::from_str(row.get("payload"))?;
    mutate(&mut observed);
    sqlx::query(
        "UPDATE observed_messages SET payload = ?
         WHERE connector_id = ? AND chat_id = ? AND platform_message_id = ?",
    )
    .bind(serde_json::to_string(&observed)?)
    .bind(connector_id.to_string())
    .bind(chat_id)
    .bind(native_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Some(observed))
}

fn thread_key(address: &ChatAddress) -> String {
    address.thread_id.clone().unwrap_or_default()
}

fn parse_endpoint_id(value: &str) -> StorageResult<EndpointId> {
    uuid::Uuid::parse_str(value)
        .map(EndpointId)
        .map_err(|err| StorageError::Identifier(err.to_string()))
}

async fn put_sqlite_copy(pool: &SqlitePool, copy: MessageCopy, sent: bool) -> StorageResult<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "INSERT INTO message_copies (message_id, endpoint_id, platform_message_id, sent, payload)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(message_id, endpoint_id) DO UPDATE SET
           platform_message_id = excluded.platform_message_id,
           sent = MAX(message_copies.sent, excluded.sent),
           payload = excluded.payload",
    )
    .bind(copy.message_id.to_string())
    .bind(copy.endpoint_id.to_string())
    .bind(&copy.native_id)
    .bind(i64::from(sent))
    .bind(serde_json::to_string(&copy)?)
    .execute(&mut *transaction)
    .await?;
    put_sqlite_parts(&mut transaction, &copy).await?;
    transaction.commit().await?;
    Ok(())
}

/// Index a sent copy's parts (plan 098), so a reply or a delete naming one
/// resolves to its message.
async fn put_sqlite_parts(
    connection: &mut SqliteConnection,
    copy: &MessageCopy,
) -> StorageResult<()> {
    for part in &copy.parts {
        sqlx::query(
            "INSERT INTO message_copy_parts (endpoint_id, platform_message_id, message_id)
             VALUES (?, ?, ?)
             ON CONFLICT(endpoint_id, platform_message_id) DO UPDATE SET
               message_id = excluded.message_id",
        )
        .bind(copy.endpoint_id.to_string())
        .bind(part)
        .bind(copy.message_id.to_string())
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

#[async_trait]
impl ChatProfileStore for SqliteStorage {
    async fn chat_profile(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
    ) -> StorageResult<Option<ChatProfile>> {
        let row =
            sqlx::query("SELECT payload FROM chat_profiles WHERE connector_id = ? AND chat_id = ?")
                .bind(&connector_id.0)
                .bind(chat_id)
                .fetch_optional(&self.pool)
                .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }

    async fn put_chat_profile(&self, profile: &ChatProfile) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO chat_profiles (connector_id, chat_id, payload) VALUES (?, ?, ?)
             ON CONFLICT(connector_id, chat_id) DO UPDATE SET payload = excluded.payload",
        )
        .bind(&profile.connector_id.0)
        .bind(&profile.chat_id)
        .bind(serde_json::to_string(profile)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn put_known_chats(
        &self,
        connector_id: &ConnectorId,
        chats: &[ListedChat],
        page: Option<&ChatListPage>,
    ) -> StorageResult<()> {
        let list_id = page.map(|page| page.list_id.as_str());
        let mut tx = self.pool.begin().await?;
        for chat in chats {
            // A chat only added keeps the list that last named it.
            sqlx::query(
                "INSERT INTO known_chats (connector_id, chat_id, payload, list_id)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(connector_id, chat_id) DO UPDATE SET payload = excluded.payload,
                 list_id = COALESCE(excluded.list_id, known_chats.list_id)",
            )
            .bind(&connector_id.0)
            .bind(&chat.chat_id)
            .bind(serde_json::to_string(chat)?)
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
        }
        if let Some(page) = page.filter(|page| page.last) {
            sqlx::query(
                "DELETE FROM known_chats
                 WHERE connector_id = ? AND (list_id IS NULL OR list_id != ?)",
            )
            .bind(&connector_id.0)
            .bind(&page.list_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn list_known_chats(&self) -> StorageResult<Vec<(ConnectorId, ListedChat)>> {
        let rows = sqlx::query("SELECT connector_id, payload FROM known_chats")
            .fetch_all(&self.pool)
            .await?;
        let mut chats = rows
            .into_iter()
            .map(|row| {
                let chat: ListedChat = serde_json::from_str(row.get("payload"))?;
                Ok((ConnectorId(row.get("connector_id")), chat))
            })
            .collect::<StorageResult<Vec<_>>>()?;
        chats.sort_by(|(a, x), (b, y)| {
            (&a.0, x.name.display(), &x.chat_id).cmp(&(&b.0, y.name.display(), &y.chat_id))
        });
        Ok(chats)
    }

    async fn known_chat(
        &self,
        connector_id: &ConnectorId,
        chat_id: &str,
    ) -> StorageResult<Option<ListedChat>> {
        let row =
            sqlx::query("SELECT payload FROM known_chats WHERE connector_id = ? AND chat_id = ?")
                .bind(&connector_id.0)
                .bind(chat_id)
                .fetch_optional(&self.pool)
                .await?;
        row.map(|row| serde_json::from_str(row.get("payload")))
            .transpose()
            .map_err(Into::into)
    }
}

/// `table` and `key_column` are `'static` so that only names written in this
/// file can reach the SQL text; the values travel as bound parameters.
async fn upsert_json<T: serde::Serialize>(
    pool: &SqlitePool,
    table: &'static str,
    key_column: &'static str,
    key: String,
    value: &T,
) -> StorageResult<()> {
    let sql = format!(
        "INSERT INTO {table} ({key_column}, payload) VALUES (?, ?)
         ON CONFLICT({key_column}) DO UPDATE SET payload = excluded.payload"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(key)
        .bind(serde_json::to_string(value)?)
        .execute(pool)
        .await?;
    Ok(())
}

/// As [`upsert_json`]: only `'static` names reach the SQL text.
async fn get_json<T: serde::de::DeserializeOwned>(
    pool: &SqlitePool,
    table: &'static str,
    key_column: &'static str,
    key: String,
) -> StorageResult<Option<T>> {
    let sql = format!("SELECT payload FROM {table} WHERE {key_column} = ?");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(key)
        .fetch_optional(pool)
        .await?;
    row.map(|row| serde_json::from_str(row.get("payload")))
        .transpose()
        .map_err(Into::into)
}

async fn insert_dispatch(pool: &SqlitePool, dispatch: &Dispatch) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO dispatches (id, target_endpoint, message_id, waiting_for, state, payload)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(dispatch.id.to_string())
    .bind(dispatch.to.endpoint_id.to_string())
    .bind(dispatch.message_id().map(|id| id.to_string()))
    .bind(waiting_for(dispatch).map(|id| id.to_string()))
    .bind(state_name(&dispatch.state))
    .bind(serde_json::to_string(dispatch)?)
    .execute(pool)
    .await?;
    Ok(())
}

fn waiting_for(dispatch: &Dispatch) -> Option<MessageId> {
    match dispatch.state {
        DispatchState::Blocked { waiting_for } => Some(waiting_for),
        _ => None,
    }
}

fn state_name(state: &DispatchState) -> &'static str {
    match state {
        DispatchState::Pending => "pending",
        DispatchState::Blocked { .. } => "blocked",
        DispatchState::Acknowledged { .. } => "acknowledged",
        DispatchState::Failed { .. } => "failed",
    }
}

type Transaction<'a> = sqlx::Transaction<'a, sqlx::Sqlite>;

/// Read a conversation inside a transaction, for a read-modify-write that must
/// not race another writer.
async fn conversation_in(
    transaction: &mut Transaction<'_>,
    conversation_id: ConversationId,
) -> StorageResult<Conversation> {
    let row = sqlx::query("SELECT payload FROM conversations WHERE id = ?")
        .bind(conversation_id.to_string())
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(StorageError::ConversationNotFound(conversation_id))?;
    Ok(serde_json::from_str(row.get("payload"))?)
}

/// Rewrite a conversation's payload only. Its identity columns never change
/// after creation.
async fn update_conversation_payload(
    transaction: &mut Transaction<'_>,
    conversation: &Conversation,
) -> StorageResult<()> {
    sqlx::query("UPDATE conversations SET payload = ? WHERE id = ?")
        .bind(serde_json::to_string(conversation)?)
        .bind(conversation.id.to_string())
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

/// Index an endpoint under its conversation. Idempotent.
async fn insert_conversation_endpoint(
    transaction: &mut Transaction<'_>,
    conversation_id: ConversationId,
    endpoint_id: EndpointId,
) -> StorageResult<()> {
    sqlx::query(
        "INSERT INTO conversation_endpoints (endpoint_id, conversation_id) VALUES (?, ?)
         ON CONFLICT(endpoint_id) DO UPDATE SET conversation_id = excluded.conversation_id",
    )
    .bind(endpoint_id.to_string())
    .bind(conversation_id.to_string())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

#[async_trait]
impl HealthStore for SqliteStorage {
    async fn health_problems(&self) -> StorageResult<Vec<StoredProblem>> {
        let rows = sqlx::query("SELECT since_ms, payload FROM health_problems ORDER BY key")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StoredProblem {
                    problem: serde_json::from_str(row.get("payload"))?,
                    since_ms: row.get("since_ms"),
                })
            })
            .collect()
    }

    async fn set_health_problems(&self, problems: &[StoredProblem]) -> StorageResult<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("DELETE FROM health_problems")
            .execute(&mut *transaction)
            .await?;
        for stored in problems {
            sqlx::query("INSERT INTO health_problems (key, since_ms, payload) VALUES (?, ?, ?)")
                .bind(&stored.problem.key)
                .bind(stored.since_ms)
                .bind(serde_json::to_string(&stored.problem)?)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn health_ignores(&self) -> StorageResult<BTreeSet<String>> {
        let rows = sqlx::query("SELECT key FROM health_ignores")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|row| row.get("key")).collect())
    }

    async fn set_health_ignored(&self, key: &str, ignored: bool) -> StorageResult<()> {
        let query = if ignored {
            "INSERT OR IGNORE INTO health_ignores (key) VALUES (?)"
        } else {
            "DELETE FROM health_ignores WHERE key = ?"
        };
        sqlx::query(query).bind(key).execute(&self.pool).await?;
        Ok(())
    }

    async fn hold_dispatch(&self, dispatch: &Dispatch, pause: &HealthPause) -> StorageResult<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO held_dispatches (id, pause, held_at_ms, payload)
             VALUES (?, ?, ?, ?)",
        )
        .bind(dispatch.id.to_string())
        .bind(serde_json::to_string(pause)?)
        .bind(wall_clock_ms())
        .bind(serde_json::to_string(dispatch)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn held_dispatches(&self) -> StorageResult<Vec<HeldDispatch>> {
        let rows =
            sqlx::query("SELECT pause, held_at_ms, payload FROM held_dispatches ORDER BY rowid")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter().map(held_from_row).collect()
    }

    async fn release_held(&self, pause: &HealthPause) -> StorageResult<Vec<HeldDispatch>> {
        let pause = serde_json::to_string(pause)?;
        let mut transaction = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT pause, held_at_ms, payload FROM held_dispatches WHERE pause = ? ORDER BY rowid",
        )
        .bind(&pause)
        .fetch_all(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM held_dispatches WHERE pause = ?")
            .bind(&pause)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        rows.into_iter().map(held_from_row).collect()
    }

    async fn dead_letters(&self, offset: usize, limit: usize) -> StorageResult<Vec<Dispatch>> {
        let rows = sqlx::query(
            "SELECT payload FROM dispatches WHERE state = 'failed'
             ORDER BY rowid DESC LIMIT ? OFFSET ?",
        )
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .bind(i64::try_from(offset).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| serde_json::from_str(row.get("payload")).map_err(Into::into))
            .collect()
    }
}

fn held_from_row(row: sqlx::sqlite::SqliteRow) -> StorageResult<HeldDispatch> {
    Ok(HeldDispatch {
        pause: serde_json::from_str(row.get("pause"))?,
        held_at_ms: row.get("held_at_ms"),
        dispatch: serde_json::from_str(row.get("payload"))?,
    })
}

#[async_trait]
impl ReactionStore for SqliteStorage {
    async fn reaction_summary(&self, message: MessageId) -> StorageResult<Option<StoredSummary>> {
        let row =
            sqlx::query("SELECT endpoint_id, counts FROM reaction_summaries WHERE message_id = ?")
                .bind(message.to_string())
                .fetch_optional(&self.pool)
                .await?;
        row.map(|row| {
            Ok(StoredSummary {
                endpoint: parse_endpoint_id(row.get("endpoint_id"))?,
                counts: serde_json::from_str(row.get("counts"))?,
            })
        })
        .transpose()
    }

    async fn put_reaction_summary(
        &self,
        message: MessageId,
        summary: &StoredSummary,
    ) -> StorageResult<()> {
        sqlx::query(
            "INSERT INTO reaction_summaries (message_id, endpoint_id, counts, updated_at_ms)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (message_id) DO UPDATE SET endpoint_id = excluded.endpoint_id,
             counts = excluded.counts, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(message.to_string())
        .bind(summary.endpoint.to_string())
        .bind(serde_json::to_string(&summary.counts)?)
        .bind(wall_clock_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn reactions_at(
        &self,
        message: MessageId,
        endpoint: EndpointId,
    ) -> StorageResult<Vec<StoredReaction>> {
        let rows = sqlx::query(
            "SELECT reactor, emoji FROM reactions
             WHERE message_id = ? AND endpoint_id = ? ORDER BY reactor",
        )
        .bind(message.to_string())
        .bind(endpoint.to_string())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| StoredReaction {
                reactor: row.get("reactor"),
                emoji: row.get("emoji"),
            })
            .collect())
    }

    async fn set_reaction(
        &self,
        message: MessageId,
        endpoint: EndpointId,
        reactor: &str,
        emoji: Option<&str>,
    ) -> StorageResult<()> {
        let query = match emoji {
            Some(emoji) => sqlx::query(
                "INSERT INTO reactions (message_id, endpoint_id, reactor, emoji, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (message_id, endpoint_id, reactor)
                 DO UPDATE SET emoji = excluded.emoji, updated_at_ms = excluded.updated_at_ms",
            )
            .bind(message.to_string())
            .bind(endpoint.to_string())
            .bind(reactor)
            .bind(emoji)
            .bind(wall_clock_ms()),
            None => sqlx::query(
                "DELETE FROM reactions WHERE message_id = ? AND endpoint_id = ? AND reactor = ?",
            )
            .bind(message.to_string())
            .bind(endpoint.to_string())
            .bind(reactor),
        };
        query.execute(&self.pool).await?;
        Ok(())
    }
}

fn parse_message_id(value: &str) -> StorageResult<MessageId> {
    uuid::Uuid::parse_str(value)
        .map(MessageId)
        .map_err(|err| StorageError::Identifier(err.to_string()))
}

fn parse_media_id(value: &str) -> StorageResult<MediaId> {
    uuid::Uuid::parse_str(value)
        .map(MediaId)
        .map_err(|err| StorageError::Identifier(err.to_string()))
}

fn parse_conversation_id(value: &str) -> StorageResult<ConversationId> {
    uuid::Uuid::parse_str(value)
        .map(ConversationId)
        .map_err(|err| StorageError::Identifier(err.to_string()))
}

/// Ids as a JSON array, bound as one parameter and read back with
/// `json_each`, so a list of any length needs no generated SQL.
fn json_ids<T: ToString>(ids: &[T]) -> String {
    serde_json::Value::from(ids.iter().map(ToString::to_string).collect::<Vec<_>>()).to_string()
}
