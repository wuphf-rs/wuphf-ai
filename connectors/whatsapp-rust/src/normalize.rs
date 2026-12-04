//! Inbound normalization: WhatsApp messages become the core's normalized
//! event frames. The connector stays thin — no routing or bridge decisions
//! here, only platform-object to event mapping, matching the semantics of the
//! Go whatsmeow connector (`connectors/whatsapp/internal/whatsapp/updates.go`).

use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{debug, warn};
use whatsapp_rust::bot::MessageContext;
use whatsapp_rust::client::Client;
use whatsapp_rust::types::message::MessageInfo;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Jid, Server};
use wuphf_connector::MediaClient;
use wuphf_proto::connector as pb;

use crate::addressing::AddressBook;
use crate::avatars::Avatars;
use crate::chats::{Sightings, sighting_updates};
use crate::community;
use crate::disappearing::{
    CHAT_UPDATE_BATCH, chat_update_frames, ephemeral_setting, message_timer,
};
use crate::identity::{Identity, MigrationGate, migrations_for};
use crate::media;
use crate::posting::{is_broadcast_list, is_status_broadcast};
use crate::unread::UnreadLog;

/// Follows the sender's name on a message that came through a broadcast list
/// (plan 085; Go `broadcastTag`).
const BROADCAST_TAG: &str = "[broadcast]";
use crate::names::ChatTitles;

/// Maps inbound WhatsApp messages onto core event frames and queues them for
/// the session loop. Cheap to clone: every handle shares the one frame sink.
#[derive(Clone)]
pub struct Normalizer {
    inputs: mpsc::Sender<pb::ClientFrame>,
    titles: Arc<ChatTitles>,
    avatars: Arc<Avatars>,
    media: MediaClient,
    sightings: Arc<Sightings>,
    identity: Arc<Identity>,
    migrations: Arc<MigrationGate>,
    addresses: Arc<AddressBook>,
    /// Incoming messages until their chat is marked read (plan 087 phase 4b).
    unread: Option<Arc<UnreadLog>>,
}

/// The names a message needs, resolved from the contacts table before it is
/// normalized.
#[derive(Debug, Default)]
struct Names {
    /// The sender's display name (not for the owner's own messages).
    sender: Option<String>,
    /// Each person the message mentions.
    mentions: Vec<Mention>,
    /// The chat's and the sender's canonical ids; `None` (as in tests)
    /// reports their bare ids.
    chat_id: Option<String>,
    sender_id: Option<String>,
}

/// A person a message mentions (plan 089): WhatsApp writes `@<user>` in the
/// text and lists their JID. The mirror shows `@<name>` when the name is
/// known, and links it to their direct chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mention {
    /// The JID's user part, as it follows the `@` in the text.
    pub user: String,
    /// Their display name, when the contacts table knows one.
    pub name: Option<String>,
    /// Their direct chat, as this connector names chats (canonical).
    pub chat_id: String,
    /// Their phone number, when known.
    pub phone: Option<String>,
}

impl Normalizer {
    pub fn new(
        inputs: mpsc::Sender<pb::ClientFrame>,
        titles: Arc<ChatTitles>,
        avatars: Arc<Avatars>,
        media: MediaClient,
        identity: Arc<Identity>,
        migrations: Arc<MigrationGate>,
        addresses: Arc<AddressBook>,
    ) -> Self {
        Self {
            inputs,
            titles,
            avatars,
            media,
            sightings: Arc::new(Sightings::default()),
            identity,
            migrations,
            addresses,
            unread: None,
        }
    }

    /// The normalizer recording incoming messages for marking read.
    pub fn with_unread(mut self, unread: Arc<UnreadLog>) -> Self {
        self.unread = Some(unread);
        self
    }

    /// A message, handled in each direct chat it belongs to (see
    /// [`broadcast_copies`]).
    pub async fn handle(&self, ctx: MessageContext) {
        // The full-quality copy of an HD photo or video: its standard copy was
        // already bridged, and WhatsApp shows the two as one.
        if media::is_dual_upload_child(&ctx.message) {
            debug!(message_id = %ctx.info.id, "skipping the HD copy of already-bridged media");
            return;
        }
        let (copies, broadcast) = broadcast_copies(&ctx.info);
        for info in copies {
            // The same message and client, under this copy's chat.
            let mut copy = ctx.clone();
            copy.info = info;
            self.handle_copy(copy, broadcast).await;
        }
    }

    /// One copy of a message, in the chat it belongs to; `broadcast` tags its
    /// sender as having come through a broadcast list.
    async fn handle_copy(&self, ctx: MessageContext, broadcast: bool) {
        let (client, info) = (&*ctx.client, &ctx.info);
        // Before the title is resolved, so the newest push name names the chat.
        // The owner's own messages carry the owner's push name: never stored.
        if !info.source.is_from_me && is_person(&info.source.sender) {
            self.titles
                .contacts()
                .upsert_push_name(bare_id(&info.source.sender), &info.push_name)
                .await;
        }
        // The chat is canonicalized once and threaded through every frame, and
        // any address change is reported before them, so the core binds both
        // forms to one conversation before it resolves this message (Go
        // `Handle`).
        let chat = self.identity.canonical(client, &info.source.chat).await;
        let sender = self
            .identity
            .canonical_id(client, &info.source.sender)
            .await;
        let alternate = self.identity.alternate(client, &chat).await;
        let migrations =
            self.migrations
                .unseen(migrations_for(&info.source, &chat, alternate.as_ref()));
        for migration in migrations {
            let frame = frame(pb::client_frame::Body::IdentityMigrated(migration));
            if self.inputs.send(frame).await.is_err() {
                warn!("core session input closed; dropping a WhatsApp identity migration");
                return;
            }
        }
        let chat_id = chat.to_string();
        self.addresses.observe(&chat_id, &info.source);
        let title = self.titles.name(client, info).await;
        // A message's media is fetched before it is mapped: the create names the
        // stored attachment. Protocol messages and reactions carry none.
        let base = ctx.message.get_base_message();
        let mut attachments = Vec::new();
        if !base.protocol_message.is_set() && !base.reaction_message.is_set() {
            match media::fetch(client, &self.media, base).await {
                Ok(attachment) => attachments.extend(attachment),
                Err(error) => {
                    warn!(
                        chat = %info.source.chat,
                        message_id = %info.id,
                        %error,
                        "dropping a WhatsApp media message: the media could not be fetched"
                    );
                    // The owner is told, so the drop is never silent.
                    let chat = title
                        .as_ref()
                        .map(crate::names::display)
                        .unwrap_or_else(|| bare_id(&info.source.chat));
                    wuphf_connector::send_notice(
                        &self.inputs,
                        pb::NoticeKind::MediaUnavailable,
                        media_failure_detail(base, info, &chat, &error),
                    );
                    return;
                }
            }
        }
        let mut sender_name = self.sender_display_name(client, info).await;
        if broadcast {
            sender_name = Some(match sender_name {
                Some(name) => format!("{name} {BROADCAST_TAG}"),
                None => BROADCAST_TAG.to_owned(),
            });
        }
        let names = Names {
            sender: sender_name,
            mentions: self.mentions(client, &ctx.message).await,
            chat_id: Some(chat_id.clone()),
            sender_id: Some(sender),
        };
        let Some(frame) = normalize(info, &ctx.message, title.clone(), &names, &attachments) else {
            return;
        };
        self.report_first_sighting(client, info, &chat_id, title)
            .await;
        // An incoming message stays unread until its chat is marked read.
        if let Some(unread) = &self.unread
            && !info.source.is_from_me
            && !is_status_broadcast(&info.source.chat)
            && matches!(frame.body, Some(pb::client_frame::Body::MessageCreate(_)))
        {
            unread.add(&chat_id, info.source.sender.clone(), info.id.to_string());
        }
        if self.inputs.send(frame).await.is_err() {
            warn!("core session input closed; dropping inbound WhatsApp event");
        }
    }

    /// The first time this process sees a chat, one snapshot of what is known
    /// about it (title, a group's description and member count, the picture),
    /// before the message: it gives a new mirror thread's info card its
    /// content. Sent from here, an event handler, never from the sender.
    /// Reported under `chat_id`, the chat's canonical id, only.
    async fn report_first_sighting(
        &self,
        client: &Client,
        info: &MessageInfo,
        chat_id: &str,
        title: Option<pb::ChatName>,
    ) {
        let chat = info.source.chat.to_non_ad();
        if !matches!(chat.server, Server::Pn | Server::Lid | Server::Group)
            || !self.sightings.first(chat_id)
        {
            return;
        }
        let groups = self.titles.groups();
        let facts = if chat.server == Server::Group {
            groups.facts(client, &chat).await
        } else {
            None
        };
        let community = match &facts {
            Some(facts) => groups.community(client, facts).await,
            None => None,
        };
        let community =
            community::reported(community.as_ref().map(|(jid, name)| (jid, name.as_str())));
        let avatar = self.avatars.fetch(client, &chat).await;
        let group = facts.as_ref().map(|facts| (facts, community));
        let updates = sighting_updates(vec![chat_id.to_owned()], title, group, avatar);
        for frame in chat_update_frames(updates, CHAT_UPDATE_BATCH, true) {
            if self.inputs.send(frame).await.is_err() {
                warn!("core session input closed; dropping a WhatsApp chat snapshot");
                return;
            }
        }
    }

    /// The sender's name from the contacts table, like the Go connector's
    /// `PersonName`. `None` for the owner's own messages ("Me").
    async fn sender_display_name(&self, client: &Client, info: &MessageInfo) -> Option<String> {
        if info.source.is_from_me || !is_person(&info.source.sender) {
            return None;
        }
        let person = self
            .titles
            .person(client, &info.source.sender, info.source.sender_alt.as_ref())
            .await;
        Some(person.name())
    }

    /// The people a message mentions: their names where known, their direct
    /// chats and their numbers. An edit's mentions are its new body's.
    async fn mentions(&self, client: &Client, message: &wa::Message) -> Vec<Mention> {
        let Some(context) = mention_context(message) else {
            return Vec::new();
        };
        let mut mentions = Vec::new();
        for id in &context.mentioned_jid {
            let Ok(jid) = id.parse::<Jid>() else {
                continue;
            };
            let jid = jid.to_non_ad();
            let person = self.titles.person(client, &jid, None).await;
            let phone = match jid.server {
                Server::Pn => Some(jid.clone()),
                _ => self.identity.alternate(client, &jid).await,
            }
            .filter(|phone| phone.server == Server::Pn)
            .map(|phone| phone.user.to_string());
            mentions.push(Mention {
                user: jid.user.to_string(),
                name: person.names.is_named().then(|| person.name()),
                chat_id: self.identity.canonical_id(client, &jid).await,
                phone,
            });
        }
        mentions
    }
}

/// Where a message lists its mentions: its own context, or an edit's new
/// body's.
fn mention_context(message: &wa::Message) -> Option<&wa::ContextInfo> {
    context_info(message).or_else(|| {
        message
            .get_base_message()
            .protocol_message
            .as_option()
            .and_then(|protocol| protocol.edited_message.as_option())
            .and_then(context_info)
    })
}

/// A phone or LID JID: someone a name can be stored for.
fn is_person(jid: &Jid) -> bool {
    matches!(jid.server, Server::Pn | Server::Lid)
}

/// Replace each `@<user>` mention in `text` with `@<name>` (the name when
/// known), and return a span over each (plan 089) linking it to the person's
/// direct chat. A mention only matches a whole user part: `@1555` does not
/// touch `@15550`.
pub fn render_mentions(text: &str, mentions: &[Mention]) -> (String, Vec<pb::TextSpan>) {
    if mentions.is_empty() {
        return (text.to_owned(), Vec::new());
    }
    let mut rendered = String::with_capacity(text.len());
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        rendered.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let matched = mentions.iter().find(|mention| {
            !mention.user.is_empty()
                && after.starts_with(mention.user.as_str())
                && !after[mention.user.len()..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric)
        });
        let start = rendered.len();
        rendered.push('@');
        match matched {
            Some(mention) => {
                rendered.push_str(mention.name.as_deref().unwrap_or(&mention.user));
                rest = &after[mention.user.len()..];
                spans.push(pb::TextSpan {
                    start: start as u32,
                    length: (rendered.len() - start) as u32,
                    target: Some(pb::text_span::Target::Mention(pb::SpanMention {
                        user_chat_id: mention.chat_id.clone(),
                        phone: mention.phone.clone(),
                        thread_id: None,
                    })),
                });
            }
            None => rest = after,
        }
    }
    rendered.push_str(rest);
    (rendered, spans)
}

/// The detail of the owner notice for media that could not be fetched: what it
/// was, who sent it, where, and why it failed.
fn media_failure_detail(
    base: &wa::Message,
    info: &MessageInfo,
    chat: &str,
    error: &media::InboundMediaError,
) -> String {
    use pb::attachment::Kind;
    let what = match media::inbound_media(base).map(|media| media.metadata.kind()) {
        Some(Kind::Image) => "a photo",
        Some(Kind::Video) => "a video",
        Some(Kind::Audio) => "an audio message",
        Some(Kind::File) => "a document",
        Some(Kind::Sticker) => "a sticker",
        _ => "media",
    };
    let sender = if info.source.is_from_me {
        "you".to_owned()
    } else if info.push_name.trim().is_empty() {
        bare_id(&info.source.sender)
    } else {
        info.push_name.trim().to_owned()
    };
    format!("{what} from {sender} in {chat}: {error}")
}

/// The device part stripped, nothing else: the key of the connector's own
/// tables. Ids on the wire go through `Identity::canonical`.
/// Where a broadcast-list message belongs (plan 085; Go `broadcastCopies`).
/// WhatsApp shows a broadcast in the direct chat with each person, never as a
/// chat of its own, so the bridge does too: one sent to the owner goes to the
/// sender's DM; one the owner sent from the phone goes to the DM of each
/// person it was sent to (the stanza's `<participants>`, none when it names
/// none); anything else (status@broadcast is not a list) is itself. The
/// bool says the copies came out of a broadcast list.
pub(crate) fn broadcast_copies(info: &MessageInfo) -> (Vec<MessageInfo>, bool) {
    if !is_broadcast_list(&info.source.chat) {
        return (vec![info.clone()], false);
    }
    if !info.source.is_from_me {
        return (vec![in_chat(info, info.source.sender.to_non_ad())], true);
    }
    let mut chats: Vec<Jid> = Vec::new();
    for recipient in &info.bcl_participants {
        let chat = recipient.to_non_ad();
        if !chats.contains(&chat) {
            chats.push(chat);
        }
    }
    let copies = chats.into_iter().map(|chat| in_chat(info, chat)).collect();
    (copies, true)
}

/// `info` moved to the direct chat `chat`.
fn in_chat(info: &MessageInfo, chat: Jid) -> MessageInfo {
    let mut moved = info.clone();
    moved.source.chat = chat;
    moved.source.is_group = false;
    moved.source.broadcast_list_owner = None;
    moved.bcl_participants.clear();
    moved
}

pub fn bare_id(jid: &whatsapp_rust::Jid) -> String {
    jid.to_non_ad().to_string()
}

/// One inbound message as a core frame, or `None` when it is not bridged.
/// `chat_name` is the chat's name as the namer resolved it (plan 099).
/// `names` holds the sender's and the mentioned people's names; `attachments`
/// the message's media, already stored in the core.
fn normalize(
    info: &MessageInfo,
    message: &wa::Message,
    chat_name: Option<pb::ChatName>,
    names: &Names,
    attachments: &[pb::Attachment],
) -> Option<pb::ClientFrame> {
    let chat = names
        .chat_id
        .clone()
        .unwrap_or_else(|| bare_id(&info.source.chat));
    let sender = names
        .sender_id
        .clone()
        .unwrap_or_else(|| bare_id(&info.source.sender));
    // Ephemeral, view-once, device-sent and document-with-caption wrappers are
    // looked through: in a chat with disappearing messages on, nearly every
    // message arrives wrapped.
    let base = message.get_base_message();

    if let Some(protocol) = base.protocol_message.as_option() {
        return match protocol.r#type {
            // WhatsApp carries an edit as a protocol message whose key names the
            // original message and whose edited body holds the new content; the
            // core suppresses no-op and echoed edits by comparing text.
            Some(wa::message::protocol_message::Type::MESSAGE_EDIT) => {
                let original_id = protocol.key.as_option()?.id.clone()?;
                if original_id.is_empty() {
                    return None;
                }
                // The new body names its mentions like a new message does.
                let edited = protocol
                    .edited_message
                    .as_option()
                    .and_then(|edited| edited.text_content())
                    .map(|text| render_mentions(text, &names.mentions));
                let (text, spans) = match edited {
                    Some((text, spans)) => (Some(text), spans),
                    None => (None, Vec::new()),
                };
                Some(frame(pb::client_frame::Body::MessageEdit(
                    pb::MessageEditEvent {
                        chat_id: chat,
                        thread_id: None,
                        platform_message_id: original_id,
                        text,
                        spans,
                    },
                )))
            }
            // A timer change arrives as an EPHEMERAL_SETTING protocol message (0
            // turns it off); it updates the chat, not a message.
            Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING) => Some(frame(
                pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
                    updates: vec![ephemeral_setting(chat, info, protocol)],
                    snapshot: false,
                }),
            )),
            // A delete arrives as a REVOKE protocol message naming the revoked
            // message; the core resolves it and fans the deletion out.
            Some(wa::message::protocol_message::Type::REVOKE) => {
                let revoked_id = protocol.key.as_option()?.id.clone()?;
                if revoked_id.is_empty() {
                    return None;
                }
                Some(frame(pb::client_frame::Body::MessageDelete(
                    pb::MessageDeleteEvent {
                        chat_id: chat,
                        thread_id: None,
                        platform_message_id: revoked_id,
                    },
                )))
            }
            _ => None,
        };
    }

    // A reaction names the reacted message and holds the emoji (empty text
    // clears the reactor's reaction); the core fans it to the other endpoints.
    if let Some(reaction) = base.reaction_message.as_option() {
        let target = reaction.key.as_option()?.id.clone()?;
        if target.is_empty() {
            return None;
        }
        return Some(frame(pb::client_frame::Body::Reaction(pb::ReactionEvent {
            chat_id: chat,
            thread_id: None,
            platform_message_id: target,
            sender,
            sender_name: sender_name(info, names.sender.as_deref()),
            emoji: reaction.text.clone().unwrap_or_default(),
            from_me: info.source.is_from_me,
        })));
    }

    // A message whose media was not fetched is not bridged: delivering its
    // caption alone would silently lose the attachment (the Go connector
    // drops it too).
    if has_attachment(base) && attachments.is_empty() {
        return None;
    }
    let text = mark_view_once(message, base, message_text(base));
    let (text, spans) = render_mentions(&text, &names.mentions);
    if text.is_empty() && attachments.is_empty() {
        return None;
    }
    let reply_to_chat_id = reply_chat(message, &chat);
    Some(frame(pb::client_frame::Body::MessageCreate(Box::new(
        pb::MessageCreateEvent {
            sticker_pack: None,
            chat_id: chat,
            thread_id: None,
            // The core names a freshly provisioned mirror thread from the
            // chat's name, and renames one still named with the raw id.
            chat_name,
            platform_message_id: info.id.to_string(),
            // The participant labels every chat kind but a channel: without it,
            // a direct chat's two sides are indistinguishable on a mirror. A
            // channel post's only author is the channel, already the thread's
            // title, and a mirror labels nothing without a participant.
            participant: (info.source.chat.server != Server::Newsletter).then(|| sender.clone()),
            sender,
            text: (!text.is_empty()).then_some(text),
            attachments: attachments.to_vec(),
            reply_to_platform_message_id: reply_target(message),
            timestamp_ms: info.timestamp.as_millis(),
            sender_name: sender_name(info, names.sender.as_deref()),
            disappearing: message_timer(message),
            // WhatsApp names its owner as the session account, not by owner_ids.
            sender_account: None,
            reply_to_chat_id,
            spans,
        },
    ))))
}

/// The per-message sender label: the name the contacts table resolved
/// (`resolved`), else the raw push name. The account owner's own messages are
/// labelled "Me" so a direct chat's two sides stay distinguishable on the
/// mirror; any sender whose device is not the primary phone is tagged as
/// writing from a linked device.
fn sender_name(info: &MessageInfo, resolved: Option<&str>) -> Option<String> {
    let name = if info.source.is_from_me {
        "Me".to_owned()
    } else {
        resolved
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| info.push_name.trim())
            .to_owned()
    };
    if name.is_empty() {
        return None;
    }
    if info.source.sender.device != 0 {
        return Some(format!("{name} (linked device)"));
    }
    Some(name)
}

/// The message's text: its body, else the caption of its image, video or
/// document, as the Go connector's `messageText` reads it.
fn message_text(base: &wa::Message) -> String {
    base.text_content()
        .or_else(|| base.get_caption())
        .unwrap_or_default()
        .to_owned()
}

/// Labels a bridged view-once photo, video or voice note so the mirror copy is
/// recognisable as one (the original disappears once opened on WhatsApp).
const VIEW_ONCE_MARKER: &str = "👁️ View once";

/// Prefixes the view-once marker to a view-once photo, video or voice note's
/// text: the marker alone when it has no caption. Anything else is returned
/// unchanged, as in the Go connector, which marks only those three.
fn mark_view_once(message: &wa::Message, base: &wa::Message, text: String) -> String {
    let plays_once = message.is_view_once()
        && (base.image_message.is_set()
            || base.video_message.is_set()
            || base.audio_message.is_set());
    match (plays_once, text.is_empty()) {
        (false, _) => text,
        (true, true) => VIEW_ONCE_MARKER.to_owned(),
        (true, false) => format!("{VIEW_ONCE_MARKER}\n{text}"),
    }
}

fn reply_target(message: &wa::Message) -> Option<String> {
    let stanza_id = context_info(message)?.stanza_id.clone()?;
    (!stanza_id.is_empty()).then_some(stanza_id)
}

/// The chat a reply quotes from, when it is another chat than `chat` (plan
/// 083): a group message replied to privately, a story replied to. Only a
/// group, a broadcast (the story feed) or a channel is named: a person's
/// address may be this very chat under its other form (phone number or
/// LID), where the core would then miss the quote.
fn reply_chat(message: &wa::Message, chat: &str) -> Option<String> {
    let remote = context_info(message)?.remote_jid.as_deref()?;
    let jid: whatsapp_rust::Jid = remote.parse().ok()?;
    if !matches!(
        jid.server,
        Server::Group | Server::Broadcast | Server::Newsletter
    ) {
        return None;
    }
    let quoted = bare_id(&jid);
    (quoted != chat).then_some(quoted)
}

/// The reply, mention and timer context of a message's content, read off the
/// base message so ephemeral, view-once and device-sent wrappers are looked
/// through.
pub fn context_info(message: &wa::Message) -> Option<&wa::ContextInfo> {
    let base = message.get_base_message();
    base.extended_text_message
        .as_option()
        .and_then(|m| m.context_info.as_option())
        .or_else(|| {
            base.image_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            base.video_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            base.document_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            base.audio_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            base.sticker_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
}

fn has_attachment(message: &wa::Message) -> bool {
    message.image_message.as_option().is_some()
        || message.video_message.as_option().is_some()
        || message.document_message.as_option().is_some()
        || message.audio_message.as_option().is_some()
        || message.sticker_message.as_option().is_some()
}

pub fn frame(body: pb::client_frame::Body) -> pb::ClientFrame {
    pb::ClientFrame { body: Some(body) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::Timestamp;
    use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
    use whatsapp_rust::waproto::protobuf::MessageField;

    fn info() -> MessageInfo {
        let mut info = MessageInfo {
            id: "wa-1".into(),
            push_name: "Alice".into(),
            timestamp: Timestamp::from_secs(1_700_000_500).unwrap(),
            ..Default::default()
        };
        info.source.chat = "1555@s.whatsapp.net".parse().unwrap();
        info.source.sender = "1555@s.whatsapp.net".parse().unwrap();
        info
    }

    fn create(frame: Option<pb::ClientFrame>) -> pb::MessageCreateEvent {
        match frame.and_then(|frame| frame.body) {
            Some(pb::client_frame::Body::MessageCreate(event)) => *event,
            other => panic!("expected a create, got {other:?}"),
        }
    }

    fn chat_update(frame: Option<pb::ClientFrame>) -> pb::ChatUpdateEvent {
        match frame.and_then(|frame| frame.body) {
            Some(pb::client_frame::Body::ChatUpdate(event)) => event,
            other => panic!("expected a chat update, got {other:?}"),
        }
    }

    fn timed_text() -> wa::Message {
        wa::Message::text_with_context("hi", {
            let mut built = wa::ContextInfo::default();
            built.expiration = Some(86_400);
            built.ephemeral_setting_timestamp = Some(1_700_000_000);
            built
        })
    }

    #[test]
    fn a_create_carries_the_message_timer() {
        let event = create(normalize(
            &info(),
            &timed_text(),
            None,
            &Names::default(),
            &[],
        ));
        assert_eq!(
            event.disappearing,
            Some(pb::DisappearingTimer {
                seconds: 86_400,
                setting_timestamp: Some(1_700_000_000),
            })
        );
        let off = wa::Message::text_with_context("hi", {
            let mut built = wa::ContextInfo::default();
            built.expiration = Some(0);
            built
        });
        for none in [off, wa::Message::text("hi")] {
            let event = create(normalize(&info(), &none, None, &Names::default(), &[]));
            assert_eq!(event.disappearing, None);
        }
    }

    #[test]
    fn the_resolved_name_names_the_chat() {
        let message = wa::Message::text("hi");
        let alice = crate::names::person_parts(
            "1555",
            &crate::contacts::ContactNames {
                push_name: Some("Alice".into()),
                ..Default::default()
            },
        );
        let titled = create(normalize(
            &info(),
            &message,
            Some(alice),
            &Names::default(),
            &[],
        ));
        assert_eq!(
            titled
                .chat_name
                .as_ref()
                .map(crate::names::shown)
                .as_deref(),
            Some("[P] Alice (1555)")
        );
        let untitled = create(normalize(&info(), &message, None, &Names::default(), &[]));
        assert_eq!(untitled.chat_name, None);
    }

    fn ephemeral_setting_message(seconds: u32, setting_timestamp: Option<i64>) -> wa::Message {
        {
            let mut built = wa::Message::default();
            built.protocol_message = MessageField::some({
                let mut built = wa::message::ProtocolMessage::default();
                built.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING);
                built.ephemeral_expiration = Some(seconds);
                built.ephemeral_setting_timestamp = setting_timestamp;
                built
            });
            built
        }
    }

    #[test]
    fn a_timer_setting_updates_the_chat() {
        for seconds in [604_800, 0] {
            let event = chat_update(normalize(
                &info(),
                &ephemeral_setting_message(seconds, Some(1_700_000_000)),
                None,
                &Names::default(),
                &[],
            ));
            assert_eq!(
                event.updates,
                [pb::ChatUpdate {
                    chat_id: "1555@s.whatsapp.net".into(),
                    disappearing: Some(pb::DisappearingTimer {
                        seconds,
                        setting_timestamp: Some(1_700_000_000),
                    }),
                    ..Default::default()
                }]
            );
        }
        // Without its own timestamp, the setting dates from the message.
        let event = chat_update(normalize(
            &info(),
            &ephemeral_setting_message(86_400, None),
            None,
            &Names::default(),
            &[],
        ));
        assert_eq!(
            event.updates[0].disappearing,
            Some(pb::DisappearingTimer {
                seconds: 86_400,
                setting_timestamp: Some(1_700_000_500),
            })
        );
    }

    #[test]
    fn mentions_render_as_names() {
        let mentions = vec![
            mention("1555", Some("Alice Smith")),
            mention("8888", Some("Bob (1666)")),
        ];
        let text = |raw: &str, mentions: &[Mention]| render_mentions(raw, mentions).0;
        assert_eq!(
            text("hi @1555 and @8888, see @1999", &mentions),
            "hi @Alice Smith and @Bob (1666), see @1999"
        );
        // Only a whole user part matches.
        assert_eq!(text("@15550 @1555", &mentions), "@15550 @Alice Smith");
        assert_eq!(text("mail me@ x @", &mentions), "mail me@ x @");
        assert_eq!(text("@1555", &[]), "@1555");
        assert_eq!(text("ünï @1555!", &mentions), "ünï @Alice Smith!");
    }

    /// A person known by their phone JID, named or not.
    fn mention(user: &str, name: Option<&str>) -> Mention {
        Mention {
            user: user.into(),
            name: name.map(str::to_owned),
            chat_id: format!("{user}@s.whatsapp.net"),
            phone: Some(user.into()),
        }
    }

    /// `(text, user_chat_id, phone)` for each span, the text cut from `text`.
    fn mention_spans(text: &str, spans: &[pb::TextSpan]) -> Vec<(String, String, Option<String>)> {
        spans
            .iter()
            .map(|span| {
                let range = span.start as usize..(span.start + span.length) as usize;
                let Some(pb::text_span::Target::Mention(mention)) = &span.target else {
                    panic!("not a mention: {span:?}");
                };
                (
                    text[range].to_owned(),
                    mention.user_chat_id.clone(),
                    mention.phone.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn each_mention_gets_a_span_over_its_rendered_text() {
        // An unnamed mention keeps its number but still links.
        let mentions = vec![mention("1555", Some("Ålice")), mention("1777", None)];
        let (text, spans) = render_mentions("hé @1555 @1777 @1999", &mentions);
        assert_eq!(text, "hé @Ålice @1777 @1999");
        assert_eq!(
            mention_spans(&text, &spans),
            [
                (
                    "@Ålice".to_owned(),
                    "1555@s.whatsapp.net".to_owned(),
                    Some("1555".to_owned())
                ),
                (
                    "@1777".to_owned(),
                    "1777@s.whatsapp.net".to_owned(),
                    Some("1777".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn an_edit_renders_its_mentions_like_a_new_message() {
        let names = Names {
            mentions: vec![mention("1777", Some("Bob"))],
            ..Names::default()
        };
        let message = protocol(
            wa::message::protocol_message::Type::MESSAGE_EDIT,
            Some(wa::Message::text_with_context("now @1777", {
                let mut built = wa::ContextInfo::default();
                built.mentioned_jid = vec!["1777@s.whatsapp.net".into()];
                built
            })),
        );
        // The edit's mentions are its new body's.
        assert_eq!(
            mention_context(&message).map(|context| context.mentioned_jid.clone()),
            Some(vec!["1777@s.whatsapp.net".to_owned()])
        );
        match normalize(&info(), &message, None, &names, &[]).and_then(|f| f.body) {
            Some(pb::client_frame::Body::MessageEdit(event)) => {
                let text = event.text.expect("the edit has text");
                assert_eq!(text, "now @Bob");
                assert_eq!(
                    mention_spans(&text, &event.spans),
                    [(
                        "@Bob".to_owned(),
                        "1777@s.whatsapp.net".to_owned(),
                        Some("1777".to_owned())
                    )]
                );
            }
            other => panic!("expected an edit, got {other:?}"),
        }
    }

    #[test]
    fn frames_use_the_canonical_ids() {
        // The message arrived under the phone form; the handler resolved its LID.
        let names = Names {
            chat_id: Some("9@lid".into()),
            sender_id: Some("9@lid".into()),
            ..Names::default()
        };
        let event = create(normalize(
            &info(),
            &wa::Message::text("hi"),
            None,
            &names,
            &[],
        ));
        assert_eq!(event.chat_id, "9@lid");
        assert_eq!(event.sender, "9@lid");
        assert_eq!(event.participant.as_deref(), Some("9@lid"));
        let reaction = {
            let mut built = wa::Message::default();
            built.reaction_message = MessageField::some({
                let mut built = wa::message::ReactionMessage::default();
                built.key = key("wa-0");
                built.text = Some("👍".into());
                built
            });
            built
        };
        match normalize(&info(), &reaction, None, &names, &[]).and_then(|f| f.body) {
            Some(pb::client_frame::Body::Reaction(event)) => {
                assert_eq!(
                    (event.chat_id.as_str(), event.sender.as_str()),
                    ("9@lid", "9@lid")
                );
            }
            other => panic!("expected a reaction, got {other:?}"),
        }
    }

    #[test]
    fn a_channel_post_carries_no_participant() {
        let mut info = info();
        info.source.chat = "120363181769002755@newsletter".parse().unwrap();
        info.source.sender = info.source.chat.clone();
        let event = create(normalize(
            &info,
            &wa::Message::text("news"),
            None,
            &Names::default(),
            &[],
        ));
        assert_eq!(event.participant, None);
        assert_eq!(event.sender, "120363181769002755@newsletter");
    }

    #[test]
    fn a_create_carries_the_resolved_names() {
        let mut info = info();
        info.source.chat = "123@g.us".parse().unwrap();
        let message = wa::Message::text_with_context("ping @1777", {
            let mut built = wa::ContextInfo::default();
            built.mentioned_jid = vec!["1777@s.whatsapp.net".into()];
            built
        });
        let names = Names {
            sender: Some("Alice Smith".into()),
            mentions: vec![mention("1777", Some("Bob (1777)"))],
            ..Names::default()
        };
        let event = create(normalize(&info, &message, None, &names, &[]));
        assert_eq!(event.sender_name.as_deref(), Some("Alice Smith"));
        assert_eq!(event.text.as_deref(), Some("ping @Bob (1777)"));
        // Without a resolved name, the push name; the owner is "Me".
        let event = create(normalize(&info, &message, None, &Names::default(), &[]));
        assert_eq!(event.sender_name.as_deref(), Some("Alice"));
        info.source.is_from_me = true;
        let event = create(normalize(&info, &message, None, &names, &[]));
        assert_eq!(event.sender_name.as_deref(), Some("Me"));
    }

    /// `inner` inside a disappearing-messages wrapper, as WhatsApp sends nearly
    /// every message in a chat with a timer on.
    fn ephemeral(inner: wa::Message) -> wa::Message {
        {
            let mut built = wa::Message::default();
            built.ephemeral_message = MessageField::some({
                let mut built = wa::message::FutureProofMessage::default();
                built.message = MessageField::some(inner);
                built
            });
            built
        }
    }

    fn key(id: &str) -> MessageField<wa::MessageKey> {
        MessageField::some({
            let mut built = wa::MessageKey::default();
            built.id = Some(id.into());
            built
        })
    }

    fn protocol(
        kind: wa::message::protocol_message::Type,
        edited: Option<wa::Message>,
    ) -> wa::Message {
        {
            let mut built = wa::Message::default();
            built.protocol_message = MessageField::some({
                let mut built = wa::message::ProtocolMessage::default();
                built.r#type = Some(kind);
                built.key = key("wa-0");
                built.edited_message = edited.map(MessageField::some).unwrap_or_default();
                built
            });
            built
        }
    }

    #[test]
    fn a_wrapped_reaction_is_bridged() {
        let message = ephemeral({
            let mut built = wa::Message::default();
            built.reaction_message = MessageField::some({
                let mut built = wa::message::ReactionMessage::default();
                built.key = key("wa-0");
                built.text = Some("👍".into());
                built
            });
            built
        });
        match normalize(&info(), &message, None, &Names::default(), &[]).and_then(|f| f.body) {
            Some(pb::client_frame::Body::Reaction(event)) => {
                assert_eq!(event.platform_message_id, "wa-0");
                assert_eq!(event.emoji, "👍");
            }
            other => panic!("expected a reaction, got {other:?}"),
        }
    }

    #[test]
    fn a_wrapped_edit_is_bridged() {
        let message = ephemeral(protocol(
            wa::message::protocol_message::Type::MESSAGE_EDIT,
            Some(wa::Message::text("new")),
        ));
        match normalize(&info(), &message, None, &Names::default(), &[]).and_then(|f| f.body) {
            Some(pb::client_frame::Body::MessageEdit(event)) => {
                assert_eq!(event.platform_message_id, "wa-0");
                assert_eq!(event.text.as_deref(), Some("new"));
            }
            other => panic!("expected an edit, got {other:?}"),
        }
    }

    #[test]
    fn a_wrapped_revoke_is_bridged() {
        let message = ephemeral(protocol(wa::message::protocol_message::Type::REVOKE, None));
        match normalize(&info(), &message, None, &Names::default(), &[]).and_then(|f| f.body) {
            Some(pb::client_frame::Body::MessageDelete(event)) => {
                assert_eq!(event.platform_message_id, "wa-0");
            }
            other => panic!("expected a delete, got {other:?}"),
        }
    }

    #[test]
    fn a_wrapped_reply_keeps_its_parent() {
        let message = ephemeral(wa::Message::text_with_context("sure", {
            let mut built = wa::ContextInfo::default();
            built.stanza_id = Some("wa-0".into());
            built
        }));
        let event = create(normalize(&info(), &message, None, &Names::default(), &[]));
        assert_eq!(event.reply_to_platform_message_id.as_deref(), Some("wa-0"));
    }

    fn quoting(remote: &str) -> wa::Message {
        wa::Message::text_with_context("sure", {
            let mut built = wa::ContextInfo::default();
            built.stanza_id = Some("wa-0".into());
            built.remote_jid = Some(remote.into());
            built
        })
    }

    /// "Reply privately" to a group message, a reply to a story: the quote
    /// names the chat it is from, so the core finds it there (plan 083).
    #[test]
    fn a_reply_quoting_a_group_or_a_story_names_its_chat() {
        for remote in ["120363000000000009@g.us", "status@broadcast"] {
            let event = create(normalize(
                &info(),
                &quoting(remote),
                None,
                &Names::default(),
                &[],
            ));
            assert_eq!(event.reply_to_platform_message_id.as_deref(), Some("wa-0"));
            assert_eq!(event.reply_to_chat_id.as_deref(), Some(remote));
        }
    }

    /// A person's address may be this chat under its other form: the core
    /// looks the quote up here.
    #[test]
    fn a_reply_quoting_a_person_names_no_chat() {
        let event = create(normalize(
            &info(),
            &quoting("9@lid"),
            None,
            &Names::default(),
            &[],
        ));
        assert_eq!(event.reply_to_chat_id, None);
    }

    #[test]
    fn a_wrapped_message_carries_its_timer_timestamp() {
        let event = create(normalize(
            &info(),
            &ephemeral(timed_text()),
            None,
            &Names::default(),
            &[],
        ));
        assert_eq!(
            event.disappearing,
            Some(pb::DisappearingTimer {
                seconds: 86_400,
                setting_timestamp: Some(1_700_000_000),
            })
        );
    }

    fn stored() -> Vec<pb::Attachment> {
        vec![pb::Attachment {
            media_id: "m-1".into(),
            ..Default::default()
        }]
    }

    /// `message` normalized with a stored attachment and no names.
    fn with_media(message: &wa::Message) -> pb::MessageCreateEvent {
        create(normalize(
            &info(),
            message,
            None,
            &Names::default(),
            &stored(),
        ))
    }

    fn photo(caption: Option<&str>, view_once: Option<bool>) -> wa::Message {
        {
            let mut built = wa::Message::default();
            built.image_message = MessageField::some({
                let mut built = wa::message::ImageMessage::default();
                built.caption = caption.map(str::to_owned);
                built.view_once = view_once;
                built
            });
            built
        }
    }

    #[test]
    fn a_photo_with_a_caption_is_bridged() {
        let event = with_media(&photo(Some("look"), None));
        assert_eq!(event.text.as_deref(), Some("look"));
        assert_eq!(event.attachments, stored());
    }

    #[test]
    fn a_photo_without_a_caption_is_bridged() {
        let event = with_media(&photo(None, None));
        assert_eq!(event.text, None);
        assert_eq!(event.attachments.len(), 1);
    }

    #[test]
    fn media_that_was_not_fetched_is_dropped() {
        let dropped = normalize(
            &info(),
            &photo(Some("look"), None),
            None,
            &Names::default(),
            &[],
        );
        assert!(dropped.is_none());
    }

    #[test]
    fn a_document_caption_is_read() {
        let document = {
            let mut built = wa::Message::default();
            built.document_message = MessageField::some({
                let mut built = wa::message::DocumentMessage::default();
                built.caption = Some("the report".into());
                built
            });
            built
        };
        let wrapped = {
            let mut built = wa::Message::default();
            built.document_with_caption_message = MessageField::some({
                let mut built = wa::message::FutureProofMessage::default();
                built.message = MessageField::some(document.clone());
                built
            });
            built
        };
        for message in [document, wrapped] {
            assert_eq!(with_media(&message).text.as_deref(), Some("the report"));
        }
    }

    #[test]
    fn view_once_media_is_marked() {
        let wrap =
            |field: fn(&mut wa::Message) -> &mut MessageField<wa::message::FutureProofMessage>,
             inner: wa::Message| {
                let mut message = wa::Message::default();
                *field(&mut message) = MessageField::some({
                    let mut built = wa::message::FutureProofMessage::default();
                    built.message = MessageField::some(inner);
                    built
                });
                message
            };
        let wrappers: [fn(&mut wa::Message) -> &mut MessageField<wa::message::FutureProofMessage>;
            3] = [
            |message| &mut message.view_once_message,
            |message| &mut message.view_once_message_v2,
            |message| &mut message.view_once_message_v2_extension,
        ];
        for field in wrappers {
            let event = with_media(&wrap(field, photo(Some("hi"), Some(true))));
            assert_eq!(event.text.as_deref(), Some("👁️ View once\nhi"));
        }
        let video = {
            let mut built = wa::Message::default();
            built.video_message = MessageField::some(wa::message::VideoMessage::default());
            built
        };
        let event = with_media(&wrap(wrappers[1], video));
        assert_eq!(event.text.as_deref(), Some("👁️ View once"));
        let voice = {
            let mut built = wa::Message::default();
            built.audio_message = MessageField::some({
                let mut built = wa::message::AudioMessage::default();
                built.view_once = Some(true);
                built.ptt = Some(true);
                built
            });
            built
        };
        assert_eq!(with_media(&voice).text.as_deref(), Some("👁️ View once"));
        let event = with_media(&photo(Some("hi"), None));
        assert_eq!(event.text.as_deref(), Some("hi"));
    }

    #[test]
    fn mentions_render_in_captions() {
        let names = Names {
            mentions: vec![mention("1666", Some("Bob"))],
            ..Names::default()
        };
        let event = create(normalize(
            &info(),
            &photo(Some("hey @1666"), None),
            None,
            &names,
            &stored(),
        ));
        assert_eq!(event.text.as_deref(), Some("hey @Bob"));
    }

    #[test]
    fn a_failed_download_tells_the_owner_what_where_and_why() {
        let error = media::InboundMediaError::Download(anyhow::anyhow!("media expired"));
        let detail = media_failure_detail(
            &photo(Some("look"), None),
            &info(),
            "[P] Alice (1555)",
            &error,
        );
        assert_eq!(
            detail,
            "a photo from Alice in [P] Alice (1555): download from WhatsApp: media expired"
        );
        let mut own = info();
        own.source.is_from_me = true;
        let voice = {
            let mut built = wa::Message::default();
            built.audio_message = MessageField::some(wa::message::AudioMessage::default());
            built
        };
        assert_eq!(
            media_failure_detail(&voice, &own, "1555@s.whatsapp.net", &error),
            "an audio message from you in 1555@s.whatsapp.net: download from WhatsApp: media expired"
        );
    }

    fn broadcast_info(from_me: bool, recipients: &[&str]) -> MessageInfo {
        let mut info = info();
        info.source.chat = "1700000000@broadcast".parse().unwrap();
        info.source.sender = "8888:3@lid".parse().unwrap();
        info.source.is_from_me = from_me;
        info.bcl_participants = recipients.iter().map(|jid| jid.parse().unwrap()).collect();
        info
    }

    fn chats(copies: &[MessageInfo]) -> Vec<String> {
        copies
            .iter()
            .map(|copy| copy.source.chat.to_string())
            .collect()
    }

    #[test]
    fn a_broadcast_to_the_owner_goes_to_the_senders_dm() {
        let (copies, broadcast) = broadcast_copies(&broadcast_info(false, &[]));
        assert!(broadcast);
        assert_eq!(chats(&copies), ["8888@lid"]);
        assert!(!copies[0].source.is_group);
    }

    #[test]
    fn the_owners_broadcast_goes_to_each_recipients_dm() {
        let sent = broadcast_info(true, &["111@lid", "222@s.whatsapp.net", "111:2@lid"]);
        let (copies, broadcast) = broadcast_copies(&sent);
        assert!(broadcast);
        assert_eq!(chats(&copies), ["111@lid", "222@s.whatsapp.net"]);
        assert!(copies.iter().all(|copy| copy.bcl_participants.is_empty()));
        // WhatsApp naming nobody places it nowhere.
        assert!(broadcast_copies(&broadcast_info(true, &[])).0.is_empty());
    }

    #[test]
    fn anything_else_is_itself() {
        let (copies, broadcast) = broadcast_copies(&info());
        assert!(!broadcast);
        assert_eq!(chats(&copies), ["1555@s.whatsapp.net"]);
    }
}
