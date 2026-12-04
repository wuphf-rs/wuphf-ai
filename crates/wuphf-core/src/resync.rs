//! `/resync` (plan 091): put a mirror topic's name back to what the core
//! names it, even when the core thinks it unchanged (a rename that failed, a
//! topic renamed by hand). The owner types it in a mirror topic; `/resync
//! all` does every mirror topic of that forum. Since plan 099 the source
//! connector is first asked for the chat's name parts (`DescribeChats`), so a
//! contact saved since or a number learned since shows up; the rename follows
//! its answer, or 20 seconds without one. Requests and renames are handed out
//! one per [`Core::next_describe`] and [`Core::next_resync`] call, which the
//! runtime paces so a forum's renames never queue ahead of its messages at
//! once. The command is never routed and is deleted where it was typed.

use std::collections::HashSet;
use std::sync::Arc;

use wuphf_model::{
    Action, Conversation, DeleteMode, Dispatch, DispatchId, Endpoint, EndpointId, IngestOutcome,
    Message, Rendering,
};
use wuphf_storage::Storage;

use crate::commands::owner_command;
use crate::naming::ThreadName;
use crate::posts::target_of;
use crate::{Core, CoreError, RoutingConfig};

/// The command word.
const WORD: &str = "resync";

/// What a `/resync` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resync {
    /// The topic it was typed in.
    Topic,
    /// Every mirror topic of that forum (`/resync all`).
    Forum,
}

/// The resync command `text` is, if it is one. Any text but `all` after it
/// is a plain `/resync`.
pub(crate) fn resync_command(text: &str) -> Option<Resync> {
    let command = owner_command(text)?;
    command.is(WORD).then(|| {
        if command.rest.eq_ignore_ascii_case("all") {
            Resync::Forum
        } else {
            Resync::Topic
        }
    })
}

/// The reply in a topic whose conversation has no name yet.
const NO_NAME: &str = "No name known for this chat yet: it gets one with its next message.";

/// The reply in a topic that already had its name.
fn already_named(title: &str) -> String {
    format!("✅ Already named {title}")
}

/// A note in `endpoint`'s topic.
fn reply(conversation: &Conversation, endpoint: &Endpoint, text: String) -> Dispatch {
    Dispatch::new(
        target_of(endpoint),
        conversation.id,
        Action::Note {
            text,
            attachments: Vec::new(),
        },
        None,
    )
}

/// The delete of a command where it was typed. Always a revoke: a topic whose
/// `delete_mode` is `tombstone` would otherwise answer the command with a
/// "message deleted" notice and leave it there.
fn command_delete(
    origin: &Endpoint,
    conversation: &Conversation,
    command: &Message,
    native_id: &str,
) -> Dispatch {
    let mut delete = Dispatch::new(
        target_of(origin),
        conversation.id,
        Action::Delete {
            message_id: command.id,
            native_id: native_id.to_owned(),
            // A command was received, never sent: it has no parts.
            parts: Vec::new(),
        },
        None,
    );
    delete.rendering = Some(Rendering {
        delete_mode: Some(DeleteMode::Revoke),
        ..Rendering::default()
    });
    delete
}

impl<S> Core<S>
where
    S: Storage,
{
    /// The resync command `message` is, when the owner typed it.
    pub(crate) fn owner_resync_command(
        &self,
        routing: &RoutingConfig,
        origin: &Endpoint,
        message: &Message,
        author_account: Option<&str>,
    ) -> Option<Resync> {
        let command = resync_command(message.text.as_deref()?)?;
        let author = author_account.unwrap_or(&message.author_id);
        routing
            .is_owner(&origin.connector_id, author, false)
            .then_some(command)
    }

    /// Run a resync typed at `origin_endpoint` as `native_id`. `None` when
    /// it was not typed in a mirror topic: it is then an ordinary message.
    pub(crate) async fn ingest_resync(
        &self,
        routing: &Arc<RoutingConfig>,
        origin_endpoint: EndpointId,
        command_message: &Message,
        native_id: &str,
        command: Resync,
    ) -> Result<Option<IngestOutcome>, CoreError> {
        let Some(conversation) = self
            .storage
            .conversation(command_message.conversation_id)
            .await?
        else {
            return Ok(None);
        };
        let origin = self.storage.endpoint(origin_endpoint).await?;
        if origin.thread_id.is_none()
            || !self.with_routing(routing).is_mirror(&conversation, &origin)
        {
            return Ok(None);
        }
        let delete = command_delete(&origin, &conversation, command_message, native_id);
        match command {
            Resync::Topic => self.queue_resync(&conversation, Some(origin_endpoint)),
            Resync::Forum => {
                let topics = self
                    .storage
                    .thread_endpoints(&origin.connector_id, &origin.chat_id)
                    .await?;
                let mut seen = HashSet::new();
                for topic in topics {
                    let Some(conversation) = self.storage.conversation_for_endpoint(topic).await?
                    else {
                        continue;
                    };
                    if seen.insert(conversation.id) {
                        self.queue_resync(&conversation, None);
                    }
                }
            }
        }
        let (dispatches, blocked) = self.save_dispatches(routing, vec![delete]).await?;
        Ok(Some(IngestOutcome::Routed {
            message_id: command_message.id,
            dispatches,
            blocked,
        }))
    }

    /// Rename `conversation`'s mirror threads to what the templates render
    /// now (the stored name while nothing renders): with `force` even when
    /// they already have it. `reply_at`, the topic a `/resync` was typed in,
    /// hears "Already named …" when its rename changes nothing, or that no
    /// name is known. The saved dispatches.
    pub(crate) async fn rename_conversation(
        &self,
        routing: &Arc<RoutingConfig>,
        conversation: Conversation,
        force: bool,
        reply_at: Option<EndpointId>,
    ) -> Result<Vec<Dispatch>, CoreError> {
        let rendered = self.render_conversation(routing, &conversation).await?;
        if !force {
            return match rendered {
                Some(name) => {
                    self.retitle_conversation(routing, conversation, &name)
                        .await
                }
                None => Ok(Vec::new()),
            };
        }
        let stored = conversation
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| ThreadName {
                title: title.to_owned(),
                icon: conversation.icon.clone(),
            });
        let Some(name) = rendered.or(stored) else {
            let Some(reply_at) = reply_at else {
                return Ok(Vec::new());
            };
            let topic = self.storage.endpoint(reply_at).await?;
            let note = reply(&conversation, &topic, NO_NAME.to_owned());
            let (pending, _) = self.save_dispatches(routing, vec![note]).await?;
            return Ok(pending);
        };
        let renames = self.apply_name(routing, conversation, &name).await?;
        if let Some(reply_at) = reply_at {
            let mut naming = self.naming.lock().unwrap();
            for rename in &renames {
                if rename.to.endpoint_id == reply_at
                    && matches!(rename.action, Action::RenameThread { .. })
                {
                    naming.awaiting.insert(rename.id, name.title.clone());
                }
            }
        }
        Ok(renames)
    }

    /// A just-acknowledged `dispatch`'s answer in its topic: "Already named
    /// …" when it was a `/resync`'s rename that changed nothing. A rename that
    /// did change the name gets none: Telegram shows the rename itself.
    pub(crate) async fn resync_settled(
        &self,
        routing: &Arc<RoutingConfig>,
        dispatch: &Dispatch,
        unchanged: bool,
    ) -> Result<Option<Dispatch>, CoreError> {
        let Some(title) = self.naming.lock().unwrap().awaiting.remove(&dispatch.id) else {
            return Ok(None);
        };
        if !unchanged {
            return Ok(None);
        }
        let Some(conversation) = self.storage.conversation(dispatch.conversation_id).await? else {
            return Ok(None);
        };
        let endpoint = self.storage.endpoint(dispatch.to.endpoint_id).await?;
        let note = reply(&conversation, &endpoint, already_named(&title));
        let (pending, _) = self.save_dispatches(routing, vec![note]).await?;
        Ok(pending.into_iter().next())
    }

    /// Stop waiting on a `/resync`'s rename that failed.
    pub(crate) fn forget_resync(&self, dispatch_id: DispatchId) {
        self.naming.lock().unwrap().awaiting.remove(&dispatch_id);
    }

    /// The next queued rename's dispatches (one per mirror thread of its
    /// conversation), saved and ready to send; empty when none is waiting.
    /// A conversation that is gone, or whose name did not change after all,
    /// is skipped.
    pub async fn next_resync(&self) -> Result<Vec<Dispatch>, CoreError> {
        let routing = self.routing.routing();
        loop {
            let Some(rename) = self.naming.lock().unwrap().pop_rename() else {
                return Ok(Vec::new());
            };
            let Some(conversation) = self.storage.conversation(rename.conversation).await? else {
                continue;
            };
            // A rename held by a paused direction (plan 079) waits there:
            // this call's work is done either way.
            let dispatches = self
                .rename_conversation(&routing, conversation, rename.force, rename.reply_at)
                .await?;
            if !dispatches.is_empty() {
                return Ok(dispatches);
            }
        }
    }

    /// How many renames and name requests wait.
    pub fn queued_resyncs(&self) -> usize {
        self.naming.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resync_commands() {
        assert_eq!(resync_command("/resync"), Some(Resync::Topic));
        assert_eq!(resync_command("/resync@wuphf_bot"), Some(Resync::Topic));
        assert_eq!(resync_command("/Resync ALL"), Some(Resync::Forum));
        assert_eq!(resync_command("/resync please"), Some(Resync::Topic));
        assert_eq!(resync_command("/resyncing"), None);
        assert_eq!(resync_command("resync"), None);
    }
}
