//! Incoming calls (plan 094): what a connector reports, and the state the core
//! keeps on the note it posts in the connector's Calls chat.

use serde::{Deserialize, Serialize};

/// The core-owned chat a connector's calls are posted in. No platform names a
/// chat this way (WhatsApp ids carry an `@`, Telegram's a `telegram:` prefix),
/// so it cannot collide with a real chat.
pub const CALLS_CHAT_ID: &str = "calls";

/// The title of the Calls chat, and so of its mirror topic.
pub const CALLS_TITLE: &str = "📞 Calls";

/// Whether `chat_id` is a chat the core owns rather than one on the platform.
/// Nothing is ever sent into one, and no connector is asked about it.
pub fn is_core_chat(chat_id: &str) -> bool {
    chat_id == CALLS_CHAT_ID
}

/// Where an incoming call is, as its connector saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPhase {
    /// An offer is ringing.
    Ringing,
    /// The call was terminated: hung up, or rang out.
    Ended,
    /// A call that never rang here (replayed from the offline queue).
    Missed,
    AnsweredElsewhere,
    DeclinedElsewhere,
}

/// One call event from a connector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallReport {
    /// The same for every phase of one call.
    pub call_id: String,
    /// The caller's canonical direct chat id.
    pub caller_id: String,
    pub caller_name: Option<String>,
    /// E.164 digits, for a link when the caller has no topic.
    pub caller_phone: Option<String>,
    /// A group call's group.
    pub group_chat_id: Option<String>,
    pub video: bool,
    pub phase: CallPhase,
    pub timestamp_ms: i64,
}

/// How a call settled. The first outcome reported wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Missed,
    AnsweredElsewhere,
    DeclinedElsewhere,
}

/// The call a note in the Calls chat is about, kept on its [`crate::Message`]
/// so a later phase can re-render it without the connector repeating itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallNote {
    pub caller_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
    /// `None` while it rings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CallOutcome>,
}

impl CallNote {
    /// The note a report starts, settled already when `outcome` is given.
    pub fn from_report(report: &CallReport, outcome: Option<CallOutcome>) -> Self {
        Self {
            caller_id: report.caller_id.clone(),
            caller_name: report.caller_name.clone(),
            caller_phone: report.caller_phone.clone(),
            group_chat_id: report.group_chat_id.clone(),
            video: report.video,
            outcome,
        }
    }
}
