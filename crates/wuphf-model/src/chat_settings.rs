//! Per-chat settings (plan 087): `[chats.<name>]` blocks, each naming a chat
//! (or a connector) and the settings it changes there. Absent settings take
//! the next block down, then the global value; the core resolves which block
//! applies (`wuphf_core::chat_settings`).

use serde::{Deserialize, Serialize};

use crate::{
    Attachment, AttachmentKind, ChatRef, ChatStateDirection, ChatStatePolicy, ChatTarget,
    ConnectorId,
};

/// What a block applies to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatSelector {
    /// A chat in any of its address forms: a source chat, a mirror topic, or a
    /// community (covering its member chats).
    Chat(ChatRef),
    /// Every chat of a connector.
    Connector(ConnectorId),
}

/// The fields a block may set, each optional. Declared once here, so that
/// merging and clash checks cover a new setting as soon as it is added.
macro_rules! chat_settings {
    ($( $(#[$doc:meta])* $field:ident: $ty:ty ),* $(,)?) => {
        /// One block's settings, or the merged settings of a chat: each
        /// `None` takes the next block down, then the global value.
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[cfg_attr(feature = "describe", derive(botconf::Describe))]
        pub struct ChatSettings {
            $(
                $(#[$doc])*
                #[serde(default, skip_serializing_if = "Option::is_none")]
                pub $field: Option<$ty>,
            )*
        }

        impl ChatSettings {
            /// Every setting's name, as the config file spells it.
            pub const FIELDS: &'static [&'static str] = &[$(stringify!($field)),*];

            /// The names of the settings this one sets.
            pub fn set_fields(&self) -> Vec<&'static str> {
                let mut set = Vec::new();
                $(
                    if self.$field.is_some() {
                        set.push(stringify!($field));
                    }
                )*
                set
            }

            /// Take each setting this one leaves unset from `other`, except
            /// those named in `skip`.
            pub fn fill_from(&mut self, other: &Self, skip: &[&str]) {
                $(
                    if self.$field.is_none() && !skip.contains(&stringify!($field)) {
                        self.$field = other.$field.clone();
                    }
                )*
            }
        }
    };
}

chat_settings! {
    /// Which way pinning crosses between the chat and its mirror topic.
    pin: ChatStateDirection,
    /// Which way muting crosses.
    mute: ChatStateDirection,
    /// Which way archiving (closing the topic) crosses.
    archive: ChatStateDirection,
    /// Nothing typed in the mirror is sent into the chat.
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    receive_only: bool,
    /// Whether the stories of the person whose direct chat this is are
    /// mirrored.
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    stories: bool,
    /// Deleting a mirror copy leaves the message on the source.
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    keep_mirror_deletes: bool,
    /// The media sent as files (documents), so the platform does not
    /// recompress them, in the copies of this chat's messages and in what
    /// you send into it. `[]` sends none as files, whatever the connector's
    /// `attachments_as_files` says.
    files: Vec<MediaKind>,
    /// Longer text is sent as a file; 0 means no limit. Counted in
    /// characters.
    max_message_length: u32,
    /// How an edit reaches a copy: `in_place` revises it, `repost` replies
    /// to it with the new text (Telegram).
    edit_mode: EditMode,
    /// How a delete reaches a copy: `revoke` deletes it, `tombstone` replies
    /// to it with a notice (Telegram).
    delete_mode: DeleteMode,
    /// The kinds of message from the chat that are not mirrored (dropped,
    /// not stored). A message is skipped when every part of it is a skipped
    /// kind: a photo with a caption is a photo.
    skip: Vec<MessageKind>,
    /// In a group, mirror only the messages of these people (their direct
    /// chats, in any address form). Your own messages always go.
    #[cfg_attr(feature = "describe", botconf(domain = "wuphf.chat"))]
    senders_only: Vec<ChatTarget>,
    /// In a group, never mirror the messages of these people.
    #[cfg_attr(feature = "describe", botconf(domain = "wuphf.chat"))]
    senders_except: Vec<ChatTarget>,
    /// Which way edits cross between the chat and its mirror.
    edits: ChatStateDirection,
    /// Which way deletes cross.
    deletes: ChatStateDirection,
    /// Which way reactions cross.
    reactions: ChatStateDirection,
    /// Which way delivery and read receipts (👍 / 👀) cross.
    receipts: ChatStateDirection,
    /// Before a message you send from the mirror goes out, show "typing…"
    /// (or "recording…" for a voice message) in the chat for a moment, as a
    /// person would. Needs the connector online: see `active_minutes`.
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    typing: bool,
    /// The shortest typing time, in milliseconds (default 1000).
    typing_min_ms: u32,
    /// The longest typing time, in milliseconds (default 3000, at most
    /// 10000): each send types for a random time in between.
    typing_max_ms: u32,
    /// While you are active in the chat (see `active_minutes`), show the
    /// contact's or members' "typing…" in its mirror topic. WhatsApp tells
    /// the bridge only while it is online.
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    show_typing: bool,
    /// How long the connector stays online after you send into the chat
    /// from the mirror, in minutes (default 5). Online, WhatsApp holds back
    /// your phone's notifications; offline, it shows no typing.
    active_minutes: u32,
    /// When the chat is marked read on WhatsApp: `on_send`, as you send into
    /// it from the mirror; `button`, by the "Mark read" button on the newest
    /// copy in its topic. With read receipts off in WhatsApp, only your
    /// phone sees it read.
    mark_read: Vec<MarkReadTrigger>,
    /// Where a person's new bio is posted (plan 092): `off`, nowhere;
    /// `topics` (default), in the chat's existing topic; `mirror`, also in a
    /// new topic for a chat the routing rules mirror but that has none yet.
    bio_updates: ProfileUpdates,
    /// Where a new chat picture is posted, as `bio_updates`.
    picture_updates: ProfileUpdates,
    /// Days the chat's media is kept before its bytes are purged (plan 096),
    /// instead of `media_retention.max_age_days`. 0 means no age limit here;
    /// the total size cap still applies.
    media_max_age_days: u32,
    /// The chat's media is never purged, neither by age nor by the total
    /// size cap (plan 096).
    #[serde(deserialize_with = "switch")]
    #[cfg_attr(feature = "describe", botconf(kind = botconf::describe::ValueKind::Bool))]
    keep_media: bool,
    /// The name of the chat's mirror topics (plan 099), a template like
    /// those in `[topics.names]`, instead of its kind's. Text without
    /// placeholders pins a fixed name.
    topic_name: String,
    /// The icon of the chat's mirror topics (plan 099), one emoji from the
    /// topic connector's icon set, instead of its kind's; empty for none.
    topic_icon: String,
}

/// Where a profile change (a bio, a picture) is posted (plan 092).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum ProfileUpdates {
    /// Not posted.
    Off,
    /// Posted in the chat's existing mirror topic only.
    #[default]
    Topics,
    /// Also opens a topic for a chat the routing rules mirror.
    Mirror,
}

/// What marks a chat read (plan 087 phase 4b).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum MarkReadTrigger {
    OnSend,
    Button,
}

/// The default typing range and online window (plan 087 phase 4).
pub const TYPING_MIN_MS: u32 = 1_000;
pub const TYPING_MAX_MS: u32 = 3_000;
/// The longest a send waits typing: the chat's sends queue behind it.
pub const TYPING_CAP_MS: u32 = 10_000;
pub const ACTIVE_MINUTES: u32 = 5;

/// How a connector shows presence around one send into a source chat
/// (plan 087 phase 4).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceHint {
    /// Show "typing…" (or "recording…") this long before sending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing_ms: Option<u32>,
    /// The message is a voice message: "recording…" rather than "typing…".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recording: bool,
    /// Stay online this long after the send (the account goes offline when
    /// no send has extended it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_ms: Option<u32>,
    /// Report the chat's typing (theirs) this long after the send, for the
    /// core to show in the mirror.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_ms: Option<u32>,
}

impl ChatSettings {
    /// The presence around a send with these settings, `None` when both
    /// `typing` and `show_typing` are off. `seed` picks the typing time
    /// within the range (the dispatch's random id, so the core needs no clock
    /// or random source). Both keep the connector online for the window.
    pub fn presence(&self, seed: u128, recording: bool) -> Option<PresenceHint> {
        let typing = self.typing == Some(true);
        let watch = self.show_typing == Some(true);
        if !typing && !watch {
            return None;
        }
        let window = self
            .active_minutes
            .unwrap_or(ACTIVE_MINUTES)
            .max(1)
            .saturating_mul(60_000);
        Some(PresenceHint {
            typing_ms: typing.then(|| self.typing_time(seed)),
            recording: typing && recording,
            active_ms: Some(window),
            watch_ms: watch.then_some(window),
        })
    }

    /// A typing time in the chat's range, picked by `seed`.
    fn typing_time(&self, seed: u128) -> u32 {
        let low = self
            .typing_min_ms
            .unwrap_or(TYPING_MIN_MS)
            .min(TYPING_CAP_MS);
        let high = self
            .typing_max_ms
            .unwrap_or(TYPING_MAX_MS)
            .min(TYPING_CAP_MS);
        let (low, high) = (low.min(high), low.max(high));
        let span = u128::from(high - low) + 1;
        low + u32::try_from(seed % span).unwrap_or(0)
    }
}

/// A kind of message, for `skip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Text only.
    Text,
    Image,
    Video,
    /// An animated video.
    Gif,
    Audio,
    File,
    Sticker,
    AnimatedSticker,
}

impl MessageKind {
    /// The kinds a message is made of: each attachment's, or text when it
    /// has none.
    pub fn of(attachments: &[Attachment]) -> Vec<Self> {
        if attachments.is_empty() {
            return vec![Self::Text];
        }
        attachments
            .iter()
            .map(|attachment| match (&attachment.kind, attachment.animated) {
                (AttachmentKind::Image, _) => Self::Image,
                (AttachmentKind::Video, true) => Self::Gif,
                (AttachmentKind::Video, false) => Self::Video,
                (AttachmentKind::Audio, _) => Self::Audio,
                (AttachmentKind::File, _) => Self::File,
                (AttachmentKind::Sticker, true) => Self::AnimatedSticker,
                (AttachmentKind::Sticker, false) => Self::Sticker,
            })
            .collect()
    }
}

/// A kind of media that can be sent as a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Video,
    /// An animated video (a GIF).
    Gif,
    Audio,
}

/// How an edit reaches a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum EditMode {
    InPlace,
    Repost,
}

/// How a delete reaches a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "describe", derive(botconf::Describe))]
#[serde(rename_all = "snake_case")]
pub enum DeleteMode {
    Revoke,
    Tombstone,
}

/// How a target renders one dispatch, over its connector's own `[rendering]`
/// (plan 087): each field set replaces the connector's value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rendering {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<MediaKind>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_message_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_mode: Option<EditMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_mode: Option<DeleteMode>,
    /// The copy carries a "Mark read" button (plan 087 phase 4b): it is the
    /// newest incoming copy in its topic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_button: bool,
}

impl Rendering {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// An on/off setting, as the config file writes it (`true`) or as a settings
/// panel stores the switch it offers (`"true"`).
fn switch<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Switch {
        Bool(bool),
        Text(String),
    }
    match Option::<Switch>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Switch::Bool(on)) => Ok(Some(on)),
        Some(Switch::Text(text)) => match text.as_str() {
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            other => Err(serde::de::Error::custom(format!(
                "expected true or false, found {other:?}"
            ))),
        },
    }
}

impl ChatSettings {
    /// The chat-state directions: these settings over `global`.
    pub fn chat_state(&self, global: ChatStatePolicy) -> ChatStatePolicy {
        ChatStatePolicy {
            pin: self.pin.unwrap_or(global.pin),
            mute: self.mute.unwrap_or(global.mute),
            archive: self.archive.unwrap_or(global.archive),
        }
    }

    /// The rendering settings, for a dispatch's hint.
    pub fn rendering(&self) -> Rendering {
        Rendering {
            files: self.files.clone(),
            max_message_length: self.max_message_length,
            edit_mode: self.edit_mode,
            delete_mode: self.delete_mode,
            read_button: false,
        }
    }
}

/// One `[chats.<name>]` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSettingsBlock {
    /// The block's name (the key after `chats.`), for messages.
    pub name: String,
    pub selector: ChatSelector,
    pub settings: ChatSettings,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_fill_only_their_unset_fields() {
        let mut chat = ChatSettings {
            mute: Some(ChatStateDirection::Off),
            ..ChatSettings::default()
        };
        let connector = ChatSettings {
            mute: Some(ChatStateDirection::Both),
            pin: Some(ChatStateDirection::ToMirror),
            receive_only: Some(true),
            ..ChatSettings::default()
        };
        chat.fill_from(&connector, &["receive_only"]);
        assert_eq!(chat.mute, Some(ChatStateDirection::Off));
        assert_eq!(chat.pin, Some(ChatStateDirection::ToMirror));
        assert_eq!(chat.receive_only, None);
        assert_eq!(chat.set_fields(), ["pin", "mute"]);
    }

    #[test]
    fn chat_state_falls_back_to_the_global_policy() {
        let settings = ChatSettings {
            archive: Some(ChatStateDirection::ToSource),
            ..ChatSettings::default()
        };
        let policy = settings.chat_state(ChatStatePolicy {
            pin: ChatStateDirection::Off,
            ..ChatStatePolicy::default()
        });
        assert_eq!(policy.archive, ChatStateDirection::ToSource);
        assert_eq!(policy.pin, ChatStateDirection::Off);
        assert_eq!(policy.mute, ChatStateDirection::Both);
    }

    #[test]
    fn a_switch_is_a_boolean_or_its_text() {
        let settings: ChatSettings =
            serde_json::from_str(r#"{"receive_only": true, "stories": "false"}"#).unwrap();
        assert_eq!(settings.receive_only, Some(true));
        assert_eq!(settings.stories, Some(false));
        assert_eq!(settings.keep_mirror_deletes, None);
        assert!(serde_json::from_str::<ChatSettings>(r#"{"stories": "maybe"}"#).is_err());
        // Written back as booleans.
        assert_eq!(
            serde_json::to_string(&settings).unwrap(),
            r#"{"receive_only":true,"stories":false}"#
        );
    }

    #[test]
    fn a_message_is_its_attachments_kinds_or_text() {
        let attachment = |kind, animated| Attachment {
            emojis: Vec::new(),
            media_id: crate::MediaId::new(),
            kind,
            file_name: None,
            mime_type: None,
            size_bytes: None,
            animated,
        };
        assert_eq!(MessageKind::of(&[]), [MessageKind::Text]);
        assert_eq!(
            MessageKind::of(&[
                attachment(AttachmentKind::Image, false),
                attachment(AttachmentKind::Video, true),
                attachment(AttachmentKind::Sticker, true),
                attachment(AttachmentKind::Sticker, false),
            ]),
            [
                MessageKind::Image,
                MessageKind::Gif,
                MessageKind::AnimatedSticker,
                MessageKind::Sticker
            ]
        );
    }

    #[test]
    fn typing_picks_a_time_in_its_range_and_keeps_a_window() {
        assert_eq!(ChatSettings::default().presence(7, false), None);
        let on = ChatSettings {
            typing: Some(true),
            ..ChatSettings::default()
        };
        for seed in [0_u128, 1, 1_999, 2_000, u128::MAX] {
            let hint = on.presence(seed, false).unwrap();
            let typing = hint.typing_ms.unwrap();
            assert!(
                (TYPING_MIN_MS..=TYPING_MAX_MS).contains(&typing),
                "{typing}"
            );
            assert_eq!(hint.active_ms, Some(ACTIVE_MINUTES * 60_000));
        }
        // A reversed range is taken either way round; the cap holds.
        let reversed = ChatSettings {
            typing: Some(true),
            typing_min_ms: Some(60_000),
            typing_max_ms: Some(500),
            active_minutes: Some(0),
            ..ChatSettings::default()
        };
        let hint = reversed.presence(3, true).unwrap();
        assert!((500..=TYPING_CAP_MS).contains(&hint.typing_ms.unwrap()));
        assert!(hint.recording);
        assert_eq!(hint.active_ms, Some(60_000));
    }

    #[test]
    fn show_typing_alone_watches_for_the_window_without_typing() {
        let watch = ChatSettings {
            show_typing: Some(true),
            active_minutes: Some(2),
            ..ChatSettings::default()
        };
        let hint = watch.presence(7, true).unwrap();
        assert_eq!(hint.typing_ms, None);
        assert!(!hint.recording);
        assert_eq!(hint.active_ms, Some(120_000));
        assert_eq!(hint.watch_ms, Some(120_000));
        let both = ChatSettings {
            typing: Some(true),
            ..watch
        };
        assert!(both.presence(7, false).unwrap().typing_ms.is_some());
    }

    #[test]
    fn every_field_is_listed() {
        assert_eq!(
            ChatSettings::FIELDS,
            [
                "pin",
                "mute",
                "archive",
                "receive_only",
                "stories",
                "keep_mirror_deletes",
                "files",
                "max_message_length",
                "edit_mode",
                "delete_mode",
                "skip",
                "senders_only",
                "senders_except",
                "edits",
                "deletes",
                "reactions",
                "receipts",
                "typing",
                "typing_min_ms",
                "typing_max_ms",
                "show_typing",
                "active_minutes",
                "mark_read",
                "bio_updates",
                "picture_updates",
                "media_max_age_days",
                "keep_media",
                "topic_name",
                "topic_icon",
            ]
        );
    }
}
