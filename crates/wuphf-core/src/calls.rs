//! Incoming calls (plan 094): a note in the connector's Calls chat when a call
//! rings, edited once the call settles.
//!
//! The Calls chat (`calls`) is owned by the core, not the platform. It goes
//! through the routing rules like any chat, so a many-to-one rule gives it its
//! own topic and `except_chats` leaves it out; nothing is ever sent into it
//! (see [`Core::screen`]). A ring becomes a new message whose source copy is
//! keyed by the call id, so every later phase of the call finds it, and the
//! call's state rides on the message ([`CallNote`]) so the first outcome wins.

use std::sync::Arc;

use wuphf_model::{
    CALLS_CHAT_ID, CALLS_TITLE, CallNote, CallOutcome, CallPhase, CallReport, ChatAddress,
    ConnectorId, EndpointId, Event, EventKind, IgnoreReason, IngestOutcome, MessageId, NewMessage,
    SourceAddress, SpanTarget, TextSpan,
};
use wuphf_storage::Storage;

use crate::{Core, CoreError, RoutingConfig};

impl<S> Core<S>
where
    S: Storage,
{
    /// Post or settle the note of a call `connector_id` reported.
    pub async fn ingest_call(
        &self,
        connector_id: ConnectorId,
        report: CallReport,
    ) -> Result<IngestOutcome, CoreError> {
        let address = ChatAddress::new(CALLS_CHAT_ID, None);
        let note = match self
            .storage
            .resolve_endpoint(&connector_id, &address)
            .await?
        {
            Some(endpoint) => self
                .storage
                .message_id_for_copy(endpoint, &report.call_id)
                .await?
                .map(|message_id| (endpoint, message_id)),
            None => None,
        };
        match note {
            Some((endpoint, message_id)) => {
                let routing = self.routing.routing();
                self.settle_call(&routing, &connector_id, endpoint, message_id, report)
                    .await
            }
            None => self.open_call(connector_id, address, report).await,
        }
    }

    /// The first note of a call: ringing, or already missed when it never
    /// rang here. An outcome of a call that rang before the connector was up
    /// has no note to settle and is dropped.
    async fn open_call(
        &self,
        connector_id: ConnectorId,
        address: ChatAddress,
        report: CallReport,
    ) -> Result<IngestOutcome, CoreError> {
        let outcome = match report.phase {
            CallPhase::Ringing => None,
            CallPhase::Missed => Some(CallOutcome::Missed),
            CallPhase::Ended | CallPhase::AnsweredElsewhere | CallPhase::DeclinedElsewhere => {
                return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
            }
        };
        let note = CallNote::from_report(&report, outcome);
        let (text, spans) = self.call_text(&connector_id, &note).await?;
        let event = Event {
            source: SourceAddress {
                connector_id,
                address,
                chat_title: Some(CALLS_TITLE.to_owned()),
            },
            payload: EventKind::NewMessage(NewMessage {
                native_id: report.call_id,
                author_id: report.caller_id,
                participant: None,
                author_name: report.caller_name,
                text: Some(text),
                spans,
                attachments: Vec::new(),
                reply_to_native_id: None,
                sticker_pack: None,
                timestamp_ms: report.timestamp_ms,
                disappearing: None,
                author_account: None,
                reply_to_chat_id: None,
            }),
        };
        let ingested = self.ingest(event).await?;
        let message_id = match &ingested {
            IngestOutcome::Routed { message_id, .. } | IngestOutcome::Deferred { message_id } => {
                *message_id
            }
            IngestOutcome::Signalled { .. } | IngestOutcome::Ignored(_) => return Ok(ingested),
        };
        if let Some(mut message) = self.storage.message(message_id).await? {
            message.call = Some(Box::new(note));
            self.storage.put_message(message).await?;
        }
        Ok(ingested)
    }

    /// A later phase of a call with a note: the first outcome edits it, and
    /// anything after that (or a repeated ring) changes nothing.
    async fn settle_call(
        &self,
        routing: &Arc<RoutingConfig>,
        connector_id: &ConnectorId,
        endpoint: EndpointId,
        message_id: MessageId,
        report: CallReport,
    ) -> Result<IngestOutcome, CoreError> {
        let Some(mut message) = self.storage.message(message_id).await? else {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        };
        let Some(mut note) = message.call.take() else {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        };
        if note.outcome.is_some() {
            return Ok(IngestOutcome::Ignored(IgnoreReason::RedundantEdit));
        }
        note.outcome = Some(match report.phase {
            CallPhase::Ringing => return Ok(IngestOutcome::Ignored(IgnoreReason::DuplicateEvent)),
            CallPhase::Ended | CallPhase::Missed => CallOutcome::Missed,
            CallPhase::AnsweredElsewhere => CallOutcome::AnsweredElsewhere,
            CallPhase::DeclinedElsewhere => CallOutcome::DeclinedElsewhere,
        });
        if note.caller_name.is_none() {
            note.caller_name = report.caller_name;
        }
        if note.caller_phone.is_none() {
            note.caller_phone = report.caller_phone;
        }
        let (text, spans) = self.call_text(connector_id, &note).await?;
        message.call = Some(note);
        self.storage.put_message(message).await?;
        self.ingest_edit(routing, endpoint, report.call_id, Some(text), spans)
            .await
    }

    /// The note's text, with the caller (and a group call's group) linked to
    /// their topic.
    async fn call_text(
        &self,
        connector_id: &ConnectorId,
        note: &CallNote,
    ) -> Result<(String, Vec<TextSpan>), CoreError> {
        let group = match &note.group_chat_id {
            Some(group_id) => {
                let title = self
                    .storage
                    .chat_profile(connector_id, group_id)
                    .await?
                    .and_then(|profile| profile.title)
                    .filter(|title| !title.trim().is_empty());
                Some((
                    group_id.as_str(),
                    title.unwrap_or_else(|| user_part(group_id)),
                ))
            }
            None => None,
        };
        Ok(render(note, group))
    }
}

/// The text of `note`; `group` is a group call's chat id and name.
fn render(note: &CallNote, group: Option<(&str, String)>) -> (String, Vec<TextSpan>) {
    let mut text = Spanned::default();
    text.push(if note.video { "📹 " } else { "📞 " });
    let caller = caller_name(note);
    let caller_link = SpanTarget::Mention {
        user_chat_id: note.caller_id.clone(),
        phone: note.caller_phone.clone(),
        thread_id: None,
    };
    let call = if note.video { "video call" } else { "call" };
    match note.outcome {
        None => {
            text.link(&caller, caller_link);
            text.push(if note.video {
                " is video calling"
            } else {
                " is calling"
            });
        }
        Some(CallOutcome::Missed) => {
            text.push(&format!("Missed {call} from "));
            text.link(&caller, caller_link);
        }
        Some(CallOutcome::AnsweredElsewhere | CallOutcome::DeclinedElsewhere) => {
            text.link(&caller, caller_link);
            text.push(if note.video {
                " video called"
            } else {
                " called"
            });
        }
    }
    if let Some((group_id, name)) = group {
        text.push(" in ");
        text.link(
            &name,
            SpanTarget::Mention {
                user_chat_id: group_id.to_owned(),
                phone: None,
                thread_id: None,
            },
        );
    }
    match note.outcome {
        Some(CallOutcome::AnsweredElsewhere) => text.push(" · answered on another device"),
        Some(CallOutcome::DeclinedElsewhere) => text.push(" · declined on another device"),
        None | Some(CallOutcome::Missed) => {}
    }
    (text.text, text.spans)
}

/// Who called, by the best name known: their name, else their number, else
/// the user part of their id.
fn caller_name(note: &CallNote) -> String {
    let named = |name: &Option<String>| {
        name.as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    named(&note.caller_name)
        .or_else(|| named(&note.caller_phone).map(|phone| format!("+{phone}")))
        .unwrap_or_else(|| user_part(&note.caller_id))
}

/// A chat id without its server (`123@g.us` → `123`).
fn user_part(chat_id: &str) -> String {
    chat_id.split('@').next().unwrap_or(chat_id).to_owned()
}

/// Text built from plain and linked pieces.
#[derive(Default)]
struct Spanned {
    text: String,
    spans: Vec<TextSpan>,
}

impl Spanned {
    fn push(&mut self, piece: &str) {
        self.text.push_str(piece);
    }

    fn link(&mut self, piece: &str, target: SpanTarget) {
        let start = self.text.len();
        self.text.push_str(piece);
        self.spans.push(TextSpan {
            start: start as u32,
            length: piece.len() as u32,
            target,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(outcome: Option<CallOutcome>) -> CallNote {
        CallNote {
            caller_id: "15550001@lid".into(),
            caller_name: Some("Bob".into()),
            caller_phone: Some("15551234".into()),
            group_chat_id: None,
            video: false,
            outcome,
        }
    }

    fn linked(text: &str, spans: &[TextSpan]) -> Vec<String> {
        spans
            .iter()
            .map(|span| text[span.range()].to_owned())
            .collect()
    }

    #[test]
    fn each_phase_reads_as_the_owner_sees_it() {
        let cases = [
            (None, false, "📞 Bob is calling"),
            (None, true, "📹 Bob is video calling"),
            (Some(CallOutcome::Missed), false, "📞 Missed call from Bob"),
            (
                Some(CallOutcome::Missed),
                true,
                "📹 Missed video call from Bob",
            ),
            (
                Some(CallOutcome::AnsweredElsewhere),
                false,
                "📞 Bob called · answered on another device",
            ),
            (
                Some(CallOutcome::DeclinedElsewhere),
                true,
                "📹 Bob video called · declined on another device",
            ),
        ];
        for (outcome, video, expected) in cases {
            let note = CallNote {
                video,
                ..note(outcome)
            };
            let (text, spans) = render(&note, None);
            assert_eq!(text, expected);
            assert_eq!(linked(&text, &spans), ["Bob"]);
        }
    }

    #[test]
    fn a_group_call_names_and_links_its_group() {
        let (text, spans) = render(
            &note(Some(CallOutcome::AnsweredElsewhere)),
            Some(("120363@g.us", "[G] Family".into())),
        );
        assert_eq!(
            text,
            "📞 Bob called in [G] Family · answered on another device"
        );
        assert_eq!(linked(&text, &spans), ["Bob", "[G] Family"]);
        assert!(matches!(
            &spans[1].target,
            SpanTarget::Mention { user_chat_id, .. } if user_chat_id == "120363@g.us"
        ));
    }

    #[test]
    fn a_caller_without_a_name_is_named_by_number_then_id() {
        let unnamed = CallNote {
            caller_name: Some("  ".into()),
            ..note(None)
        };
        assert_eq!(render(&unnamed, None).0, "📞 +15551234 is calling");
        let bare = CallNote {
            caller_phone: None,
            ..unnamed
        };
        assert_eq!(render(&bare, None).0, "📞 15550001 is calling");
    }
}
