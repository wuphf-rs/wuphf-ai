//! Mentions in a message's text (plan 089). A connector names each mentioned
//! person by their direct chat on the source connector; the router finds, for
//! every target, the thread of the target's own chat that mirrors that direct
//! chat (a WhatsApp DM's topic in the Telegram forum the group mirrors into),
//! so the target can link the mention to it.

use super::{Router, RouterError};
use crate::resolve::address_forms;
use std::collections::HashMap;
use wuphf_model::{Action, ChatAddress, ConnectorId, Dispatch, SpanTarget, Target};
use wuphf_storage::{ChatProfileStore, MessageStore, TopologyStore};

impl<S> Router<S>
where
    S: TopologyStore + MessageStore + ChatProfileStore,
{
    /// Fill each mention's `thread_id` on the message every send, post and
    /// edit dispatch carries, for that dispatch's target. `source` is the
    /// connector the mentions were reported on.
    pub(super) async fn resolve_mentions(
        &self,
        source: &ConnectorId,
        dispatches: &mut [Dispatch],
    ) -> Result<(), RouterError> {
        let mut known: HashMap<(String, ConnectorId, String), Option<String>> = HashMap::new();
        for dispatch in dispatches {
            let message = match &mut dispatch.action {
                Action::Send { message, .. }
                | Action::Edit { message, .. }
                | Action::Post { message } => message,
                _ => continue,
            };
            for span in &mut message.spans {
                let SpanTarget::Mention {
                    user_chat_id,
                    thread_id,
                    ..
                } = &mut span.target
                else {
                    continue;
                };
                let key = (
                    user_chat_id.clone(),
                    dispatch.to.connector_id.clone(),
                    dispatch.to.address.chat_id.clone(),
                );
                let thread = match known.get(&key) {
                    Some(thread) => thread.clone(),
                    None => {
                        let thread = self
                            .mirror_thread(source, user_chat_id, &dispatch.to)
                            .await?;
                        known.insert(key, thread.clone());
                        thread
                    }
                };
                *thread_id = thread;
            }
        }
        Ok(())
    }

    /// The thread of `target`'s chat that mirrors `user_chat_id`'s direct
    /// chat on `source`, under any address form known for that chat. `None`
    /// when the chat has never been bridged there, or not into this chat.
    async fn mirror_thread(
        &self,
        source: &ConnectorId,
        user_chat_id: &str,
        target: &Target,
    ) -> Result<Option<String>, RouterError> {
        let forms = address_forms(
            &*self.storage,
            source,
            &ChatAddress::new(user_chat_id.to_owned(), None),
        )
        .await?;
        for form in forms.iter() {
            let Some(endpoint_id) = self.storage.resolve_endpoint(source, form).await? else {
                continue;
            };
            let Some(conversation) = self.storage.conversation_for_endpoint(endpoint_id).await?
            else {
                continue;
            };
            for id in &conversation.endpoints {
                let endpoint = self.storage.endpoint(*id).await?;
                if endpoint.connector_id == target.connector_id
                    && endpoint.chat_id == target.address.chat_id
                    && endpoint.thread_id.is_some()
                {
                    return Ok(endpoint.thread_id);
                }
            }
        }
        Ok(None)
    }
}
