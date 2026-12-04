//! Chat names (plan 099): the core asks for the names of chats as parts —
//! the chats it mirrors without them, and a chat before a `/resync` — and
//! this answers from the running session's namer, looking each chat up
//! afresh (its cached group or channel facts dropped first), so a rename or
//! a contact saved since shows up. While no session is linked, nothing is
//! named.

use whatsapp_rust::Jid;
use wuphf_connector::Describer;
use wuphf_connector::commands::BoxFuture;
use wuphf_proto::connector as pb;

use crate::session::{CurrentTitles, LinkedClient};

pub struct WhatsAppNames {
    linked: LinkedClient,
    titles: CurrentTitles,
}

impl WhatsAppNames {
    pub fn new(linked: LinkedClient, titles: CurrentTitles) -> Self {
        Self { linked, titles }
    }
}

impl Describer for WhatsAppNames {
    fn describe<'a>(&'a self, chat_ids: &'a [String]) -> BoxFuture<'a, Vec<pb::ChatNameEntry>> {
        Box::pin(async move {
            let (Ok(client), Some(titles)) = (self.linked.get(), self.titles.get()) else {
                return Vec::new();
            };
            let mut names = Vec::with_capacity(chat_ids.len());
            for chat_id in chat_ids {
                let Ok(jid) = chat_id.parse::<Jid>() else {
                    continue;
                };
                let jid = jid.to_non_ad();
                titles.forget(&jid);
                // The other party's side: a bare number names a person too.
                if let Some(name) = titles.name_of(&client, &jid, false).await {
                    names.push(pb::ChatNameEntry {
                        chat_id: chat_id.clone(),
                        name: Some(name),
                    });
                }
            }
            names
        })
    }
}
