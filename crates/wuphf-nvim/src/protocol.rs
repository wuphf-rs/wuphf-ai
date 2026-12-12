//! What crosses the stdio channel: the calls Lua makes, their parameters, and
//! the shapes of chats, messages and events Lua receives. Optional fields are
//! left out when absent, never sent as nil (Lua reads a msgpack nil as the
//! truthy `vim.NIL`).

use serde::{Deserialize, Serialize};
use wuphf_observer_client::pb;

/// Bumped only on a breaking change to the calls or shapes below; the plugin
/// refuses a sidecar of a different protocol.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hello {
    pub protocol: u32,
    pub version: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Chat {
    pub connector_id: String,
    pub platform: &'static str,
    pub chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub last_message_ts: i64,
    pub last_message_preview: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Attachment {
    pub media_id: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub animated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Message {
    pub connector_id: String,
    pub platform: &'static str,
    pub chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    pub platform_message_id: String,
    pub sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub attachments: Vec<Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// `incoming` or `outgoing`.
    pub direction: &'static str,
    pub timestamp_ms: i64,
    pub deleted: bool,
    pub edited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_by: Option<String>,
}

/// `get_messages` parameters.
#[derive(Debug, Clone, Deserialize)]
pub struct GetMessages {
    pub connector_id: String,
    pub chat_id: String,
    #[serde(default)]
    pub before_ms: Option<i64>,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    50
}

/// `send` parameters: files are uploaded first, then the message is sent with
/// their media ids. `client_ref` names the send in its `progress` events.
#[derive(Debug, Clone, Deserialize)]
pub struct Send {
    pub connector_id: String,
    pub chat_id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub client_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Sent {
    /// Empty when the connector's acknowledgement was late.
    pub platform_message_id: String,
    pub media_ids: Vec<String>,
}

/// `download` parameters: `size` (when Lua knows it) becomes the progress
/// total.
#[derive(Debug, Clone, Deserialize)]
pub struct Download {
    pub media_id: String,
    pub path: String,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub client_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Downloaded {
    pub path: String,
    pub bytes: u64,
}

/// Connection to the core, as the live subscription sees it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Connection {
    /// `connecting`, `connected` or `disconnected`.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// While disconnected: milliseconds until the next attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_in_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Progress {
    pub client_ref: String,
    /// Which file of a send (0-based); absent for downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<usize>,
    pub done: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

/// `value` as a msgpack value with structs as maps keyed by field name (rmpv's
/// own serializer writes structs as positional arrays, which Lua cannot read
/// by name).
pub fn to_value(value: &impl Serialize) -> rmpv::Value {
    json_to_msgpack(serde_json::to_value(value).expect("protocol shapes serialize"))
}

fn json_to_msgpack(value: serde_json::Value) -> rmpv::Value {
    use serde_json::Value as Json;
    match value {
        Json::Null => rmpv::Value::Nil,
        Json::Bool(b) => b.into(),
        Json::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.into()
            } else if let Some(i) = n.as_i64() {
                i.into()
            } else {
                n.as_f64().unwrap_or_default().into()
            }
        }
        Json::String(s) => s.into(),
        Json::Array(items) => rmpv::Value::Array(items.into_iter().map(json_to_msgpack).collect()),
        Json::Object(fields) => rmpv::Value::Map(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), json_to_msgpack(value)))
                .collect(),
        ),
    }
}

pub fn platform_name(platform: i32) -> &'static str {
    match pb::Platform::try_from(platform).unwrap_or(pb::Platform::Unspecified) {
        pb::Platform::Unspecified => "unknown",
        pb::Platform::Whatsapp => "whatsapp",
        pb::Platform::Telegram => "telegram",
        pb::Platform::Discord => "discord",
        pb::Platform::Signal => "signal",
        pb::Platform::Slack => "slack",
        pb::Platform::Matrix => "matrix",
        pb::Platform::Instagram => "instagram",
        pb::Platform::X => "x",
    }
}

fn kind_name(kind: i32) -> &'static str {
    use pb::attachment::Kind;
    match Kind::try_from(kind).unwrap_or(Kind::Unspecified) {
        Kind::Unspecified | Kind::File => "file",
        Kind::Image => "image",
        Kind::Video => "video",
        Kind::Audio => "audio",
        Kind::Sticker => "sticker",
    }
}

impl From<pb::ObservedChat> for Chat {
    fn from(chat: pb::ObservedChat) -> Self {
        Self {
            platform: platform_name(chat.platform),
            connector_id: chat.connector_id,
            chat_id: chat.chat_id,
            title: chat.title.filter(|title| !title.is_empty()),
            last_message_ts: chat.last_message_ts,
            last_message_preview: chat.last_message_preview,
        }
    }
}

impl From<pb::Attachment> for Attachment {
    fn from(attachment: pb::Attachment) -> Self {
        Self {
            kind: kind_name(attachment.kind),
            media_id: attachment.media_id,
            file_name: attachment.file_name,
            mime_type: attachment.mime_type,
            size_bytes: attachment.size_bytes,
            animated: attachment.animated,
        }
    }
}

impl From<pb::ObservedMessage> for Message {
    fn from(message: pb::ObservedMessage) -> Self {
        let direction = match pb::ObservedDirection::try_from(message.direction) {
            Ok(pb::ObservedDirection::Outgoing) => "outgoing",
            _ => "incoming",
        };
        Self {
            platform: platform_name(message.platform),
            connector_id: message.connector_id,
            chat_id: message.chat_id,
            thread_id: message.thread_id,
            platform_message_id: message.platform_message_id,
            sender: message.sender,
            sender_name: message.sender_name.filter(|name| !name.is_empty()),
            participant: message.participant,
            text: message.text,
            attachments: message.attachments.into_iter().map(Into::into).collect(),
            reply_to: message.reply_to_platform_message_id,
            direction,
            timestamp_ms: message.timestamp_ms,
            deleted: message.deleted,
            edited: message.edited,
            sent_by: message.sent_by,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_fields_are_left_out_not_sent_as_nil() {
        let message: Message = pb::ObservedMessage {
            connector_id: "wa".into(),
            platform: pb::Platform::Whatsapp.into(),
            chat_id: "c".into(),
            platform_message_id: "m".into(),
            direction: pb::ObservedDirection::Outgoing.into(),
            ..Default::default()
        }
        .into();
        let value = to_value(&message);
        let keys: Vec<_> = value
            .as_map()
            .unwrap()
            .iter()
            .map(|(key, _)| key.as_str().unwrap().to_owned())
            .collect();
        assert!(!keys.contains(&"text".to_owned()));
        assert!(!keys.contains(&"thread_id".to_owned()));
        assert!(!value.as_map().unwrap().iter().any(|(_, v)| v.is_nil()));
        assert_eq!(message.platform, "whatsapp");
        assert_eq!(message.direction, "outgoing");
    }

    #[test]
    fn send_parameters_default_what_lua_leaves_out() {
        let value = rmpv::Value::Map(vec![
            ("connector_id".into(), "wa".into()),
            ("chat_id".into(), "c".into()),
        ]);
        let send: Send = rmpv::ext::from_value(value).unwrap();
        assert!(send.text.is_empty() && send.files.is_empty() && send.reply_to.is_none());
    }
}
