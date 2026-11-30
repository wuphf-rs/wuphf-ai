//! Whole sticker packs (plan 090). A message can be a whole pack: its
//! attachments are the pack's stickers and its text says what a target that
//! cannot send packs shows instead. Only a connector that declares
//! `supports_sticker_packs` gets the pack; any other gets the text, so no
//! target ever receives a pack's stickers one by one.

use wuphf_model::{Action, Dispatch, Message};

use crate::RoutingConfig;

/// `dispatch` as its target can take it. Every routed dispatch passes here
/// before it is saved.
pub(crate) fn fit_sticker_pack(routing: &RoutingConfig, mut dispatch: Dispatch) -> Dispatch {
    let sends_packs = routing
        .connector(&dispatch.to.connector_id)
        .is_some_and(|connector| connector.capabilities.supports_sticker_packs);
    if let Action::Send { message, .. } | Action::Post { message } = &mut dispatch.action
        && message.sticker_pack.is_some()
        && !sends_packs
    {
        as_text(message);
    }
    dispatch
}

/// The pack's message without the pack: its text alone, or the pack's title
/// when it has none.
fn as_text(message: &mut Message) {
    let Some(pack) = message.sticker_pack.take() else {
        return;
    };
    message.attachments.clear();
    if message.text.as_deref().is_none_or(str::is_empty) {
        message.text = Some(format!("Sticker pack: {}", pack.title));
    }
}
