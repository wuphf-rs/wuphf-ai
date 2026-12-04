//! Media retention (plan 096): stored media loses its bytes once it is older
//! than `media_retention.max_age_days`, or, oldest first, while all stored
//! media together is over `media_retention.max_total_mb`.
//!
//! A purge keeps the media's row and metadata, so every message, copy, reply
//! and edit stays resolvable; only the bytes go. Storage never offers media
//! still needed (in flight, held, stashed, or a chat picture), see
//! [`wuphf_storage::MediaStore::purgeable_media`]. A `[chats]` block changes
//! the age for one conversation (`media_max_age_days`) or keeps its media out
//! of both passes (`keep_media`).

use wuphf_model::{ConversationId, MediaId};
use wuphf_storage::{PurgeableMedia, Storage, StoredMediaInfo};

use crate::{Core, CoreError, MediaRetentionSettings, RoutingConfig};

/// How many media one storage call offers and purges.
const BATCH: usize = 500;

/// What one [`Core::sweep_media`] removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaSweep {
    /// Unreferenced uploads deleted whole.
    pub pruned_orphans: u64,
    /// Media whose bytes were purged.
    pub purged: u64,
    /// The bytes those purges freed.
    pub freed_bytes: u64,
    /// How far stored media is still over the size cap because nothing left
    /// may be purged (in flight, or kept by `keep_media`); 0 when it fits.
    pub over_cap_bytes: u64,
}

impl MediaSweep {
    pub fn removed_anything(&self) -> bool {
        self.pruned_orphans > 0 || self.purged > 0
    }
}

/// What the `[chats]` blocks say about the conversations holding media.
#[derive(Debug, Default)]
struct Overrides {
    /// Conversations whose media is never purged (`keep_media = true`).
    kept: Vec<ConversationId>,
    /// Conversations with their own age limit (`media_max_age_days`), in
    /// milliseconds; `None` for no age limit.
    custom: Vec<(ConversationId, Option<i64>)>,
}

impl<S> Core<S>
where
    S: Storage,
{
    /// Prune orphaned uploads stored before `orphan_cutoff_ms`, then purge
    /// the bytes of the media the `media_retention` settings no longer keep,
    /// and give the freed space back to the operating system.
    pub async fn sweep_media(
        &self,
        now_ms: i64,
        orphan_cutoff_ms: i64,
    ) -> Result<MediaSweep, CoreError> {
        let mut sweep = MediaSweep {
            pruned_orphans: self
                .storage
                .prune_unreferenced_media_before(orphan_cutoff_ms)
                .await?,
            ..MediaSweep::default()
        };
        let routing = self.routing.routing();
        let policy = *routing.media_retention();
        let overrides = self.media_overrides(&routing).await?;

        if let Some(age) = policy.max_age_ms() {
            let mut excepted = overrides.kept.clone();
            excepted.extend(overrides.custom.iter().map(|(id, _)| *id));
            let query = PurgeableMedia {
                stored_before_ms: Some(now_ms.saturating_sub(age)),
                conversation: None,
                except_conversations: excepted,
                limit: BATCH,
            };
            self.purge_all(&mut sweep, &query, now_ms).await?;
        }
        for (conversation, age) in &overrides.custom {
            let Some(age) = age else { continue };
            let query = PurgeableMedia {
                stored_before_ms: Some(now_ms.saturating_sub(*age)),
                conversation: Some(*conversation),
                except_conversations: overrides.kept.clone(),
                limit: BATCH,
            };
            self.purge_all(&mut sweep, &query, now_ms).await?;
        }
        if let Some(cap) = policy.max_total_bytes() {
            self.purge_to_fit(&mut sweep, cap, &overrides.kept, now_ms)
                .await?;
        }
        if sweep.removed_anything() {
            self.storage.reclaim_space().await?;
        }
        Ok(sweep)
    }

    /// Purge every media `query` offers, a batch at a time.
    async fn purge_all(
        &self,
        sweep: &mut MediaSweep,
        query: &PurgeableMedia,
        now_ms: i64,
    ) -> Result<(), CoreError> {
        loop {
            let batch = self.storage.purgeable_media(query).await?;
            self.purge(sweep, &batch, now_ms).await?;
            // Purged media is not offered again, so a short batch was the last.
            if batch.len() < query.limit {
                return Ok(());
            }
        }
    }

    /// Purge the oldest media until all stored media fits in `cap` bytes,
    /// leaving the `kept` conversations' alone.
    async fn purge_to_fit(
        &self,
        sweep: &mut MediaSweep,
        cap: u64,
        kept: &[ConversationId],
        now_ms: i64,
    ) -> Result<(), CoreError> {
        let mut total = self.storage.stored_media_bytes().await?;
        let query = PurgeableMedia {
            stored_before_ms: None,
            conversation: None,
            except_conversations: kept.to_vec(),
            limit: BATCH,
        };
        while total > cap {
            let offered = self.storage.purgeable_media(&query).await?;
            if offered.is_empty() {
                sweep.over_cap_bytes = total - cap;
                return Ok(());
            }
            let mut batch = Vec::new();
            for media in offered {
                if total <= cap {
                    break;
                }
                total = total.saturating_sub(media.size_bytes);
                batch.push(media);
            }
            self.purge(sweep, &batch, now_ms).await?;
        }
        Ok(())
    }

    async fn purge(
        &self,
        sweep: &mut MediaSweep,
        batch: &[StoredMediaInfo],
        now_ms: i64,
    ) -> Result<(), CoreError> {
        if batch.is_empty() {
            return Ok(());
        }
        let ids = batch
            .iter()
            .map(|media| media.media_id)
            .collect::<Vec<MediaId>>();
        sweep.freed_bytes += self.storage.purge_media(&ids, now_ms).await?;
        sweep.purged += ids.len() as u64;
        Ok(())
    }

    /// The conversations holding media that a `[chats]` block keeps or gives
    /// its own age. Resolving every conversation costs storage reads, so it
    /// is skipped when no block sets either setting.
    async fn media_overrides(&self, routing: &RoutingConfig) -> Result<Overrides, CoreError> {
        let mut overrides = Overrides::default();
        if !routing
            .chat_settings()
            .any(|settings| settings.media_max_age_days.is_some() || settings.keep_media.is_some())
        {
            return Ok(overrides);
        }
        for id in self.storage.media_conversations().await? {
            let Some(conversation) = self.storage.conversation(id).await? else {
                continue;
            };
            let settings = self.conversation_settings(routing, &conversation).await?;
            if settings.keep_media == Some(true) {
                overrides.kept.push(id);
            } else if let Some(days) = settings.media_max_age_days {
                overrides
                    .custom
                    .push((id, MediaRetentionSettings::age_limit_ms(days)));
            }
        }
        Ok(overrides)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wuphf_model::{
        Attachment, AttachmentKind, ChatAddress, ChatRef, ChatSelector, ChatSettings,
        ChatSettingsBlock, Connector, ConnectorCapabilities, ConnectorId, Conversation,
        ConversationId, MediaBlob, MediaId, Message, MessageId, Platform,
    };
    use wuphf_storage::{InMemoryStorage, MediaStore, MessageStore, TopologyStore};

    use super::*;
    use crate::ChatSettingsTable;

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    const MIB: usize = 1024 * 1024;
    const NOW: i64 = 1_000 * DAY_MS;
    const WHATSAPP: &str = "whatsapp-main";

    fn retention(max_age_days: u32, max_total_mb: u32) -> MediaRetentionSettings {
        MediaRetentionSettings {
            max_age_days,
            max_total_mb,
        }
    }

    fn core_with(
        retention: MediaRetentionSettings,
        blocks: Vec<ChatSettingsBlock>,
    ) -> Core<InMemoryStorage> {
        let connectors = vec![Connector {
            id: ConnectorId(WHATSAPP.into()),
            platform: Platform::WhatsApp,
            capabilities: ConnectorCapabilities::default(),
        }];
        let config = RoutingConfig::new(Vec::new(), connectors)
            .with_media_retention(retention)
            .with_chat_settings(ChatSettingsTable::new(blocks).unwrap());
        Core::new(Arc::new(InMemoryStorage::default()), Arc::new(config))
    }

    fn block(chat: &str, settings: ChatSettings) -> ChatSettingsBlock {
        ChatSettingsBlock {
            name: chat.replace(['@', '.'], "-"),
            selector: ChatSelector::Chat(format!("{WHATSAPP}:{chat}").parse().unwrap()),
            settings,
        }
    }

    /// A conversation whose source is the WhatsApp chat `chat`.
    async fn conversation(core: &Core<InMemoryStorage>, chat: &str) -> ConversationId {
        let conversation = Conversation {
            id: ConversationId::new(),
            rule_id: None,
            source: ChatRef {
                connector_id: ConnectorId(WHATSAPP.into()),
                address: ChatAddress::new(chat, None),
            },
            endpoints: Vec::new(),
            title: None,
            icon: None,
            introduced: false,
        };
        core.storage
            .put_conversation(conversation.clone())
            .await
            .unwrap();
        conversation.id
    }

    /// `size` bytes stored `age_ms` before [`NOW`], attached to a message of
    /// `conversation`.
    async fn media(
        core: &Core<InMemoryStorage>,
        conversation: ConversationId,
        size: usize,
        age_ms: i64,
    ) -> MediaId {
        let attachment = Attachment {
            emojis: Vec::new(),
            media_id: MediaId::new(),
            kind: AttachmentKind::File,
            file_name: Some("file.bin".into()),
            mime_type: None,
            size_bytes: Some(size as u64),
            animated: false,
        };
        core.storage
            .put_media(
                MediaBlob {
                    attachment: attachment.clone(),
                    bytes: vec![1; size],
                },
                NOW - age_ms,
            )
            .await
            .unwrap();
        core.storage
            .put_message(Message {
                id: MessageId::new(),
                conversation_id: conversation,
                author_id: "alice".into(),
                participant: None,
                author_name: None,
                text: None,
                spans: Default::default(),
                attachments: vec![attachment.clone()],
                reply_to: None,
                sticker_pack: None,
                call: None,
                by_owner: false,
                timestamp_ms: NOW - age_ms,
                deleted: false,
            })
            .await
            .unwrap();
        attachment.media_id
    }

    async fn stored(core: &Core<InMemoryStorage>, media: MediaId) -> bool {
        core.storage.media(media).await.unwrap().is_some()
    }

    #[tokio::test]
    async fn with_retention_off_nothing_is_purged() {
        let core = core_with(retention(0, 0), Vec::new());
        let chat = conversation(&core, "a@g.us").await;
        let old = media(&core, chat, 10, 900 * DAY_MS).await;

        let sweep = core.sweep_media(NOW, 0).await.unwrap();

        assert_eq!(sweep, MediaSweep::default());
        assert!(stored(&core, old).await);
    }

    #[tokio::test]
    async fn media_past_the_age_limit_loses_its_bytes() {
        let core = core_with(retention(30, 0), Vec::new());
        let chat = conversation(&core, "a@g.us").await;
        let old = media(&core, chat, 10, 31 * DAY_MS).await;
        let recent = media(&core, chat, 20, DAY_MS).await;

        let sweep = core.sweep_media(NOW, 0).await.unwrap();

        assert_eq!(
            sweep,
            MediaSweep {
                purged: 1,
                freed_bytes: 10,
                ..MediaSweep::default()
            }
        );
        assert!(!stored(&core, old).await);
        assert!(stored(&core, recent).await);
    }

    #[tokio::test]
    async fn over_the_size_cap_the_oldest_go_until_the_rest_fit() {
        let core = core_with(retention(0, 1), Vec::new());
        let chat = conversation(&core, "a@g.us").await;
        let oldest = media(&core, chat, MIB / 2 + 1, 3 * DAY_MS).await;
        let older = media(&core, chat, MIB / 2 + 1, 2 * DAY_MS).await;
        let newest = media(&core, chat, MIB / 2 + 1, DAY_MS).await;

        let sweep = core.sweep_media(NOW, 0).await.unwrap();

        assert_eq!(sweep.purged, 2);
        assert_eq!(sweep.over_cap_bytes, 0);
        assert!(!stored(&core, oldest).await);
        assert!(!stored(&core, older).await);
        assert!(stored(&core, newest).await);
        assert_eq!(
            core.sweep_media(NOW, 0).await.unwrap(),
            MediaSweep::default(),
            "a second sweep finds everything fitting"
        );
    }

    #[tokio::test]
    async fn a_chat_block_sets_its_own_age_or_keeps_its_media() {
        let short = ChatSettings {
            media_max_age_days: Some(1),
            ..ChatSettings::default()
        };
        let forever = ChatSettings {
            media_max_age_days: Some(0),
            ..ChatSettings::default()
        };
        let keep = ChatSettings {
            keep_media: Some(true),
            ..ChatSettings::default()
        };
        let core = core_with(
            retention(30, 0),
            vec![
                block("short@g.us", short),
                block("forever@g.us", forever),
                block("kept@g.us", keep),
            ],
        );
        let (short, forever, kept, plain) = (
            conversation(&core, "short@g.us").await,
            conversation(&core, "forever@g.us").await,
            conversation(&core, "kept@g.us").await,
            conversation(&core, "plain@g.us").await,
        );
        let short_media = media(&core, short, 1, 2 * DAY_MS).await;
        let forever_media = media(&core, forever, 1, 90 * DAY_MS).await;
        let kept_media = media(&core, kept, 1, 90 * DAY_MS).await;
        let plain_recent = media(&core, plain, 1, 2 * DAY_MS).await;
        let plain_old = media(&core, plain, 1, 90 * DAY_MS).await;

        let sweep = core.sweep_media(NOW, 0).await.unwrap();

        assert_eq!(sweep.purged, 2);
        assert!(!stored(&core, short_media).await, "its own 1-day limit");
        assert!(stored(&core, forever_media).await, "0 is no age limit");
        assert!(stored(&core, kept_media).await, "keep_media");
        assert!(
            stored(&core, plain_recent).await,
            "within the global 30 days"
        );
        assert!(!stored(&core, plain_old).await, "past the global 30 days");
    }

    #[tokio::test]
    async fn kept_media_outlasts_the_size_cap() {
        let keep = ChatSettings {
            keep_media: Some(true),
            ..ChatSettings::default()
        };
        let core = core_with(retention(0, 1), vec![block("kept@g.us", keep)]);
        let (kept, plain) = (
            conversation(&core, "kept@g.us").await,
            conversation(&core, "plain@g.us").await,
        );
        let kept_media = media(&core, kept, 2 * MIB, 9 * DAY_MS).await;
        let plain_media = media(&core, plain, 10, DAY_MS).await;

        let sweep = core.sweep_media(NOW, 0).await.unwrap();

        assert!(stored(&core, kept_media).await);
        assert!(!stored(&core, plain_media).await);
        assert_eq!(sweep.purged, 1);
        assert_eq!(
            sweep.over_cap_bytes, MIB as u64,
            "the kept 2 MiB stay over the 1 MiB cap"
        );
    }

    #[tokio::test]
    async fn orphans_past_their_retention_are_pruned() {
        let core = core_with(retention(0, 0), Vec::new());
        let orphan = Attachment {
            emojis: Vec::new(),
            media_id: MediaId::new(),
            kind: AttachmentKind::File,
            file_name: None,
            mime_type: None,
            size_bytes: Some(1),
            animated: false,
        };
        core.storage
            .put_media(
                MediaBlob {
                    attachment: orphan.clone(),
                    bytes: vec![1],
                },
                5,
            )
            .await
            .unwrap();

        let sweep = core.sweep_media(NOW, 10).await.unwrap();

        assert_eq!(sweep.pruned_orphans, 1);
        assert!(!stored(&core, orphan.media_id).await);
    }
}
