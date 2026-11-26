//! Per-chat settings (plan 087): `[chats.<name>]` blocks, each naming a chat
//! (or a connector) and the settings it changes there. Absent settings take
//! the next block down, then the global value; the core resolves which block
//! applies (`wuphf_core::chat_settings`).

use serde::{Deserialize, Serialize};

use crate::{ChatRef, ChatStateDirection, ChatStatePolicy, ConnectorId};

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
    fn every_field_is_listed() {
        assert_eq!(
            ChatSettings::FIELDS,
            [
                "pin",
                "mute",
                "archive",
                "receive_only",
                "stories",
                "keep_mirror_deletes"
            ]
        );
    }
}
