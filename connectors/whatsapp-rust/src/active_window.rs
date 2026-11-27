//! Presence around the owner's sends (plan 087 phase 4), as the Go
//! connector's `activeWindow`. The session stays offline (so the phone gets
//! its notifications; see `presence.rs`) until a send whose dispatch carries
//! a presence hint: then it goes online and stays online until the hint's
//! window after its latest such send. Typing itself goes through
//! [`crate::wa_client::WaClient::chat_presence`]; this keeps the window and
//! the burst rule. The core decides when and how long.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use wuphf_connector::commands::BoxFuture;
use wuphf_proto::connector as pb;

/// How soon after typing in a chat another send there skips the typing: a
/// burst types once, so the messages queued behind it are not each held up.
const BURST_GAP: Duration = Duration::from_secs(15);

/// Takes the session online (`true`) or offline.
pub type SetOnline = Arc<dyn Fn(bool) -> BoxFuture<'static, ()> + Send + Sync>;

pub struct ActiveWindow {
    set_online: SetOnline,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    online: bool,
    until: Option<Instant>,
    typed: HashMap<String, Instant>,
}

impl ActiveWindow {
    pub fn new(set_online: SetOnline) -> Arc<Self> {
        Arc::new(Self {
            set_online,
            state: Mutex::new(State::default()),
        })
    }

    /// Extend the window for a send to `chat` as `hint` says (going online
    /// when offline), and say whether the send types first: it has a typing
    /// time, and no send to `chat` typed within [`BURST_GAP`].
    pub async fn begin(self: &Arc<Self>, chat: &str, hint: &pb::PresenceHint) -> bool {
        let now = Instant::now();
        let mut go_online = false;
        let types = {
            let mut state = self.state.lock().unwrap();
            if let Some(active) = hint.active_ms.filter(|&ms| ms > 0) {
                let until = now + Duration::from_millis(u64::from(active));
                state.until = Some(state.until.map_or(until, |known| known.max(until)));
                go_online = !state.online;
                state.online = true;
                self.expire_at(until);
            }
            let typing = hint.typing_ms.is_some_and(|ms| ms > 0);
            let burst = state
                .typed
                .get(chat)
                .is_some_and(|last| now.duration_since(*last) < BURST_GAP);
            if typing && !burst {
                state.typed.insert(chat.to_owned(), now);
            }
            typing && !burst
        };
        if go_online {
            (self.set_online)(true).await;
        }
        types
    }

    /// Go offline at `at` unless a later send has extended the window.
    fn expire_at(self: &Arc<Self>, at: Instant) {
        let window = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(at).await;
            let go_offline = {
                let mut state = window.state.lock().unwrap();
                let passed = state.until.is_some_and(|until| Instant::now() >= until);
                if passed && state.online {
                    state.online = false;
                    true
                } else {
                    false
                }
            };
            if go_offline {
                (window.set_online)(false).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> (SetOnline, Arc<Mutex<Vec<bool>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        let set_online: SetOnline = Arc::new(move |online| {
            seen.lock().unwrap().push(online);
            Box::pin(async {})
        });
        (set_online, calls)
    }

    fn hint(typing_ms: Option<u32>, active_ms: Option<u32>) -> pb::PresenceHint {
        pb::PresenceHint {
            typing_ms,
            recording: false,
            active_ms,
            watch_ms: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_types_once_and_the_window_ends_after_the_last_send() {
        let (set_online, calls) = recorder();
        let window = ActiveWindow::new(set_online);
        let sent = hint(Some(1_000), Some(60_000));

        assert!(window.begin("1@g.us", &sent).await);
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(!window.begin("1@g.us", &sent).await, "a burst typed again");
        assert!(window.begin("2@g.us", &sent).await, "another chat types");
        assert_eq!(*calls.lock().unwrap(), [true]);

        // Inside the extended window: still online.
        tokio::time::sleep(Duration::from_secs(58)).await;
        assert_eq!(*calls.lock().unwrap(), [true]);
        // Past it: offline, once.
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(*calls.lock().unwrap(), [true, false]);

        // No typing time: nothing to type.
        assert!(!window.begin("3@g.us", &hint(None, Some(1_000))).await);
    }
}
