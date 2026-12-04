//! Sender labels (plan 098), as the Go connectors' `rendering.SenderLabel`.
//! A copy of a group member's message names its author ("🗣️: Alice") when
//! the dispatch carries a participant. The core says whether the author is one
//! of the owner's accounts (`by_owner`); a connector whose own account is the
//! owner's (WhatsApp, Instagram) leaves the owner's copies unlabelled, as they
//! already come from the owner there.

use wuphf_proto::connector as pb;

/// What starts every sender label.
pub const LABEL_PREFIX: &str = "🗣️: ";

/// What a create or an edit dispatch says about its author.
pub trait Labelled {
    fn participant(&self) -> Option<&str>;
    fn sender_name(&self) -> Option<&str>;
    fn by_owner(&self) -> bool;
    /// The bridge's own note or the owner's post: never labelled.
    fn note_or_post(&self) -> bool {
        false
    }
}

impl Labelled for pb::MessageCreateDispatch {
    fn participant(&self) -> Option<&str> {
        self.participant.as_deref()
    }
    fn sender_name(&self) -> Option<&str> {
        self.sender_name.as_deref()
    }
    fn by_owner(&self) -> bool {
        self.by_owner
    }
    fn note_or_post(&self) -> bool {
        self.system_note || self.post
    }
}

impl Labelled for pb::MessageEditDispatch {
    fn participant(&self) -> Option<&str> {
        self.participant.as_deref()
    }
    fn sender_name(&self) -> Option<&str> {
        self.sender_name.as_deref()
    }
    fn by_owner(&self) -> bool {
        self.by_owner
    }
}

/// The label a copy carries, "🗣️: " and the author's name (their participant
/// id when the source gave no name), or `None`: no participant (a direct
/// chat, a channel post), a note or a post, or the owner's own message where
/// `owner_account` says this connector posts as the owner. Each connector
/// styles it its own way.
pub fn sender_label(dispatch: &impl Labelled, owner_account: bool) -> Option<String> {
    let participant = dispatch.participant().filter(|id| !id.is_empty())?;
    if (owner_account && dispatch.by_owner()) || dispatch.note_or_post() {
        return None;
    }
    let name = dispatch
        .sender_name()
        .filter(|name| !name.is_empty())
        .unwrap_or(participant);
    Some(format!("{LABEL_PREFIX}{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member() -> pb::MessageCreateDispatch {
        pb::MessageCreateDispatch {
            participant: Some("telegram:user:9".into()),
            sender_name: Some("Alice".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_members_message_is_labelled_with_their_name() {
        assert_eq!(sender_label(&member(), true).as_deref(), Some("🗣️: Alice"));
        let unnamed = pb::MessageCreateDispatch {
            sender_name: None,
            ..member()
        };
        assert_eq!(
            sender_label(&unnamed, true).as_deref(),
            Some("🗣️: telegram:user:9")
        );
    }

    #[test]
    fn the_owner_is_unlabelled_only_where_the_account_is_theirs() {
        let owner = pb::MessageCreateDispatch {
            by_owner: true,
            ..member()
        };
        assert_eq!(sender_label(&owner, true), None);
        assert_eq!(sender_label(&owner, false).as_deref(), Some("🗣️: Alice"));
    }

    #[test]
    fn no_participant_a_note_or_a_post_is_unlabelled() {
        let direct = pb::MessageCreateDispatch {
            participant: None,
            ..member()
        };
        let note = pb::MessageCreateDispatch {
            system_note: true,
            ..member()
        };
        let post = pb::MessageCreateDispatch {
            post: true,
            ..member()
        };
        for dispatch in [direct, note, post] {
            assert_eq!(sender_label(&dispatch, true), None);
        }
    }

    #[test]
    fn an_edit_follows_the_same_rule() {
        let edit = pb::MessageEditDispatch {
            participant: Some("telegram:user:9".into()),
            sender_name: Some("Bob".into()),
            ..Default::default()
        };
        assert_eq!(sender_label(&edit, true).as_deref(), Some("🗣️: Bob"));
        let owners = pb::MessageEditDispatch {
            by_owner: true,
            ..edit
        };
        assert_eq!(sender_label(&owners, true), None);
    }
}
