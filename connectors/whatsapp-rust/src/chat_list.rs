//! The account's chats for the core (plan 088), as the setup's directory
//! lists them: the joined groups and communities, the followed channels and
//! the saved contacts, by the ids the connector reports. A chat that appears
//! later arrives with a message, which the core sees anyway; the next session
//! lists it.

use std::sync::Arc;

use tracing::warn;
use wuphf_connector::ChatLister;
use wuphf_connector::commands::BoxFuture;
use wuphf_model::{DirectoryChat, DirectoryChatKind};
use wuphf_proto::connector as pb;

use crate::identity::Identity;
use crate::link;
use crate::session::{CurrentContacts, LinkedClient};

pub struct WhatsAppChats {
    connector_id: String,
    linked: LinkedClient,
    contacts: CurrentContacts,
    identity: Arc<Identity>,
}

impl WhatsAppChats {
    pub fn new(
        connector_id: String,
        linked: LinkedClient,
        contacts: CurrentContacts,
        identity: Arc<Identity>,
    ) -> Self {
        Self {
            connector_id,
            linked,
            contacts,
            identity,
        }
    }
}

impl ChatLister for WhatsAppChats {
    fn list_chats(&self) -> BoxFuture<'_, Result<Vec<pb::ListedChat>, String>> {
        Box::pin(async move {
            // Until a session is linked and connected nothing can be read; an
            // error makes the client ask again rather than forget every chat.
            let client = self.linked.get().map_err(|failure| failure.to_string())?;
            let contacts = self
                .contacts
                .get()
                .ok_or_else(|| "no WhatsApp session is open yet".to_owned())?;
            let (chats, channels_failed) =
                link::account_chats(&self.connector_id, &client, &contacts, &self.identity)
                    .await
                    .map_err(|error| format!("{error:#}"))?;
            if let Some(error) = channels_failed {
                warn!(%error, "the chat list has no channels: they could not be listed");
            }
            Ok(chats.into_iter().map(listed).collect())
        })
    }
}

/// A directory chat as the core's chat list holds it: named by its kind and
/// its directory title (plan 099), which renders as the topic would under
/// the default templates.
fn listed(chat: DirectoryChat) -> pb::ListedChat {
    let kind = match chat.kind {
        DirectoryChatKind::Direct => pb::ChatKind::Direct,
        DirectoryChatKind::Group => pb::ChatKind::Group,
        DirectoryChatKind::Channel => pb::ChatKind::Channel,
        DirectoryChatKind::Community => pb::ChatKind::Community,
    };
    pb::ListedChat {
        chat_id: chat.chat.address.chat_id,
        name: Some(pb::ChatName {
            kind: kind.into(),
            title: chat.title,
            ..Default::default()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_model::ChatRef;

    #[test]
    fn a_directory_chat_is_listed_by_its_chat_id() {
        let chat = DirectoryChat {
            chat: "whatsapp-rust:120363000000000001@g.us"
                .parse::<ChatRef>()
                .unwrap(),
            title: "Street".into(),
            kind: DirectoryChatKind::Community,
        };
        assert_eq!(
            listed(chat),
            pb::ListedChat {
                chat_id: "120363000000000001@g.us".into(),
                name: Some(pb::ChatName {
                    kind: pb::ChatKind::Community.into(),
                    title: "Street".into(),
                    ..Default::default()
                }),
            }
        );
    }
}
