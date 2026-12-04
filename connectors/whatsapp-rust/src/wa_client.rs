//! The sender's view of WhatsApp: sending, editing and revoking messages,
//! uploading media, chat actions, the account's own number and a group's
//! facts. The live implementation wraps the running session's whatsapp-rust
//! client; the sender's tests replace it.
//!
//! The seam sits above the library's media builders: `UploadResponse` cannot
//! be built outside the library, so [`WaClient::upload`] takes the bytes and
//! the builder's options and returns the finished message. The live adapter is
//! the only untested code on the send path; keep it a thin mapping.

use std::future::Future;
use std::sync::Arc;

use whatsapp_rust::download::MediaType;
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::types::message::AddressingMode;
use whatsapp_rust::wacore::sticker_pack::MediaUploadInfo;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::sync_action_value::StatusPrivacyAction;
use whatsapp_rust::{AppStateError, EditOptions, Jid, SendError, StatusSendOptions, UploadOptions};
use wuphf_connector::Failure;

use crate::addressing::Account;
use crate::chat_state::MuteCall;
use crate::groups::{GroupDirectory, GroupFacts};
use crate::identity::LidStore;
use crate::outbound::{UploadedMedia, sticker_message};
use crate::session::{CurrentContacts, LinkedClient};
use crate::status_audience::Audience;

/// What an upload becomes: the library builder that carries it, with its
/// options.
#[derive(Clone, Debug)]
pub enum OutboundMedia {
    Image(ImageOptions),
    Video(VideoOptions),
    Audio(AudioOptions),
    Document(DocumentOptions),
    /// whatsapp-rust has no sticker builder: [`sticker_message`] is the
    /// connector's own.
    Sticker(StickerOptions),
}

/// The options of a sticker message, like the library's builder options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StickerOptions {
    pub mimetype: Option<String>,
    pub is_animated: bool,
}

/// A chat presence shown around one send (plan 087 phase 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typing {
    Composing,
    Recording,
    Paused,
}

/// One chat action of a chat-state dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatAction {
    Pin(bool),
    Mute(MuteCall),
    Archive(bool),
}

/// The account side (own addresses, LID migration, group addressing) and the
/// LID store come with it, for the address book and the identity resolver.
pub trait WaClient: Account + LidStore + Send + Sync + 'static {
    /// Whether a session is linked: without one every send fails as
    /// transient, so the core redelivers once a new session is linked.
    fn linked(&self) -> Result<(), Failure>;

    /// Send `message` to `to`, returning its message id.
    fn send(
        &self,
        to: Jid,
        message: wa::Message,
    ) -> impl Future<Output = Result<String, Failure>> + Send;

    /// Replace the content of our message `id` in `to`, returning its id.
    fn edit(
        &self,
        to: Jid,
        id: String,
        message: wa::Message,
    ) -> impl Future<Output = Result<String, Failure>> + Send;

    /// Revoke our message `id` in `to`.
    fn revoke(&self, to: Jid, id: String) -> impl Future<Output = Result<(), Failure>> + Send;

    /// React as our account to the message `key` names in `to`; an empty
    /// `emoji` removes our reaction.
    fn react(
        &self,
        to: Jid,
        key: wa::MessageKey,
        emoji: String,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Encrypt and upload `bytes` to WhatsApp and build the message that
    /// carries them.
    fn upload(
        &self,
        bytes: Vec<u8>,
        media: OutboundMedia,
    ) -> impl Future<Output = Result<wa::Message, Failure>> + Send;

    /// Upload a sticker pack's zip, then its thumbnail under the zip's media
    /// key (plan 090): the pack message carries one key for both.
    fn upload_sticker_pack(
        &self,
        zip: Vec<u8>,
        thumbnail: Vec<u8>,
    ) -> impl Future<Output = Result<(MediaUploadInfo, MediaUploadInfo), Failure>> + Send;

    /// Bring `chat` to one chat action's state.
    fn chat_action(
        &self,
        chat: Jid,
        action: ChatAction,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Send read receipts for `ids` in `chat` (from `sender` in a group).
    fn mark_read(
        &self,
        chat: Jid,
        sender: Option<Jid>,
        ids: Vec<String>,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Show "typing…" or "recording…" in `chat`, or end it.
    fn chat_presence(
        &self,
        chat: Jid,
        state: Typing,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    /// A group's facts (subject, timer, …), cached.
    fn group_facts(&self, group: &Jid) -> impl Future<Output = Option<GroupFacts>> + Send;

    /// The owner's status privacy (see [`crate::status_privacy`]); an `Err`
    /// says why it cannot be known.
    fn status_privacy(&self) -> impl Future<Output = Result<StatusPrivacyAction, String>> + Send;

    /// Every saved contact, under each address a contact sync named.
    fn saved_contacts(&self) -> impl Future<Output = Vec<Jid>> + Send;

    /// Post `message` as our story to `audience` (plan 084), returning its id.
    fn post_status(
        &self,
        message: wa::Message,
        audience: Audience,
    ) -> impl Future<Output = Result<String, Failure>> + Send;
}

/// The live client: the running session's client (a logout replaces it, and
/// without one every call fails as transient), and the shared group
/// directory.
pub struct LiveClient {
    linked: LinkedClient,
    groups: Arc<GroupDirectory>,
    /// The current session's contact names, for a story's audience.
    contacts: CurrentContacts,
}

impl LiveClient {
    pub fn new(
        linked: LinkedClient,
        groups: Arc<GroupDirectory>,
        contacts: CurrentContacts,
    ) -> Self {
        Self {
            linked,
            groups,
            contacts,
        }
    }
}

fn transient(error: SendError) -> Failure {
    Failure::Transient(anyhow::Error::new(error))
}

/// An invalid chat-action request (a malformed chat, a past mute end) can
/// never succeed on retry; anything else (encoding, keys, the send) may.
pub fn app_state_failure(error: AppStateError) -> Failure {
    match error {
        AppStateError::InvalidRequest(_) => Failure::permanent(error.to_string()),
        other => Failure::Transient(anyhow::Error::new(other)),
    }
}

impl WaClient for LiveClient {
    async fn send(&self, to: Jid, message: wa::Message) -> Result<String, Failure> {
        let result = self
            .linked
            .get()?
            .send_message(to, message)
            .await
            .map_err(transient)?;
        Ok(result.message_id.into_string())
    }

    async fn edit(&self, to: Jid, id: String, message: wa::Message) -> Result<String, Failure> {
        self.linked
            .get()?
            .edit_message_raw(to, id, message, EditOptions::default())
            .await
            .map_err(transient)
            .map(|result| result.message_id.into_string())
    }

    async fn revoke(&self, to: Jid, id: String) -> Result<(), Failure> {
        self.linked
            .get()?
            .revoke_message_raw(to, id, RevokeType::Sender)
            .await
            .map_err(transient)
            .map(|_| ())
    }

    async fn react(&self, to: Jid, key: wa::MessageKey, emoji: String) -> Result<(), Failure> {
        self.linked
            .get()?
            .send_reaction_raw(to, key, &emoji)
            .await
            .map_err(transient)
            .map(|_| ())
    }

    async fn upload(&self, bytes: Vec<u8>, media: OutboundMedia) -> Result<wa::Message, Failure> {
        let client = self.linked.get()?;
        let kind = match &media {
            OutboundMedia::Image(_) => MediaType::Image,
            OutboundMedia::Video(_) => MediaType::Video,
            OutboundMedia::Audio(_) => MediaType::Audio,
            OutboundMedia::Document(_) => MediaType::Document,
            OutboundMedia::Sticker(_) => MediaType::Sticker,
        };
        let upload = client
            .upload(bytes, kind, UploadOptions::new())
            .await
            .map_err(|error| {
                Failure::Transient(anyhow::Error::new(error).context("upload media to WhatsApp"))
            })?;
        Ok(match media {
            OutboundMedia::Image(options) => image_message(upload, options),
            OutboundMedia::Video(options) => video_message(upload, options),
            OutboundMedia::Audio(options) => audio_message(upload, options),
            OutboundMedia::Document(options) => document_message(upload, options),
            OutboundMedia::Sticker(options) => {
                sticker_message(UploadedMedia::from(&upload), options)
            }
        })
    }

    async fn upload_sticker_pack(
        &self,
        zip: Vec<u8>,
        thumbnail: Vec<u8>,
    ) -> Result<(MediaUploadInfo, MediaUploadInfo), Failure> {
        let client = self.linked.get()?;
        let zip = client
            .upload(zip, MediaType::StickerPack, UploadOptions::new())
            .await
            .map_err(|error| {
                Failure::Transient(anyhow::Error::new(error).context("upload the sticker pack"))
            })?;
        let thumbnail = client
            .upload(
                thumbnail,
                MediaType::StickerPackThumbnail,
                UploadOptions::new().with_media_key(zip.media_key),
            )
            .await
            .map_err(|error| {
                Failure::Transient(
                    anyhow::Error::new(error).context("upload the sticker pack's thumbnail"),
                )
            })?;
        Ok((zip.into(), thumbnail.into()))
    }

    async fn mark_read(
        &self,
        chat: Jid,
        sender: Option<Jid>,
        ids: Vec<String>,
    ) -> Result<(), Failure> {
        let client = self.linked.get()?;
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        client
            .mark_as_read(&chat, sender.as_ref(), &ids)
            .await
            .map_err(|error| {
                Failure::Transient(anyhow::Error::new(error).context("mark the chat read"))
            })
    }

    async fn chat_presence(&self, chat: Jid, state: Typing) -> Result<(), Failure> {
        let client = self.linked.get()?;
        let chatstate = client.chatstate();
        let result = match state {
            Typing::Composing => chatstate.send_composing(&chat).await,
            Typing::Recording => chatstate.send_recording(&chat).await,
            Typing::Paused => chatstate.send_paused(&chat).await,
        };
        result.map_err(|error| Failure::Transient(anyhow::anyhow!("chat presence: {error:?}")))
    }

    async fn chat_action(&self, chat: Jid, action: ChatAction) -> Result<(), Failure> {
        let client = self.linked.get()?;
        let actions = client.chat_actions();
        let result = match action {
            ChatAction::Pin(true) => actions.pin_chat(&chat).await,
            ChatAction::Pin(false) => actions.unpin_chat(&chat).await,
            ChatAction::Mute(MuteCall::Forever) => actions.mute_chat(&chat).await,
            ChatAction::Mute(MuteCall::Until(end_ms)) => {
                actions.mute_chat_until(&chat, end_ms).await
            }
            ChatAction::Mute(MuteCall::Unmute) => actions.unmute_chat(&chat).await,
            ChatAction::Archive(true) => actions.archive_chat(&chat, None).await,
            ChatAction::Archive(false) => actions.unarchive_chat(&chat, None).await,
        };
        result.map_err(app_state_failure)
    }

    fn linked(&self) -> Result<(), Failure> {
        self.linked.get().map(|_| ())
    }

    async fn group_facts(&self, group: &Jid) -> Option<GroupFacts> {
        let client = self.linked.get().ok()?;
        self.groups.facts(&client, group).await
    }

    async fn status_privacy(&self) -> Result<StatusPrivacyAction, String> {
        let client = self.linked.get().map_err(|error| error.to_string())?;
        crate::status_privacy::current(&client).await
    }

    async fn saved_contacts(&self) -> Vec<Jid> {
        let Some(contacts) = self.contacts.get() else {
            return Vec::new();
        };
        match contacts.run(crate::contacts::saved).await {
            Ok(saved) => saved
                .into_iter()
                .filter_map(|contact| contact.jid.parse().ok())
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "could not read the saved contacts");
                Vec::new()
            }
        }
    }

    async fn post_status(
        &self,
        message: wa::Message,
        audience: Audience,
    ) -> Result<String, Failure> {
        let options = StatusSendOptions::default().with_privacy(audience.setting);
        self.linked
            .get()?
            .status()
            .send_raw(message, &audience.recipients, options)
            .await
            .map(|result| result.message_id.into_string())
            .map_err(|error| match error {
                SendError::InvalidRequest(_) => Failure::permanent(error.to_string()),
                other => transient(other),
            })
    }
}

impl LidStore for LiveClient {
    async fn lid_for_pn(&self, pn: &Jid) -> Option<Jid> {
        self.linked.get().ok()?.lid_for_pn(pn).await
    }

    async fn pn_for_lid(&self, lid: &Jid) -> Option<Jid> {
        self.linked.get().ok()?.pn_for_lid(lid).await
    }
}

impl Account for LiveClient {
    fn own_pn(&self) -> Option<Jid> {
        self.linked.get().ok()?.pn()
    }

    fn own_lid(&self) -> Option<Jid> {
        self.linked.get().ok()?.lid()
    }

    async fn lid_migrated(&self) -> bool {
        match self.linked.get() {
            Ok(client) => client.is_lid_migrated().await,
            Err(_) => false,
        }
    }

    async fn group_mode(&self, group: &Jid) -> Option<AddressingMode> {
        Account::group_mode(&*self.linked.get().ok()?, group).await
    }
}
