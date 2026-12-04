//! Where a bio or a picture change goes (plan 092). Each kind has its own
//! `[chats]` setting ([`ProfileUpdates`]): `off` posts it nowhere, `topics`
//! in the chat's existing mirror topics, `mirror` also opens a topic for a
//! chat the routing rules mirror but that has none yet (its info card, with
//! the change, is the topic's first message). Every other note goes to the
//! existing topics, as before.

use std::collections::HashSet;
use std::sync::Arc;

use wuphf_model::{
    Action, ChatAddress, ChatRef, ChatSettings, ConnectorId, Conversation, ConversationId,
    Dispatch, EndpointId, ProfileUpdates, SourceAddress,
};
use wuphf_storage::Storage;

use crate::naming::ThreadName;
use crate::notes::{Gate, Note, info_card};
use crate::{Core, CoreError, RoutingConfig};

/// Where a note goes under `settings`.
fn reach(settings: &ChatSettings, gate: Option<Gate>) -> ProfileUpdates {
    match gate {
        None => ProfileUpdates::Topics,
        Some(Gate::Bio) => settings.bio_updates.unwrap_or_default(),
        Some(Gate::Picture) => settings.picture_updates.unwrap_or_default(),
    }
}

impl<S> Core<S>
where
    S: Storage,
{
    /// Route the notes of one live chat report: each to the conversations
    /// its setting lets it reach, opening a topic where it says `mirror`.
    /// `conversations` are the chat's (none for a chat never routed).
    pub(crate) async fn route_profile_notes(
        &self,
        routing: &Arc<RoutingConfig>,
        connector_id: &ConnectorId,
        chat_id: &str,
        conversations: &[(Conversation, EndpointId)],
        notes: Vec<Note>,
        posted: &mut HashSet<(ConversationId, String)>,
    ) -> Result<Vec<Dispatch>, CoreError> {
        if notes.is_empty() {
            return Ok(Vec::new());
        }
        let minted;
        let conversations = if conversations.is_empty() {
            minted = self
                .mint_for_notes(routing, connector_id, chat_id, &notes)
                .await?;
            &minted[..]
        } else {
            conversations
        };
        let mut dispatches = Vec::new();
        for (conversation, endpoint) in conversations {
            let settings = self.conversation_settings(routing, conversation).await?;
            let kept: Vec<Note> = notes
                .iter()
                .filter(|note| reach(&settings, note.gate) != ProfileUpdates::Off)
                .cloned()
                .collect();
            if kept
                .iter()
                .any(|note| reach(&settings, note.gate) == ProfileUpdates::Mirror)
            {
                dispatches.extend(self.open_topics(routing, conversation, &kept).await?);
            }
            dispatches.extend(
                self.route_notes(routing, &[(conversation.clone(), *endpoint)], &kept, posted)
                    .await?,
            );
        }
        Ok(dispatches)
    }

    /// The conversation a chat no rule has routed yet gets for its notes:
    /// minted, as a first message would, only when a note's setting there is
    /// `mirror` and a rule covers the chat.
    async fn mint_for_notes(
        &self,
        routing: &Arc<RoutingConfig>,
        connector_id: &ConnectorId,
        chat_id: &str,
        notes: &[Note],
    ) -> Result<Vec<(Conversation, EndpointId)>, CoreError> {
        let address = ChatAddress::new(chat_id.to_owned(), None);
        let settings = self
            .chat_settings(
                routing,
                &ChatRef {
                    connector_id: connector_id.clone(),
                    address: address.clone(),
                },
            )
            .await?;
        if !notes
            .iter()
            .any(|note| reach(&settings, note.gate) == ProfileUpdates::Mirror)
        {
            return Ok(Vec::new());
        }
        let source = SourceAddress {
            connector_id: connector_id.clone(),
            address,
            chat_name: None,
        };
        if self.resolve_origin(routing, &source).await?.is_none() {
            return Ok(Vec::new());
        }
        self.conversations_of_chat(connector_id, chat_id).await
    }

    /// Open the mirror topics `conversation` lacks with its info card and
    /// `notes`' lines, once: a conversation already introduced, or whose
    /// topic is being made, opens nothing.
    async fn open_topics(
        &self,
        routing: &Arc<RoutingConfig>,
        conversation: &Conversation,
        notes: &[Note],
    ) -> Result<Vec<Dispatch>, CoreError> {
        if conversation.introduced || self.is_provisioning(conversation.id) {
            return Ok(Vec::new());
        }
        let profile = self.source_profile(conversation).await?;
        let avatar = match profile
            .as_ref()
            .and_then(|profile| profile.avatar.as_ref()?.media_id)
        {
            Some(media_id) => self
                .storage
                .media(media_id)
                .await?
                .map(|blob| blob.attachment),
            None => None,
        };
        // The topic takes the conversation's name, rendered now when it has
        // none yet (plan 099).
        let mut conversation = conversation.clone();
        let named = conversation.title.is_some();
        if !named {
            let name = match self.render_conversation(routing, &conversation).await? {
                Some(name) => name,
                None => ThreadName {
                    title: profile
                        .as_ref()
                        .and_then(|profile| profile.title.clone())
                        .unwrap_or_else(|| conversation.source.address.chat_id.clone()),
                    icon: None,
                },
            };
            conversation.title = Some(name.title);
            conversation.icon = name.icon;
        }
        let conversation = &conversation;
        let title = conversation.title.clone().unwrap_or_default();
        let mut card = info_card(
            &title,
            &conversation.source.connector_id,
            profile.as_ref(),
            avatar,
        );
        for note in notes {
            card.text.push_str("\n\n");
            card.text.push_str(&note.text);
        }
        let routed = self
            .with_routing(routing)
            .route_opening(
                conversation,
                &title,
                Action::Note {
                    text: card.text,
                    attachments: card.attachments,
                },
            )
            .await?;
        if routed.is_empty() {
            return Ok(Vec::new());
        }
        self.storage
            .mark_conversation_introduced(conversation.id)
            .await?;
        // The topic takes this name: a first message carrying it is then no
        // rename.
        if !named {
            self.storage
                .set_conversation_name(conversation.id, &title, conversation.icon.as_deref())
                .await?;
        }
        let (pending, _) = self.save_dispatches(routing, routed).await?;
        let opening: Vec<_> = pending
            .iter()
            .filter(|dispatch| dispatch.to.create_thread.is_some())
            .map(|dispatch| dispatch.id)
            .collect();
        if !opening.is_empty() {
            self.provisioning
                .lock()
                .unwrap()
                .entry(conversation.id)
                .or_default()
                .pending
                .extend(opening);
        }
        Ok(pending)
    }
}
