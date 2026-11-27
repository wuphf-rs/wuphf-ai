//! Marking a chat read (plan 087 phase 4b), as the Go connector's
//! `unread.go`. The core decides when; the connector remembers the incoming
//! messages of each chat it has not marked yet, because it received them, and
//! receipts those. whatsapp-rust sends `read-self` instead of `read` in a DM
//! while the account's read receipts are off, so the senders see it only when
//! the owner's privacy lets them.

use std::collections::HashMap;
use std::sync::Mutex;

use whatsapp_rust::Jid;

/// What one chat remembers: older messages fall off, and the newest are what
/// WhatsApp needs to show the chat read.
const PER_CHAT: usize = 200;

/// The incoming messages of each chat, by the chat id the core addresses it
/// with, until the chat is marked read. In memory: a restart forgets them.
#[derive(Default)]
pub struct UnreadLog {
    chats: Mutex<HashMap<String, Vec<(Jid, String)>>>,
}

impl UnreadLog {
    /// Remember an incoming message `id` from `sender` in `chat`.
    pub fn add(&self, chat: &str, sender: Jid, id: String) {
        let mut chats = self.chats.lock().unwrap();
        let messages = chats.entry(chat.to_owned()).or_default();
        messages.push((sender, id));
        if messages.len() > PER_CHAT {
            let extra = messages.len() - PER_CHAT;
            messages.drain(..extra);
        }
    }

    /// `chat`'s unread messages, grouped by sender in arrival order, and
    /// forgotten.
    pub fn take(&self, chat: &str) -> Vec<(Jid, Vec<String>)> {
        let messages = self.chats.lock().unwrap().remove(chat).unwrap_or_default();
        let mut grouped: Vec<(Jid, Vec<String>)> = Vec::new();
        for (sender, id) in messages {
            match grouped.iter_mut().find(|(known, _)| *known == sender) {
                Some((_, ids)) => ids.push(id),
                None => grouped.push((sender, vec![id])),
            }
        }
        grouped
    }

    /// Put back what a failed receipt did not mark, for the redelivery.
    pub fn restore(&self, chat: &str, unread: Vec<(Jid, Vec<String>)>) {
        for (sender, ids) in unread {
            for id in ids {
                self.add(chat, sender.clone(), id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chats_unread_is_grouped_by_sender_and_taken_once() {
        let log = UnreadLog::default();
        let alice: Jid = "1555@s.whatsapp.net".parse().unwrap();
        let bob: Jid = "1666@s.whatsapp.net".parse().unwrap();
        log.add("g", alice.clone(), "a1".into());
        log.add("g", bob.clone(), "b1".into());
        log.add("g", alice.clone(), "a2".into());
        log.add("other", bob.clone(), "x1".into());
        assert_eq!(
            log.take("g"),
            [
                (alice.clone(), vec!["a1".to_owned(), "a2".to_owned()]),
                (bob.clone(), vec!["b1".to_owned()]),
            ]
        );
        assert!(log.take("g").is_empty());
        assert_eq!(log.take("other").len(), 1);

        for i in 0..PER_CHAT + 3 {
            log.add("busy", alice.clone(), i.to_string());
        }
        assert_eq!(log.take("busy")[0].1.len(), PER_CHAT);
    }
}
