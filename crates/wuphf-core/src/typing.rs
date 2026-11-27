//! Their typing in the mirror (plan 087 phase 4c). The source connector
//! reports a chat's typing only while a send's `watch_ms` lasts (stamped in
//! [`Core::stamp_hints`](crate::Core) when `show_typing` is on); the core
//! checks the chat's settings and shows it in the conversation's mirrors as a
//! transient `Action::Typing`, never stored.

use std::collections::HashMap;
use std::sync::Arc;

use wuphf_model::{ChatActivity, Dispatch, Endpoint, IgnoreReason, IngestOutcome, SourceAddress};
use wuphf_storage::Storage;

use crate::{Core, CoreError, RoutingConfig};

impl<S> Core<S>
where
    S: Storage,
{
    /// `actor` in the chat at `source` is doing `activity`: show it in the
    /// conversation's mirrors when its settings turn `show_typing` on. Only
    /// a chat the core already knows counts (typing never starts a
    /// conversation), only from its source side, never the owner's own, and
    /// never a sender `senders_only` / `senders_except` leaves out.
    pub(crate) async fn ingest_chat_presence(
        &self,
        routing: &Arc<RoutingConfig>,
        source: &SourceAddress,
        actor: &str,
        activity: ChatActivity,
        from_me: bool,
    ) -> Result<IngestOutcome, CoreError> {
        let ignored = Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        if from_me || routing.is_owner(&source.connector_id, actor, false) {
            return ignored;
        }
        let Some(origin_id) = self
            .storage
            .resolve_endpoint(&source.connector_id, &source.address)
            .await?
        else {
            return ignored;
        };
        let Some(conversation) = self.storage.conversation_for_endpoint(origin_id).await? else {
            return ignored;
        };
        let origin: Endpoint = self.storage.endpoint(origin_id).await?;
        if !self.is_source_side(&conversation, &origin).await? {
            return ignored;
        }
        let settings = self.conversation_settings(routing, &conversation).await?;
        if settings.show_typing != Some(true)
            || self
                .sender_left_out(routing, &origin, &settings, actor, actor)
                .await?
        {
            return ignored;
        }
        let dispatches = self
            .with_routing(routing)
            .route_typing(&conversation, origin_id, activity)
            .await?;
        let dispatches = self.unpaused(dispatches).await?;
        Ok(IngestOutcome::Signalled { dispatches })
    }

    /// The dispatches no health pause holds: a transient signal is dropped
    /// rather than held.
    async fn unpaused(&self, dispatches: Vec<Dispatch>) -> Result<Vec<Dispatch>, CoreError> {
        let pauses = self.health_pauses();
        let mut conversations = HashMap::new();
        let mut kept = Vec::with_capacity(dispatches.len());
        for dispatch in dispatches {
            if self
                .pause_for(&pauses, &dispatch, &mut conversations)
                .await?
                .is_none()
            {
                kept.push(dispatch);
            }
        }
        Ok(kept)
    }
}
