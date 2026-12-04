//! Marking a source chat read (plan 087 phase 4b): as the owner sends into it
//! from the mirror (`mark_read = ["on_send"]`, see
//! [`Core::stamp_hints`](crate::Core)), or when they tap a copy's "Mark read"
//! button (`["button"]`). The core decides when; the source connector knows
//! which messages are unread and receipts them, and the platform's own privacy
//! decides whether the senders see it.

use std::sync::Arc;

use wuphf_model::{Action, Dispatch, Endpoint, IgnoreReason, IngestOutcome, Target};
use wuphf_storage::Storage;

use crate::{Core, CoreError, RoutingConfig};

impl<S> Core<S>
where
    S: Storage,
{
    /// The owner tapped "Mark read" on a copy at `origin`: mark its
    /// conversation's source chat read. A tap by anyone else, or on a copy
    /// the core does not know, does nothing.
    pub(crate) async fn ingest_read_request(
        &self,
        routing: &Arc<RoutingConfig>,
        origin: &Endpoint,
        native_id: String,
        actor: &str,
    ) -> Result<IngestOutcome, CoreError> {
        if !routing.is_owner(&origin.connector_id, actor, false) {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        }
        let Some((message_id, message)) = self
            .message_for_copy(origin.id, &native_id, CoreError::ReadTargetNotStored)
            .await?
        else {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        };
        let Some(conversation) = self.storage.conversation(message.conversation_id).await? else {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        };
        let Some(source) = self
            .storage
            .resolve_endpoint(
                &conversation.source.connector_id,
                &conversation.source.address,
            )
            .await?
        else {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        };
        // Tapped on the source itself: it is read there already.
        if source == origin.id {
            return Ok(IngestOutcome::Ignored(IgnoreReason::Unmatched));
        }
        let endpoint = self.storage.endpoint(source).await?;
        let mark = Dispatch::new(
            Target {
                endpoint_id: endpoint.id,
                connector_id: endpoint.connector_id.clone(),
                address: endpoint.address(),
                create_thread: None,
                create_thread_icon: None,
            },
            conversation.id,
            Action::MarkRead,
            None,
        );
        let (dispatches, blocked) = self.save_dispatches(routing, vec![mark]).await?;
        Ok(IngestOutcome::Routed {
            message_id,
            dispatches,
            blocked,
        })
    }
}
