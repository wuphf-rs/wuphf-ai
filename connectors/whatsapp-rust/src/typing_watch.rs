//! Their typing in the mirror (plan 087 phase 4c), as the Go connector's
//! `typingWatch`. A send whose presence hint carries `watch_ms` starts
//! watching its chat's typing for that long: a direct chat is subscribed to
//! (WhatsApp tells a client a contact's typing only then; a group's comes to
//! an online client unasked), and the chat's typing is reported to the core
//! while the watch lasts. The core decides where it shows; the session is
//! online for the same window (`active_window.rs`), without which WhatsApp
//! sends none.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::warn;
use whatsapp_rust::client::Client;
use whatsapp_rust::types::events::{ChatPresenceUpdate, Event};
use whatsapp_rust::types::presence::{ChatPresence, ChatPresenceMedia};
use whatsapp_rust::{Jid, Server};
use wuphf_connector::commands::BoxFuture;
use wuphf_proto::connector as pb;

use crate::identity::Identity;
use crate::normalize::frame;

/// Subscribes to a direct chat's presence; failures are the caller's to log.
pub type Subscribe = Arc<dyn Fn(Jid) -> BoxFuture<'static, ()> + Send + Sync>;

/// The chats whose typing is reported, each until an instant.
pub struct TypingWatch {
    subscribe: Subscribe,
    until: Mutex<HashMap<String, Instant>>,
}

impl TypingWatch {
    pub fn new(subscribe: Subscribe) -> Arc<Self> {
        Arc::new(Self {
            subscribe,
            until: Mutex::default(),
        })
    }

    /// Report `chat_id`'s typing for `watch` from now, subscribing to `chat`
    /// (the address the send used) when it is a direct chat not already
    /// watched.
    pub async fn watch(&self, chat_id: &str, chat: &Jid, watch: Duration) {
        if watch.is_zero() {
            return;
        }
        let now = Instant::now();
        let watched = {
            let mut until = self.until.lock().unwrap();
            until.retain(|_, until| *until > now);
            let watched = until.contains_key(chat_id);
            let next = now + watch;
            let entry = until.entry(chat_id.to_owned()).or_insert(next);
            *entry = (*entry).max(next);
            watched
        };
        if !watched && chat.server != Server::Group {
            (self.subscribe)(chat.clone()).await;
        }
    }

    /// Whether `chat_id`'s typing is reported now.
    pub fn watching(&self, chat_id: &str) -> bool {
        self.until
            .lock()
            .unwrap()
            .get(chat_id)
            .is_some_and(|until| *until > Instant::now())
    }
}

/// The event for `update` under the chat's and the actor's canonical ids.
pub fn presence_event(
    update: &ChatPresenceUpdate,
    chat: &str,
    actor: &str,
) -> pb::ChatPresenceEvent {
    let activity = match (update.state, update.media) {
        (ChatPresence::Composing, ChatPresenceMedia::Audio) => pb::ChatActivity::Recording,
        (ChatPresence::Composing, ChatPresenceMedia::Text) => pb::ChatActivity::Typing,
        (ChatPresence::Paused, _) => pb::ChatActivity::Stopped,
    };
    pb::ChatPresenceEvent {
        chat_id: chat.to_owned(),
        thread_id: None,
        actor: actor.to_owned(),
        activity: activity.into(),
        from_me: update.source.is_from_me,
    }
}

/// Reports the typing in watched chats on the connector's input channel.
#[derive(Clone)]
pub struct ChatTyping {
    inputs: mpsc::Sender<pb::ClientFrame>,
    identity: Arc<Identity>,
    watch: Arc<TypingWatch>,
}

impl ChatTyping {
    pub fn new(
        inputs: mpsc::Sender<pb::ClientFrame>,
        identity: Arc<Identity>,
        watch: Arc<TypingWatch>,
    ) -> Self {
        Self {
            inputs,
            identity,
            watch,
        }
    }

    /// An event handler, so awaiting the input channel is safe here.
    pub async fn handle(&self, event: Arc<Event>, client: &Client) {
        let Event::ChatPresence(update) = &*event else {
            return;
        };
        let chat = self
            .identity
            .canonical_id(client, &update.source.chat)
            .await;
        if !self.watch.watching(&chat) {
            return;
        }
        let actor = self
            .identity
            .canonical_id(client, &update.source.sender)
            .await;
        let event = presence_event(update, &chat, &actor);
        if self
            .inputs
            .send(frame(pb::client_frame::Body::ChatPresence(event)))
            .await
            .is_err()
        {
            warn!("the core session ended before a chat's typing was reported");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> (Subscribe, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        let subscribe: Subscribe = Arc::new(move |chat: Jid| {
            seen.lock().unwrap().push(chat.to_string());
            Box::pin(async {})
        });
        (subscribe, calls)
    }

    /// Plan 087 phase 4c: a direct chat is subscribed to once while
    /// watched, a group never; a watch ends after its time.
    #[tokio::test(start_paused = true)]
    async fn a_watch_subscribes_a_direct_chat_once_and_ends() {
        let (subscribe, calls) = recorder();
        let watch = TypingWatch::new(subscribe);
        let alice: Jid = "15550001@s.whatsapp.net".parse().unwrap();
        let family: Jid = "120363001@g.us".parse().unwrap();
        let minute = Duration::from_secs(60);

        watch.watch(&alice.to_string(), &alice, minute).await;
        watch.watch(&alice.to_string(), &alice, minute).await;
        watch.watch(&family.to_string(), &family, minute).await;
        watch.watch("off", &alice, Duration::ZERO).await;
        assert_eq!(*calls.lock().unwrap(), [alice.to_string()]);
        assert!(watch.watching(&alice.to_string()));
        assert!(watch.watching(&family.to_string()));
        assert!(!watch.watching("off"));

        tokio::time::advance(2 * minute).await;
        assert!(!watch.watching(&alice.to_string()));
        watch.watch(&alice.to_string(), &alice, minute).await;
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    /// Composing is typing (recording for a voice message), paused stopped.
    #[test]
    fn chat_presence_maps_to_its_activity() {
        let update = |state, media| {
            ChatPresenceUpdate::builder()
                .source(whatsapp_rust::types::message::MessageSource::default())
                .state(state)
                .media(media)
                .build()
        };
        for (state, media, activity) in [
            (
                ChatPresence::Composing,
                ChatPresenceMedia::Text,
                pb::ChatActivity::Typing,
            ),
            (
                ChatPresence::Composing,
                ChatPresenceMedia::Audio,
                pb::ChatActivity::Recording,
            ),
            (
                ChatPresence::Paused,
                ChatPresenceMedia::Text,
                pb::ChatActivity::Stopped,
            ),
        ] {
            let event = presence_event(&update(state, media), "g@g.us", "a@s.whatsapp.net");
            assert_eq!(event.activity, i32::from(activity));
            assert_eq!(event.chat_id, "g@g.us");
            assert_eq!(event.actor, "a@s.whatsapp.net");
            assert!(!event.from_me);
        }
    }
}
