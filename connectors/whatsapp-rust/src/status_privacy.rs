//! The owner's status privacy (plan 084), wherever it can be read.
//!
//! whatsapp-rust keeps the privacy the phone syncs as app state, but the
//! phone sends it only once the owner has changed it: an account still on the
//! default ("My contacts") never syncs one, and a story could never be
//! posted. When nothing has synced, the connector asks WhatsApp's server, as
//! whatsmeow's `GetStatusPrivacy` does: `<iq xmlns="status" type="get">
//! <privacy/></iq>`, answered with a `<list>` per audience, the one in use
//! marked `default="true"`, or a 404 for an account that never set one.
//!
//! The synced privacy wins when there is one: it alone names custom lists
//! and "close friends".

use std::convert::Infallible;

use whatsapp_rust::client::Client;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::wacore::request::InfoQuery;
use whatsapp_rust::wacore_binary::{NodeContent, NodeRef};
use whatsapp_rust::waproto::whatsapp::sync_action_value::StatusPrivacyAction;
use whatsapp_rust::waproto::whatsapp::sync_action_value::status_privacy_action::StatusDistributionMode;
use whatsapp_rust::{IqError, Jid, NodeBuilder, Server};

/// The owner's status privacy: the phone's synced one, else the server's.
pub(crate) async fn current(client: &Client) -> Result<StatusPrivacyAction, String> {
    if let Some(synced) = client.status().audience() {
        return Ok(StatusPrivacyAction::clone(&synced));
    }
    match client.execute(StatusPrivacyQuery).await {
        Ok(privacy) => privacy,
        // Never set: the default.
        Err(IqError::ServerError { code: 404, .. }) => Ok(contacts()),
        Err(error) => Err(format!(
            "could not read your status privacy from WhatsApp: {}",
            crate::errors::full(&error)
        )),
    }
}

/// "My contacts", WhatsApp's default.
fn contacts() -> StatusPrivacyAction {
    privacy(StatusDistributionMode::CONTACTS, Vec::new())
}

fn privacy(mode: StatusDistributionMode, people: Vec<String>) -> StatusPrivacyAction {
    let mut privacy = StatusPrivacyAction::default();
    privacy.mode = Some(mode.into());
    privacy.user_jid = people;
    privacy
}

/// The server's status privacy query.
struct StatusPrivacyQuery;

impl IqSpec for StatusPrivacyQuery {
    type Response = Result<StatusPrivacyAction, String>;
    type Error = Infallible;

    fn build_iq(&self) -> InfoQuery<'static> {
        InfoQuery::get(
            "status",
            Jid::new("", Server::Pn),
            Some(NodeContent::Nodes(vec![
                NodeBuilder::new("privacy").build(),
            ])),
        )
    }

    fn parse_response(&self, response: &NodeRef<'_>) -> Result<Self::Response, Infallible> {
        Ok(parse(response))
    }
}

/// The audience in use from the server's answer: the list marked default,
/// else the only (first) one.
fn parse(response: &NodeRef<'_>) -> Result<StatusPrivacyAction, String> {
    let lists: Vec<&NodeRef<'_>> = response
        .get_optional_child("privacy")
        .map(|privacy| privacy.get_children_by_tag("list").collect())
        .unwrap_or_default();
    let attr =
        |node: &NodeRef<'_>, key: &str| node.get_attr(key).map(|value| value.as_str().into_owned());
    let list = lists
        .iter()
        .find(|list| attr(list, "default").as_deref() == Some("true"))
        .or_else(|| lists.first())
        .ok_or("WhatsApp's answer about your status privacy names no audience")?;
    let people = || {
        list.get_children_by_tag("user")
            .filter_map(|user| user.get_attr("jid")?.to_jid())
            .map(|jid| jid.to_string())
            .collect()
    };
    match attr(list, "type").as_deref() {
        Some("contacts") => Ok(contacts()),
        Some("blacklist") => Ok(privacy(StatusDistributionMode::DENY_LIST, people())),
        Some("whitelist") => Ok(privacy(StatusDistributionMode::ALLOW_LIST, people())),
        other => Err(format!(
            "WhatsApp names a status audience this connector does not know: {other:?}"
        )),
    }
}

#[cfg(test)]
mod tests;
