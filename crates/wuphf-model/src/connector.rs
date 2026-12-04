//! Connector-facing types: advertised capabilities, registration, and the
//! frames exchanged between a connector and the core. How a connector renders
//! replicated operations (attachments-as-files, text spillover, edit/delete
//! rendering) is the connector's own configuration, not a core concern.

use crate::*;
use serde::{Deserialize, Serialize};

/// Capabilities a connector advertises at registration. A many-to-one
/// destination is only legal on a connector that supports both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorCapabilities {
    pub supports_threads: bool,
    pub supports_topic_create: bool,
    /// The connector stamps a chat's disappearing-messages timer on what it
    /// sends and reports the timers it observes; the core fills the target
    /// timer on sends only to connectors that declare it.
    #[serde(default)]
    pub supports_disappearing_timers: bool,
    /// The connector sends a whole sticker pack as the platform's
    /// installable pack (plan 090); the core sends packs only to such
    /// connectors.
    #[serde(default)]
    pub supports_sticker_packs: bool,
}

/// What a connector reports about its threads at registration (plan 099),
/// apart from the capabilities its configured entry must match: the platform
/// decides them, not the owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadFacts {
    /// The longest thread title, in UTF-16 code units; 0 means no limit.
    pub max_title: u32,
    /// The emoji this account may use as a thread's icon.
    pub icons: Vec<String>,
}

/// A connector's report that a dispatch can never succeed, so the core should
/// dead-letter it instead of redelivering on the next session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchFailed {
    pub dispatch_id: DispatchId,
    pub reason: String,
}

/// How badly a connector's own operation is affected, as the connector reports
/// it. The core turns this into the wording the owner reads, so a connector
/// never decides how its trouble is phrased.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// The platform ended the session; it cannot recover without the owner
    /// re-authenticating (a WhatsApp logout, a revoked pairing).
    LoggedOut,
    /// Credentials were rejected or expired, and the connector needs new ones.
    AuthRequired,
    /// Still running, but impaired — rate limited, temporarily banned, or
    /// otherwise degraded.
    Degraded,
    /// Back to normal after one of the above.
    Recovered,
    /// Not about the connector's health: a message went to a chat whose
    /// disappearing-messages timer the connector could not learn, so it was
    /// sent without one and will not disappear.
    DisappearingTimerUnknown,
    /// Not about the connector's health: an inbound message's media could not be
    /// downloaded, so the message was not bridged.
    MediaUnavailable,
    /// Not about the connector's health: the connector is waiting to be linked
    /// to its account again (a new WhatsApp pairing after a logout). The detail
    /// says how; the notice may carry the QR code to scan.
    LinkRequired,
}

impl NoticeKind {
    /// One line describing the state, used to compose the owner's message.
    pub fn summary(self) -> &'static str {
        match self {
            NoticeKind::LoggedOut => {
                "logged out and is no longer bridging; re-pair it to restore the link"
            }
            NoticeKind::AuthRequired => "needs new credentials before it can bridge again",
            NoticeKind::Degraded => "is degraded and may be dropping or delaying messages",
            NoticeKind::Recovered => "is working again",
            NoticeKind::DisappearingTimerUnknown => {
                "sent a message to a chat whose disappearing-messages timer it could not learn, so that message will not disappear"
            }
            NoticeKind::MediaUnavailable => {
                "could not download the media of an incoming message, so that message was not bridged"
            }
            NoticeKind::LinkRequired => "is waiting to be linked to its account again",
        }
    }

    /// Whether the kind reports the connector's health. The core keeps one
    /// health state per connector and drops a repeat of it; a kind that is not
    /// about health bypasses that state.
    pub fn is_health(self) -> bool {
        !matches!(
            self,
            NoticeKind::DisappearingTimerUnknown
                | NoticeKind::MediaUnavailable
                | NoticeKind::LinkRequired
        )
    }
}

/// Ordered inbound work from one connector: a normalized event, an identity
/// migration, a health notice or a chat update. All travel one per-connector
/// path so the connector's frame order is preserved end to end. A migration
/// that precedes a message is applied before that message is ingested, so the
/// message cannot mint a fresh endpoint under an address the migration was
/// meant to rebind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InboundWork {
    /// Boxed: an event is far larger than the other kinds of work, which
    /// travel the same channels.
    Event(Box<Event>),
    /// The platform reported that a chat address changed (e.g. WhatsApp
    /// phone-to-LID). Both addresses remain resolvable; the new one becomes
    /// canonical for outbound sends.
    Migration {
        connector_id: ConnectorId,
        old: ChatAddress,
        new: ChatAddress,
    },
    /// The connector reported on its own health (e.g. its session was ended by
    /// the platform), for the core to relay to the owner through the other
    /// connectors. It shares the queue so a notice lands in the order the
    /// connector raised it, after whatever it had already reported.
    Notice {
        connector_id: ConnectorId,
        kind: NoticeKind,
        detail: String,
        /// Media in the core's store shown with the notice (a QR code to scan).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        media_ids: Vec<MediaId>,
    },
    /// The platform reported chat properties (a timer setting, a group
    /// notification, a history sync); batched. `snapshot` updates describe
    /// current state (a history sync, a first sighting), not live changes: the
    /// core stores them without notes.
    ChatUpdate {
        connector_id: ConnectorId,
        updates: Vec<ChatUpdate>,
        snapshot: bool,
    },
    /// The chats the connector's account can see (plan 088): a page of a full
    /// list (`page`), or chats added since (`page` absent).
    ChatList {
        connector_id: ConnectorId,
        chats: Vec<ListedChat>,
        page: Option<ChatListPage>,
    },
    /// An incoming call (plan 094), posted in the connector's Calls chat.
    Call {
        connector_id: ConnectorId,
        call: CallReport,
    },
    /// The names the connector gave for chats the core asked about (plan
    /// 099, the answer to a `DescribeChats`), by chat id.
    ChatNames {
        connector_id: ConnectorId,
        request_id: String,
        names: Vec<(String, ChatName)>,
    },
}

impl InboundWork {
    /// The connector this work arrived from, keying its ordered worker queue.
    pub fn connector_id(&self) -> &ConnectorId {
        match self {
            InboundWork::Event(event) => &event.source.connector_id,
            InboundWork::Migration { connector_id, .. } => connector_id,
            InboundWork::Notice { connector_id, .. } => connector_id,
            InboundWork::ChatUpdate { connector_id, .. } => connector_id,
            InboundWork::ChatList { connector_id, .. } => connector_id,
            InboundWork::Call { connector_id, .. } => connector_id,
            InboundWork::ChatNames { connector_id, .. } => connector_id,
        }
    }

    /// Stamp the connector the session belongs to. The session, not the wire,
    /// is the authority on which connector spoke, so a connector cannot present
    /// itself as another.
    pub fn set_connector(&mut self, id: ConnectorId) {
        match self {
            InboundWork::Event(event) => event.source.connector_id = id,
            InboundWork::Migration { connector_id, .. }
            | InboundWork::Notice { connector_id, .. }
            | InboundWork::ChatUpdate { connector_id, .. }
            | InboundWork::ChatList { connector_id, .. }
            | InboundWork::Call { connector_id, .. }
            | InboundWork::ChatNames { connector_id, .. } => *connector_id = id,
        }
    }
}

/// A connector declared in core configuration. Endpoints are no longer
/// pre-assigned; ownership is derived from the rules that reference the
/// connector, and the connector advertises its capabilities at registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connector {
    pub id: ConnectorId,
    pub platform: Platform,
    #[serde(default)]
    pub capabilities: ConnectorCapabilities,
}

/// A frame a connector sends up to the core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectorInput {
    /// An event, identity migration or health notice, applied in connector
    /// order.
    Work(Box<InboundWork>),
    Acknowledgement(DispatchAck),
    DispatchFailed(DispatchFailed),
}

impl ConnectorInput {
    /// A normalized event, the most common frame a connector sends.
    pub fn event(event: Event) -> Self {
        Self::Work(Box::new(InboundWork::Event(Box::new(event))))
    }
}

/// A frame the core sends down to a connector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectorOutput {
    /// A dispatch to execute, then acknowledge.
    Dispatch(Box<Dispatch>),
    /// The core refused the connector's last input (e.g. unknown registration).
    Rejected { reason: String },
}
