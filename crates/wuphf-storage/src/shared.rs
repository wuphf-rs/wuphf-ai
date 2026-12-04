//! Helpers shared by both [`Storage`](crate::Storage) backends so the
//! dispatch-queue semantics stay identical across them.

use wuphf_model::{
    Action, Dispatch, DispatchState, Message, MessageAuthor, MessageCopy, ReplyContext,
};

/// The copy an acknowledged dispatch records at its target endpoint, or `None`
/// when settling it records no copy and releases nothing. Signals that act on
/// an existing copy (reactions, receipts) and thread renames settle without
/// one; this is the single source of that decision for both backends. `parts`
/// are the copy's other native messages (plan 098).
pub(crate) fn acknowledged_copy(
    dispatch: &Dispatch,
    native_id: &str,
    parts: Vec<String>,
) -> Option<MessageCopy> {
    if !dispatch.records_copy() {
        return None;
    }
    Some(MessageCopy {
        message_id: dispatch.message_id()?,
        endpoint_id: dispatch.to.endpoint_id,
        native_id: native_id.to_owned(),
        parts,
    })
}

/// Release a dispatch that was blocked on its now-delivered parent: bind the
/// parent's copy (its native id, and its parts for a delete) into it and make
/// it ready to send.
pub(crate) fn release_blocked(dispatch: &mut Dispatch, parent: Message, copy: &MessageCopy) {
    bind_native_parent(dispatch, parent, copy);
    dispatch.state = DispatchState::Pending;
}

/// Fill in the native parent id a released dispatch was waiting for. A reply
/// gains the quoted parent's id as its reply context; an edit, delete or signal
/// gains the native id of the copy it acts on at the target endpoint, and a
/// delete the copy's parts too.
fn bind_native_parent(dispatch: &mut Dispatch, parent: Message, copy: &MessageCopy) {
    let native_id = copy.native_id.clone();
    match &mut dispatch.action {
        // A blocked reply is released precisely because the bridge just sent
        // the parent to this endpoint, so the quoted copy is always one the
        // bridge authored.
        Action::Send { reply, .. } => *reply = Some(ReplyContext::quoting(parent, native_id, true)),
        // Likewise the reacted copy.
        Action::React {
            native_id: target,
            target_author,
            ..
        } => {
            *target_author = MessageAuthor::of(&parent, true);
            *target = native_id;
        }
        Action::Delete {
            native_id: target,
            parts,
            ..
        } => {
            *target = native_id;
            parts.clone_from(&copy.parts);
        }
        Action::Edit {
            native_id: target, ..
        }
        | Action::Receipt {
            native_id: target, ..
        }
        | Action::Refuse {
            native_id: target, ..
        } => *target = native_id,
        // A rename is never blocked on a parent message, so it is never
        // released with one.
        Action::RenameThread { .. } => {}
        // A note or a chat-state change is never blocked: it quotes nothing
        // and acts on no copy.
        Action::Note { .. } | Action::SetChatState { .. } | Action::MarkRead => {}
        // Typing is transient: never stored, so never blocked.
        Action::Typing { .. } => {}
        // A post quotes nothing and is never blocked (plan 084); nor is
        // opening the panel.
        Action::Post { .. } | Action::OpenPanel { .. } => {}
    }
}

/// The wall clock in Unix epoch milliseconds, for the times storage stamps
/// itself (when a dispatch was held).
pub(crate) fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}
