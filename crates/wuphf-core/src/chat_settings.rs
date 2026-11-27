//! Per-chat settings (plan 087): which `[chats.<name>]` blocks apply to a
//! conversation, and what they set.
//!
//! A block names a chat (in any address form: a source chat, a mirror topic,
//! or a community covering its members) or a connector. For each setting the
//! most specific block wins, in this order:
//!
//! 1. a chat block naming the source chat;
//! 2. a chat block naming one of its mirror chats (topics);
//! 3. a chat block naming the source chat's community;
//! 4. a connector block for the source chat's connector;
//! 5. a connector block for a mirror chat's connector;
//!
//! then the global value. Two blocks with the same selector setting the same
//! field are refused when the config loads ([`ChatSettingsTable::new`]). Two
//! blocks of one rank that meet only here (one names the chat's phone JID,
//! the other its LID) clash: neither applies for that field, the next rank
//! does, and the owner hears about it once ([`Core::settings_notices`]).

use std::collections::{HashMap, HashSet};

use thiserror::Error;
use wuphf_model::{
    Action, AttachmentKind, ChatAddress, ChatRef, ChatSelector, ChatSettings, ChatSettingsBlock,
    ChatStateDirection, ChatTarget, Conversation, ConversationId, Dispatch, Endpoint, EndpointId,
    KnownChat, MarkReadTrigger, MessageKind, NewMessage, OWNER_AUTHOR,
};
use wuphf_storage::Storage;

use crate::config::RoutingConfig;
use crate::resolve::known_chat;
use crate::{Core, CoreError};

/// Every `[chats]` block, checked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatSettingsTable {
    blocks: Vec<ChatSettingsBlock>,
}

/// Why the `[chats]` blocks cannot load.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChatSettingsError {
    #[error(
        "[chats.{first}] and [chats.{second}] name the same chat and both set {field}: \
         keep {field} in one of them"
    )]
    Clash {
        first: String,
        second: String,
        field: &'static str,
    },
}

/// The chats a conversation is made of, each with every address form known
/// for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationChats {
    pub source: KnownChat,
    /// Its other chats (mirror topics), not the source under another form.
    pub mirrors: Vec<KnownChat>,
    /// The community the source chat belongs to, if the connector reported one.
    pub community: Option<ChatRef>,
}

/// What settings are resolved for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// A conversation, from its source chat: chat state, receive-only, story
    /// mutes, mirror deletes.
    Conversation,
    /// One chat a copy goes to (rendering): its own blocks, the blocks of
    /// the conversation's other chats, its community's and its connector's,
    /// but not the other chats' connectors', so that a block on one
    /// connector never changes how another renders.
    Target,
}

/// Two blocks of one rank that both set `field` for one conversation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SettingsClash {
    pub field: &'static str,
    /// The blocks' names, sorted.
    pub blocks: Vec<String>,
}

/// The settings that apply to a conversation, and the clashes met on the way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedSettings {
    pub settings: ChatSettings,
    pub clashes: Vec<SettingsClash>,
}

impl ChatSettingsTable {
    /// The blocks, refused when two with the same selector set one field.
    pub fn new(blocks: Vec<ChatSettingsBlock>) -> Result<Self, ChatSettingsError> {
        for (i, first) in blocks.iter().enumerate() {
            for second in &blocks[i + 1..] {
                if first.selector != second.selector {
                    continue;
                }
                let theirs = second.settings.set_fields();
                if let Some(field) = first
                    .settings
                    .set_fields()
                    .into_iter()
                    .find(|field| theirs.contains(field))
                {
                    return Err(ChatSettingsError::Clash {
                        first: first.name.clone(),
                        second: second.name.clone(),
                        field,
                    });
                }
            }
        }
        Ok(Self { blocks })
    }

    pub fn blocks(&self) -> &[ChatSettingsBlock] {
        &self.blocks
    }

    /// Whether any block sets a setting `matches` accepts.
    pub fn any(&self, matches: impl Fn(&ChatSettings) -> bool) -> bool {
        self.blocks.iter().any(|block| matches(&block.settings))
    }

    /// The settings of a conversation, rank by rank (see the module docs).
    pub fn resolve(&self, chats: &ConversationChats) -> ResolvedSettings {
        self.resolve_in(chats, Scope::Conversation)
    }

    /// The settings of `chats` in `scope`: with [`Scope::Target`],
    /// `chats.source` is the chat a copy goes to, and the connectors of the
    /// other chats do not count.
    pub fn resolve_in(&self, chats: &ConversationChats, scope: Scope) -> ResolvedSettings {
        let names_source = |selector: &ChatSelector| matches!(selector, ChatSelector::Chat(chat) if chats.source.is_named_by(chat));
        let names_mirror = |selector: &ChatSelector| {
            matches!(selector, ChatSelector::Chat(chat)
                if chats.mirrors.iter().any(|mirror| mirror.is_named_by(chat)))
        };
        let names_community = |selector: &ChatSelector| {
            matches!((selector, &chats.community), (ChatSelector::Chat(chat), Some(community))
                if chat.connector_id == community.connector_id
                    && chat.address.thread_id.is_none()
                    && chat.address.chat_id == community.address.chat_id)
        };
        let source_connector = |selector: &ChatSelector| matches!(selector, ChatSelector::Connector(id) if *id == chats.source.connector_id);
        let mirror_connector = |selector: &ChatSelector| {
            scope == Scope::Conversation
                && matches!(selector, ChatSelector::Connector(id)
                    if chats.mirrors.iter().any(|mirror| mirror.connector_id == *id))
        };
        let ranks: [&dyn Fn(&ChatSelector) -> bool; 5] = [
            &names_source,
            &names_mirror,
            &names_community,
            &source_connector,
            &mirror_connector,
        ];

        let mut resolved = ResolvedSettings::default();
        let mut used = vec![false; self.blocks.len()];
        for rank in ranks {
            // A block counts at the first rank that matches it.
            let indices: Vec<usize> = (0..self.blocks.len())
                .filter(|&i| !used[i] && rank(&self.blocks[i].selector))
                .collect();
            let matched: Vec<&ChatSettingsBlock> = indices
                .iter()
                .map(|&i| {
                    used[i] = true;
                    &self.blocks[i]
                })
                .collect();
            let mut clashing = Vec::new();
            for &field in ChatSettings::FIELDS {
                let mut setters: Vec<String> = matched
                    .iter()
                    .filter(|block| block.settings.set_fields().contains(&field))
                    .map(|block| block.name.clone())
                    .collect();
                if setters.len() > 1 {
                    setters.sort();
                    resolved.clashes.push(SettingsClash {
                        field,
                        blocks: setters,
                    });
                    clashing.push(field);
                }
            }
            let mut level = ChatSettings::default();
            for block in matched {
                level.fill_from(&block.settings, &clashing);
            }
            resolved.settings.fill_from(&level, &[]);
        }
        resolved
    }
}

/// The settings that apply to the chat a dispatch goes to, and whether that
/// chat is its conversation's source (where presence is shown).
#[derive(Clone, Debug)]
pub(crate) struct TargetSettings {
    settings: ChatSettings,
    is_source: bool,
}

/// Clashes met while resolving, reported to the owner once each.
#[derive(Debug, Default)]
pub(crate) struct ClashLog {
    reported: HashSet<SettingsClash>,
    pending: Vec<SettingsClash>,
}

impl ClashLog {
    fn record(&mut self, clashes: Vec<SettingsClash>) {
        for clash in clashes {
            if self.reported.insert(clash.clone()) {
                self.pending.push(clash);
            }
        }
    }
}

impl<S> Core<S>
where
    S: Storage,
{
    /// The settings that apply to a conversation: its source, its other
    /// chats (with every address form known for each) and the source's
    /// community, resolved against `routing`'s blocks. Clashes are kept for
    /// [`Self::settings_notices`].
    pub(crate) async fn conversation_settings(
        &self,
        routing: &RoutingConfig,
        conversation: &Conversation,
    ) -> Result<ChatSettings, CoreError> {
        let chats = self
            .chats_around(&conversation.source, conversation)
            .await?;
        Ok(self.resolve_settings(routing, &chats, Scope::Conversation))
    }

    /// How `target` (a chat of `conversation`) renders a copy: the rendering
    /// settings resolved from its side ([`Scope::Target`]).
    pub(crate) async fn target_settings(
        &self,
        routing: &RoutingConfig,
        conversation: &Conversation,
        target: &ChatRef,
    ) -> Result<TargetSettings, CoreError> {
        let chats = self.chats_around(target, conversation).await?;
        let is_source = chats.source.is_named_by(&conversation.source);
        Ok(TargetSettings {
            settings: self.resolve_settings(routing, &chats, Scope::Target),
            is_source,
        })
    }

    /// Stamp each copy, edit and delete with how its target renders it, and
    /// each send into a source chat with the presence around it (phase 4),
    /// from the `[chats]` blocks. Other dispatches carry neither.
    pub(crate) async fn stamp_hints(
        &self,
        routing: &RoutingConfig,
        dispatches: Vec<Dispatch>,
    ) -> Result<Vec<Dispatch>, CoreError> {
        if routing.chat_settings().blocks().is_empty() {
            return Ok(dispatches);
        }
        let mut known: HashMap<(ConversationId, EndpointId), TargetSettings> = HashMap::new();
        let mut stamped = Vec::with_capacity(dispatches.len());
        for mut dispatch in dispatches {
            if dispatch.rendering.is_some()
                || !matches!(
                    dispatch.action,
                    Action::Send { .. }
                        | Action::Post { .. }
                        | Action::Edit { .. }
                        | Action::Delete { .. }
                )
            {
                stamped.push(dispatch);
                continue;
            }
            let key = (dispatch.conversation_id, dispatch.to.endpoint_id);
            let target = match known.get(&key) {
                Some(target) => target.clone(),
                None => {
                    let Some(conversation) =
                        self.storage.conversation(dispatch.conversation_id).await?
                    else {
                        stamped.push(dispatch);
                        continue;
                    };
                    let chat = ChatRef {
                        connector_id: dispatch.to.connector_id.clone(),
                        address: dispatch.to.address.clone(),
                    };
                    let target = self.target_settings(routing, &conversation, &chat).await?;
                    known.insert(key, target.clone());
                    target
                }
            };
            let mut rendering = target.settings.rendering();
            let marks = |trigger| {
                target
                    .settings
                    .mark_read
                    .as_ref()
                    .is_some_and(|triggers| triggers.contains(&trigger))
            };
            let send = matches!(dispatch.action, Action::Send { .. });
            // The newest incoming copy in a mirror carries the button.
            rendering.read_button = send && !target.is_source && marks(MarkReadTrigger::Button);
            dispatch.rendering = (!rendering.is_empty()).then_some(rendering);
            if let Action::Send { message, .. } = &dispatch.action
                && target.is_source
            {
                let recording = message
                    .attachments
                    .iter()
                    .any(|attachment| attachment.kind == AttachmentKind::Audio);
                dispatch.presence = target.settings.presence(dispatch.id.0.as_u128(), recording);
                // Read first, as a person would before replying.
                if marks(MarkReadTrigger::OnSend) {
                    stamped.push(Dispatch::new(
                        dispatch.to.clone(),
                        dispatch.conversation_id,
                        Action::MarkRead,
                        None,
                    ));
                }
            }
            stamped.push(dispatch);
        }
        Ok(stamped)
    }

    /// Whether a new message from `origin` is not mirrored (phase 3): it
    /// comes from the conversation's source side and is a kind the
    /// conversation's blocks `skip`, or from a sender they leave out. The
    /// owner's own messages are never left out by sender.
    pub(crate) async fn message_skipped(
        &self,
        routing: &RoutingConfig,
        conversation_id: ConversationId,
        origin: &Endpoint,
        message: &NewMessage,
    ) -> Result<bool, CoreError> {
        if routing.chat_settings().blocks().is_empty() {
            return Ok(false);
        }
        let Some(conversation) = self.storage.conversation(conversation_id).await? else {
            return Ok(false);
        };
        if !self.is_source_side(&conversation, origin).await? {
            return Ok(false);
        }
        let settings = self.conversation_settings(routing, &conversation).await?;
        if let Some(skip) = &settings.skip
            && MessageKind::of(&message.attachments)
                .iter()
                .all(|kind| skip.contains(kind))
        {
            return Ok(true);
        }
        let sender = message
            .participant
            .as_deref()
            .filter(|participant| !participant.is_empty())
            .unwrap_or(&message.author_id);
        let account = message.author_account.as_deref().unwrap_or(sender);
        self.sender_left_out(routing, origin, &settings, sender, account)
            .await
    }

    /// Whether the settings' `senders_only` / `senders_except` leave out
    /// `sender` (their direct chat id at `origin`'s connector; `account` the
    /// id owners are listed by). The owner is never left out.
    pub(crate) async fn sender_left_out(
        &self,
        routing: &RoutingConfig,
        origin: &Endpoint,
        settings: &ChatSettings,
        sender: &str,
        account: &str,
    ) -> Result<bool, CoreError> {
        if settings.senders_only.is_none() && settings.senders_except.is_none() {
            return Ok(false);
        }
        if sender == OWNER_AUTHOR || routing.is_owner(&origin.connector_id, account, false) {
            return Ok(false);
        }
        let sender = known_chat(
            &*self.storage,
            &ChatRef {
                connector_id: origin.connector_id.clone(),
                address: ChatAddress::new(sender, None),
            },
        )
        .await?;
        let listed = |chats: &[ChatTarget]| chats.iter().any(|chat| sender.is_named_by(&chat.0));
        Ok(settings
            .senders_only
            .as_deref()
            .is_some_and(|only| !listed(only))
            || settings.senders_except.as_deref().is_some_and(listed))
    }

    /// Whether a follow-up (an edit, a delete, a reaction, a receipt) from
    /// `origin` crosses to the conversation's other chats: as the direction
    /// `pick` reads from its settings allows, both ways when none is set.
    pub(crate) async fn follow_up_crosses(
        &self,
        routing: &RoutingConfig,
        conversation_id: ConversationId,
        origin: &Endpoint,
        pick: fn(&ChatSettings) -> Option<ChatStateDirection>,
    ) -> Result<bool, CoreError> {
        if routing.chat_settings().blocks().is_empty() {
            return Ok(true);
        }
        let Some(conversation) = self.storage.conversation(conversation_id).await? else {
            return Ok(true);
        };
        let settings = self.conversation_settings(routing, &conversation).await?;
        let Some(direction) = pick(&settings) else {
            return Ok(true);
        };
        let from_source = self.is_source_side(&conversation, origin).await?;
        Ok(direction.allows(from_source))
    }

    /// Whether `origin` is the conversation's source chat, in any of its
    /// address forms, rather than one of its mirror chats.
    pub(crate) async fn is_source_side(
        &self,
        conversation: &Conversation,
        origin: &Endpoint,
    ) -> Result<bool, CoreError> {
        let source = known_chat(&*self.storage, &conversation.source).await?;
        Ok(source.is_named_by(&ChatRef {
            connector_id: origin.connector_id.clone(),
            address: origin.address(),
        }))
    }

    /// `center` with every address form known for it, the conversation's
    /// other chats (not `center` under another form), and the community
    /// `center` belongs to.
    async fn chats_around(
        &self,
        center: &ChatRef,
        conversation: &Conversation,
    ) -> Result<ConversationChats, CoreError> {
        let source = known_chat(&*self.storage, center).await?;
        let mut others = vec![conversation.source.clone()];
        for endpoint_id in &conversation.endpoints {
            let endpoint = self.storage.endpoint(*endpoint_id).await?;
            others.push(ChatRef {
                connector_id: endpoint.connector_id.clone(),
                address: endpoint.address(),
            });
        }
        let mut mirrors: Vec<KnownChat> = Vec::new();
        for other in others {
            let chat = known_chat(&*self.storage, &other).await?;
            // `center` itself, under whichever form it was minted; or a
            // chat already listed (the source is also an endpoint).
            let same = |a: &KnownChat, b: &KnownChat| {
                a.connector_id == b.connector_id
                    && a.addresses
                        .iter()
                        .any(|form| b.addresses.iter().any(|known| known == form))
            };
            if !same(&chat, &source) && !mirrors.iter().any(|listed| same(listed, &chat)) {
                mirrors.push(chat);
            }
        }
        let community = self
            .storage
            .chat_profile(&center.connector_id, &center.address.chat_id)
            .await?
            .and_then(|profile| profile.community)
            .map(|community| ChatRef {
                connector_id: center.connector_id.clone(),
                address: community.address(),
            });
        Ok(ConversationChats {
            source,
            mirrors,
            community,
        })
    }

    /// The settings of one chat on its own (a story author's direct chat):
    /// its blocks and its connector's.
    pub(crate) async fn chat_settings(
        &self,
        routing: &RoutingConfig,
        chat: &ChatRef,
    ) -> Result<ChatSettings, CoreError> {
        let source = known_chat(&*self.storage, chat).await?;
        Ok(self.resolve_settings(
            routing,
            &ConversationChats {
                source,
                mirrors: Vec::new(),
                community: None,
            },
            Scope::Conversation,
        ))
    }

    fn resolve_settings(
        &self,
        routing: &RoutingConfig,
        chats: &ConversationChats,
        scope: Scope,
    ) -> ChatSettings {
        let resolved = routing.chat_settings().resolve_in(chats, scope);
        if !resolved.clashes.is_empty() {
            self.clashes
                .lock()
                .expect("clash log poisoned")
                .record(resolved.clashes);
        }
        resolved.settings
    }

    /// One owner notice per clash met since the last call (each clash once
    /// per run), returning the dispatches to deliver.
    pub async fn settings_notices(&self, timestamp_ms: i64) -> Result<Vec<Dispatch>, CoreError> {
        let pending = std::mem::take(&mut self.clashes.lock().expect("clash log poisoned").pending);
        let mut dispatches = Vec::new();
        for clash in pending {
            dispatches.extend(self.announce(&clash_text(&clash), timestamp_ms).await?);
        }
        Ok(dispatches)
    }
}

fn clash_text(clash: &SettingsClash) -> String {
    let blocks = clash
        .blocks
        .iter()
        .map(|name| format!("[chats.{name}]"))
        .collect::<Vec<_>>()
        .join(" and ");
    format!(
        "⚠️ {blocks} name the same chat under different addresses and both set {field}, \
         so neither applies there. Keep {field} in one of them.",
        field = clash.field
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_model::{AddressSet, ChatAddress, ChatStateDirection, ConnectorId};

    fn chat(connector: &str, chat_id: &str, thread: Option<&str>) -> ChatRef {
        ChatRef {
            connector_id: ConnectorId(connector.into()),
            address: ChatAddress::new(chat_id, thread.map(Into::into)),
        }
    }

    fn block(name: &str, selector: ChatSelector, settings: ChatSettings) -> ChatSettingsBlock {
        ChatSettingsBlock {
            name: name.into(),
            selector,
            settings,
        }
    }

    fn mute(direction: ChatStateDirection) -> ChatSettings {
        ChatSettings {
            mute: Some(direction),
            ..ChatSettings::default()
        }
    }

    fn chats(source: ChatRef, mirrors: Vec<ChatRef>) -> ConversationChats {
        ConversationChats {
            source: source.into(),
            mirrors: mirrors.into_iter().map(Into::into).collect(),
            community: None,
        }
    }

    fn table(blocks: Vec<ChatSettingsBlock>) -> ChatSettingsTable {
        ChatSettingsTable::new(blocks).unwrap()
    }

    #[test]
    fn the_most_specific_block_wins_field_by_field() {
        let family = chat("whatsapp", "1@g.us", None);
        let topic = chat("telegram", "-100", Some("57"));
        let table = table(vec![
            block(
                "wa",
                ChatSelector::Connector(ConnectorId("whatsapp".into())),
                ChatSettings {
                    mute: Some(ChatStateDirection::Both),
                    pin: Some(ChatStateDirection::Off),
                    keep_mirror_deletes: Some(true),
                    ..ChatSettings::default()
                },
            ),
            block(
                "tg",
                ChatSelector::Connector(ConnectorId("telegram".into())),
                ChatSettings {
                    receive_only: Some(true),
                    keep_mirror_deletes: Some(false),
                    ..ChatSettings::default()
                },
            ),
            block(
                "topic",
                ChatSelector::Chat(topic.clone()),
                mute(ChatStateDirection::ToMirror),
            ),
            block(
                "family",
                ChatSelector::Chat(family.clone()),
                mute(ChatStateDirection::Off),
            ),
        ]);
        let resolved = table.resolve(&chats(family, vec![topic]));
        assert!(resolved.clashes.is_empty());
        let settings = resolved.settings;
        // The source's block beats the topic's; the connector blocks fill in.
        assert_eq!(settings.mute, Some(ChatStateDirection::Off));
        assert_eq!(settings.pin, Some(ChatStateDirection::Off));
        assert_eq!(settings.receive_only, Some(true));
        // The source's connector beats the mirror's.
        assert_eq!(settings.keep_mirror_deletes, Some(true));
    }

    #[test]
    fn a_mirror_topic_block_beats_the_connector_blocks() {
        let topic = chat("telegram", "-100", Some("57"));
        let table = table(vec![
            block(
                "wa",
                ChatSelector::Connector(ConnectorId("whatsapp".into())),
                mute(ChatStateDirection::Both),
            ),
            block(
                "topic",
                ChatSelector::Chat(topic.clone()),
                mute(ChatStateDirection::Off),
            ),
        ]);
        let settings = table
            .resolve(&chats(chat("whatsapp", "1@g.us", None), vec![topic]))
            .settings;
        assert_eq!(settings.mute, Some(ChatStateDirection::Off));
    }

    #[test]
    fn a_community_block_covers_its_members_below_their_own() {
        let street = chat("whatsapp", "9@g.us", None);
        let table = table(vec![block(
            "street",
            ChatSelector::Chat(street.clone()),
            ChatSettings {
                receive_only: Some(true),
                ..ChatSettings::default()
            },
        )]);
        let member = ConversationChats {
            community: Some(street),
            ..chats(chat("whatsapp", "1@g.us", None), Vec::new())
        };
        assert_eq!(table.resolve(&member).settings.receive_only, Some(true));
        let outsider = chats(chat("whatsapp", "2@g.us", None), Vec::new());
        assert_eq!(table.resolve(&outsider).settings.receive_only, None);
    }

    #[test]
    fn a_block_matches_any_known_form_and_no_other_thread() {
        let phone = chat("whatsapp", "1555@s.whatsapp.net", None);
        let table = table(vec![
            block(
                "mom",
                ChatSelector::Chat(phone.clone()),
                mute(ChatStateDirection::Off),
            ),
            // The forum itself names none of its topics.
            block(
                "forum",
                ChatSelector::Chat(chat("telegram", "-100", None)),
                ChatSettings {
                    pin: Some(ChatStateDirection::Off),
                    ..ChatSettings::default()
                },
            ),
        ]);
        let source = KnownChat {
            connector_id: phone.connector_id.clone(),
            addresses: AddressSet::new(
                ChatAddress::new("8888@lid", None),
                vec![phone.address.clone()],
            ),
        };
        let settings = table
            .resolve(&ConversationChats {
                source,
                mirrors: vec![chat("telegram", "-100", Some("57")).into()],
                community: None,
            })
            .settings;
        assert_eq!(settings.mute, Some(ChatStateDirection::Off));
        assert_eq!(settings.pin, None);
    }

    #[test]
    fn blocks_with_one_selector_may_not_set_one_field() {
        let family = chat("whatsapp", "1@g.us", None);
        let error = ChatSettingsTable::new(vec![
            block(
                "a",
                ChatSelector::Chat(family.clone()),
                mute(ChatStateDirection::Off),
            ),
            block(
                "b",
                ChatSelector::Chat(family.clone()),
                mute(ChatStateDirection::Both),
            ),
        ])
        .unwrap_err();
        assert_eq!(
            error,
            ChatSettingsError::Clash {
                first: "a".into(),
                second: "b".into(),
                field: "mute"
            }
        );
        // Different fields merge.
        let merged = table(vec![
            block(
                "a",
                ChatSelector::Chat(family.clone()),
                mute(ChatStateDirection::Off),
            ),
            block(
                "b",
                ChatSelector::Chat(family.clone()),
                ChatSettings {
                    receive_only: Some(true),
                    ..ChatSettings::default()
                },
            ),
        ]);
        let settings = merged.resolve(&chats(family, Vec::new())).settings;
        assert_eq!(settings.mute, Some(ChatStateDirection::Off));
        assert_eq!(settings.receive_only, Some(true));
    }

    #[test]
    fn a_clash_found_late_falls_through_to_the_next_rank() {
        let phone = chat("whatsapp", "1555@s.whatsapp.net", None);
        let lid = chat("whatsapp", "8888@lid", None);
        let table = table(vec![
            block(
                "by-phone",
                ChatSelector::Chat(phone.clone()),
                mute(ChatStateDirection::Off),
            ),
            block(
                "by-lid",
                ChatSelector::Chat(lid.clone()),
                mute(ChatStateDirection::ToMirror),
            ),
            block(
                "wa",
                ChatSelector::Connector(ConnectorId("whatsapp".into())),
                mute(ChatStateDirection::ToSource),
            ),
        ]);
        let source = KnownChat {
            connector_id: lid.connector_id.clone(),
            addresses: AddressSet::new(lid.address.clone(), vec![phone.address.clone()]),
        };
        let resolved = table.resolve(&ConversationChats {
            source,
            mirrors: Vec::new(),
            community: None,
        });
        assert_eq!(resolved.settings.mute, Some(ChatStateDirection::ToSource));
        assert_eq!(
            resolved.clashes,
            [SettingsClash {
                field: "mute",
                blocks: vec!["by-lid".into(), "by-phone".into()],
            }]
        );
    }
}
