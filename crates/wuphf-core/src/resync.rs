//! `/resync` (plan 091): put a mirror topic's name back to the title the core
//! has for its conversation, even when the core thinks it unchanged (a rename
//! that failed, a topic renamed by hand). The owner types it in a mirror
//! topic; `/resync all` does every mirror topic of that forum, one rename
//! per [`Core::next_resync`] call, which the runtime paces so a forum's
//! renames never queue ahead of its messages at once. The command is never
//! routed and is deleted where it was typed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use wuphf_model::{
    Action, Conversation, DeleteMode, Dispatch, DispatchId, Endpoint, EndpointId, IngestOutcome,
    Message, Rendering,
};
use wuphf_storage::Storage;

use crate::commands::owner_command;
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

/// The topics waiting for a `/resync all` rename, each once, and the renames
/// a `/resync` sent that answer in their topic when they change nothing. In
/// memory: a restart forgets them, and the owner sends the command again.
#[derive(Default)]
pub(crate) struct ResyncQueue {
    order: VecDeque<EndpointId>,
    queued: HashSet<EndpointId>,
    /// A `/resync`'s rename, by dispatch, with the title it set.
    awaiting: HashMap<DispatchId, String>,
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

impl ResyncQueue {
    fn push(&mut self, endpoint: EndpointId) {
        if self.queued.insert(endpoint) {
            self.order.push_back(endpoint);
        }
    }

    fn pop(&mut self) -> Option<EndpointId> {
        let endpoint = self.order.pop_front()?;
        self.queued.remove(&endpoint);
        Some(endpoint)
    }
}

/// The rename that puts `endpoint`'s topic back to `conversation`'s title;
/// `None` while the conversation has no title (its topic is named with the
/// raw chat id) or the endpoint no topic.
fn rename(conversation: &Conversation, endpoint: &Endpoint) -> Option<Dispatch> {
    let title = conversation
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())?;
    endpoint.thread_id.as_ref()?;
    Some(Dispatch::new(
        target_of(endpoint),
        conversation.id,
        Action::RenameThread {
            title: title.to_owned(),
        },
        None,
    ))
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
        let mut dispatches = vec![command_delete(
            &origin,
            &conversation,
            command_message,
            native_id,
        )];
        match command {
            Resync::Topic => match rename(&conversation, &origin) {
                Some(rename) => {
                    if let Action::RenameThread { title } = &rename.action {
                        self.resyncs
                            .lock()
                            .unwrap()
                            .awaiting
                            .insert(rename.id, title.clone());
                    }
                    dispatches.push(rename);
                }
                None => dispatches.push(reply(&conversation, &origin, NO_NAME.to_owned())),
            },
            Resync::Forum => {
                let topics = self
                    .storage
                    .thread_endpoints(&origin.connector_id, &origin.chat_id)
                    .await?;
                let mut queue = self.resyncs.lock().unwrap();
                for topic in topics {
                    queue.push(topic);
                }
            }
        }
        let (dispatches, blocked) = self.save_dispatches(routing, dispatches).await?;
        Ok(Some(IngestOutcome::Routed {
            message_id: command_message.id,
            dispatches,
            blocked,
        }))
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
        let Some(title) = self.resyncs.lock().unwrap().awaiting.remove(&dispatch.id) else {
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
        self.resyncs.lock().unwrap().awaiting.remove(&dispatch_id);
    }

    /// The next queued `/resync all` rename, saved and ready to send, or
    /// `None` when none is waiting. Topics that are no longer a mirror, or
    /// whose conversation has no title, are skipped.
    pub async fn next_resync(&self) -> Result<Option<Dispatch>, CoreError> {
        let routing = self.routing.routing();
        loop {
            let Some(endpoint_id) = self.resyncs.lock().unwrap().pop() else {
                return Ok(None);
            };
            let Some(conversation) = self.storage.conversation_for_endpoint(endpoint_id).await?
            else {
                continue;
            };
            let endpoint = self.storage.endpoint(endpoint_id).await?;
            if !self
                .with_routing(&routing)
                .is_mirror(&conversation, &endpoint)
            {
                continue;
            }
            let Some(dispatch) = rename(&conversation, &endpoint) else {
                continue;
            };
            // A rename held by a paused direction (plan 079) waits there:
            // this call's work is done either way.
            let (pending, _) = self.save_dispatches(&routing, vec![dispatch]).await?;
            return Ok(pending.into_iter().next());
        }
    }

    /// How many topics wait for a `/resync all` rename.
    pub fn queued_resyncs(&self) -> usize {
        self.resyncs.lock().unwrap().order.len()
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

    #[test]
    fn the_queue_holds_each_topic_once_in_order() {
        let mut queue = ResyncQueue::default();
        let (a, b) = (EndpointId::new(), EndpointId::new());
        queue.push(a);
        queue.push(b);
        queue.push(a);
        assert_eq!(queue.pop(), Some(a));
        queue.push(a);
        assert_eq!(queue.pop(), Some(b));
        assert_eq!(queue.pop(), Some(a));
        assert_eq!(queue.pop(), None);
    }
}
