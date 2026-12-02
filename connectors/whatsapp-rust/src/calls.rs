//! Incoming calls (plan 094), reported to the core as `CallEvent`s. The
//! connector only names what WhatsApp said happened to a call; the core keeps
//! the call's state and decides what the owner reads (a ring that ends without
//! an outcome is a missed call).

use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::warn;
use whatsapp_rust::client::Client;
use whatsapp_rust::types::call::{CallAction, ElsewhereOutcome, MissedReason};
use whatsapp_rust::types::events::Event;
use whatsapp_rust::{Jid, Server};
use wuphf_proto::connector as pb;

use crate::identity::Identity;
use crate::names::ChatTitles;
use crate::normalize::frame;
use crate::probe::own_users;

/// One phase of a call, as WhatsApp reported it.
#[derive(Debug, PartialEq)]
pub struct Sighting {
    pub call_id: String,
    pub caller: Jid,
    /// The caller's phone JID, when the offer carried it.
    pub caller_pn: Option<Jid>,
    pub group: Option<Jid>,
    pub video: bool,
    pub phase: pb::CallPhase,
    pub timestamp_ms: i64,
}

/// The call phase `event` reports, if it is one the core shows: a ring, its
/// end, or how another of this account's devices settled it. Call setup and
/// media signaling (accept, transport, rekey...) are not.
pub fn sighting(event: &Event) -> Option<Sighting> {
    match event {
        Event::IncomingCall(call) => {
            let timestamp_ms = call.timestamp.map_or(0, |at| at.as_millis());
            let (call_id, caller, caller_pn, group, video, phase) = match &call.action {
                CallAction::Offer {
                    call_id,
                    call_creator,
                    caller_pn,
                    is_video,
                    group_jid,
                    ..
                } => (
                    call_id,
                    call_creator,
                    caller_pn.clone(),
                    group_jid.clone(),
                    *is_video,
                    pb::CallPhase::Ringing,
                ),
                CallAction::OfferNotice {
                    call_id,
                    call_creator,
                    is_video,
                    is_group,
                } => (
                    call_id,
                    call_creator,
                    None,
                    (*is_group && call.from.server == Server::Group).then(|| call.from.clone()),
                    *is_video,
                    pb::CallPhase::Ringing,
                ),
                CallAction::Terminate {
                    call_id,
                    call_creator,
                    reason,
                    ..
                } => (
                    call_id,
                    call_creator,
                    None,
                    None,
                    false,
                    terminated(reason.as_deref()),
                ),
                _ => return None,
            };
            Some(Sighting {
                call_id: call_id.clone(),
                caller: caller.to_non_ad(),
                caller_pn,
                group,
                video,
                phase,
                timestamp_ms,
            })
        }
        Event::MissedCall(missed) => {
            let phase = match missed.reason {
                MissedReason::Offline => pb::CallPhase::Missed,
                MissedReason::Remote => pb::CallPhase::Ended,
                _ => return None,
            };
            Some(Sighting {
                call_id: missed.call_id.clone(),
                caller: missed.from.to_non_ad(),
                caller_pn: None,
                group: None,
                video: false,
                phase,
                timestamp_ms: missed.timestamp.as_millis(),
            })
        }
        Event::CallEndedElsewhere(ended) => {
            let phase = match ended.outcome {
                ElsewhereOutcome::Accepted => pb::CallPhase::AnsweredElsewhere,
                ElsewhereOutcome::Rejected => pb::CallPhase::DeclinedElsewhere,
                _ => return None,
            };
            Some(Sighting {
                call_id: ended.call_id.clone(),
                caller: ended.from.to_non_ad(),
                caller_pn: None,
                group: None,
                video: false,
                phase,
                timestamp_ms: ended.timestamp.as_millis(),
            })
        }
        _ => None,
    }
}

/// A terminate's phase by its reason, as WhatsApp Web reads it:
/// `accepted_elsewhere` / `rejected_elsewhere` are another of our devices
/// answering or declining; anything else (a timeout, the caller hanging up) is
/// an end without an outcome.
fn terminated(reason: Option<&str>) -> pb::CallPhase {
    match reason {
        Some("accepted_elsewhere") => pb::CallPhase::AnsweredElsewhere,
        Some("rejected_elsewhere") => pb::CallPhase::DeclinedElsewhere,
        _ => pb::CallPhase::Ended,
    }
}

/// Reports incoming calls on the connector's input channel.
#[derive(Clone)]
pub struct Calls {
    inputs: mpsc::Sender<pb::ClientFrame>,
    titles: Arc<ChatTitles>,
    identity: Arc<Identity>,
}

impl Calls {
    pub fn new(
        inputs: mpsc::Sender<pb::ClientFrame>,
        titles: Arc<ChatTitles>,
        identity: Arc<Identity>,
    ) -> Self {
        Self {
            inputs,
            titles,
            identity,
        }
    }

    /// An event handler, so awaiting the input channel is safe here.
    pub async fn handle(&self, event: Arc<Event>, client: &Client) {
        let Some(sighting) = sighting(&event) else {
            return;
        };
        // A call this account placed (from another of its devices) is not
        // an incoming one.
        if own_users(client)
            .iter()
            .any(|own| *own == sighting.caller.user.as_str())
        {
            return;
        }
        let call = self.event(client, sighting).await;
        if self
            .inputs
            .send(frame(pb::client_frame::Body::Call(call)))
            .await
            .is_err()
        {
            warn!("core session input closed; dropping a WhatsApp call");
        }
    }

    async fn event(&self, client: &Client, sighting: Sighting) -> pb::CallEvent {
        let person = self
            .titles
            .person(client, &sighting.caller, sighting.caller_pn.as_ref())
            .await;
        let phone = match &sighting.caller_pn {
            Some(phone) => Some(phone.user.to_string()),
            None => match sighting.caller.server {
                Server::Pn => Some(sighting.caller.user.to_string()),
                _ => self
                    .identity
                    .alternate(client, &sighting.caller)
                    .await
                    .filter(|phone| phone.server == Server::Pn)
                    .map(|phone| phone.user.to_string()),
            },
        };
        let group_chat_id = match &sighting.group {
            Some(group) => Some(self.identity.canonical_id(client, group).await),
            None => None,
        };
        pb::CallEvent {
            call_id: sighting.call_id,
            caller_id: self.identity.canonical_id(client, &sighting.caller).await,
            caller_name: person.names.is_named().then(|| person.name()),
            caller_phone: phone,
            group_chat_id,
            video: sighting.video,
            phase: sighting.phase.into(),
            timestamp_ms: sighting.timestamp_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::Timestamp;
    use whatsapp_rust::types::call::{CallEndedElsewhere, IncomingCall, MissedCall};

    fn jid(id: &str) -> Jid {
        id.parse().unwrap()
    }

    fn at() -> Timestamp {
        Timestamp::from_secs(1_700_000_000).unwrap()
    }

    fn incoming(from: &str, action: CallAction) -> Event {
        Event::IncomingCall(Box::new(
            IncomingCall::builder()
                .from(jid(from))
                .stanza_id("stanza".into())
                .timestamp(at())
                .offline(false)
                .action(action)
                .build(),
        ))
    }

    #[test]
    fn an_offer_rings_with_its_caller_and_video() {
        let event = incoming(
            "1555:3@s.whatsapp.net",
            CallAction::Offer {
                call_id: "c1".into(),
                call_creator: jid("1555:3@s.whatsapp.net"),
                caller_pn: Some(jid("1555@s.whatsapp.net")),
                caller_country_code: None,
                device_class: None,
                joinable: false,
                is_video: true,
                audio: Vec::new(),
                group_jid: None,
            },
        );
        let seen = sighting(&event).unwrap();
        assert_eq!(seen.call_id, "c1");
        assert_eq!(seen.caller, jid("1555@s.whatsapp.net"));
        assert_eq!(seen.phase, pb::CallPhase::Ringing);
        assert!(seen.video);
        assert_eq!(seen.timestamp_ms, 1_700_000_000_000);
    }

    #[test]
    fn a_group_offer_notice_rings_in_its_group() {
        let event = incoming(
            "1203@g.us",
            CallAction::OfferNotice {
                call_id: "c2".into(),
                call_creator: jid("77@lid"),
                is_video: false,
                is_group: true,
            },
        );
        let seen = sighting(&event).unwrap();
        assert_eq!(seen.group, Some(jid("1203@g.us")));
        assert_eq!(seen.caller, jid("77@lid"));
    }

    #[test]
    fn a_terminate_reads_by_its_reason() {
        for (reason, phase) in [
            (None, pb::CallPhase::Ended),
            (Some("timeout"), pb::CallPhase::Ended),
            (Some("accepted_elsewhere"), pb::CallPhase::AnsweredElsewhere),
            (Some("rejected_elsewhere"), pb::CallPhase::DeclinedElsewhere),
        ] {
            let event = incoming(
                "1555@s.whatsapp.net",
                CallAction::Terminate {
                    call_id: "c1".into(),
                    call_creator: jid("1555@s.whatsapp.net"),
                    reason: reason.map(str::to_owned),
                    duration: None,
                    audio_duration: None,
                },
            );
            assert_eq!(sighting(&event).unwrap().phase, phase, "{reason:?}");
        }
    }

    #[test]
    fn call_setup_is_not_reported() {
        let event = incoming(
            "1555@s.whatsapp.net",
            CallAction::Accept {
                call_id: "c1".into(),
                call_creator: jid("1555@s.whatsapp.net"),
                audio: Vec::new(),
            },
        );
        assert_eq!(sighting(&event), None);
    }

    #[test]
    fn missed_and_elsewhere_events_map_to_their_phases() {
        let offline = Event::MissedCall(MissedCall::new(
            jid("1555@s.whatsapp.net"),
            "c1".into(),
            at(),
            MissedReason::Offline,
        ));
        assert_eq!(sighting(&offline).unwrap().phase, pb::CallPhase::Missed);
        let remote = Event::MissedCall(MissedCall::new(
            jid("1555@s.whatsapp.net"),
            "c1".into(),
            at(),
            MissedReason::Remote,
        ));
        assert_eq!(sighting(&remote).unwrap().phase, pb::CallPhase::Ended);
        let answered = Event::CallEndedElsewhere(CallEndedElsewhere::new(
            jid("1555@s.whatsapp.net"),
            "c1".into(),
            at(),
            ElsewhereOutcome::Accepted,
        ));
        assert_eq!(
            sighting(&answered).unwrap().phase,
            pb::CallPhase::AnsweredElsewhere
        );
    }
}
