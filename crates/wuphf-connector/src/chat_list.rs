//! The account's chats (plan 088): every chat the connector's account can
//! see, mirrored or not, so the settings panel's pickers offer them all. The
//! session client asks after each registration and sends the list as
//! `ChatListEvent` pages; the core keeps it and forgets the chats a new list
//! leaves out.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tracing::{info, warn};
use wuphf_proto::connector as pb;

use crate::commands::BoxFuture;

/// What lists the account's chats.
pub trait ChatLister: Send + Sync + 'static {
    /// The account's chats. An error while the account cannot be read yet
    /// (not connected, not logged in) makes the client ask again later; an
    /// empty list means the account has no chats, and the core forgets every
    /// chat it knew.
    fn list_chats(&self) -> BoxFuture<'_, Result<Vec<pb::ListedChat>, String>>;
}

/// How many chats one `ChatListEvent` carries.
const PAGE_SIZE: usize = 500;

/// The first wait before asking again after an error; it doubles up to
/// [`MAX_RETRY`].
pub(crate) const FIRST_RETRY: Duration = Duration::from_secs(30);
const MAX_RETRY: Duration = Duration::from_secs(600);

/// The frame reporting chats the account gained since its last full list (a
/// group joined, a new direct chat); it forgets nothing.
pub fn chats_added(chats: Vec<pb::ListedChat>) -> pb::ClientFrame {
    frame(pb::ChatListEvent {
        chats,
        ..Default::default()
    })
}

fn frame(event: pb::ChatListEvent) -> pb::ClientFrame {
    pb::ClientFrame {
        body: Some(pb::client_frame::Body::ChatList(event)),
    }
}

/// A full list as pages sharing `list_id`, the last marked; no chats is one
/// empty last page.
fn pages(chats: Vec<pb::ListedChat>, list_id: &str) -> Vec<pb::ClientFrame> {
    if chats.is_empty() {
        return vec![frame(pb::ChatListEvent {
            chats,
            list_id: list_id.to_owned(),
            last: true,
        })];
    }
    let count = chats.len().div_ceil(PAGE_SIZE);
    let mut chats = chats.into_iter();
    (0..count)
        .map(|page| {
            frame(pb::ChatListEvent {
                chats: chats.by_ref().take(PAGE_SIZE).collect(),
                list_id: list_id.to_owned(),
                last: page + 1 == count,
            })
        })
        .collect()
}

/// Ask `lister` until it answers, then write the pages to `outbound`. After an
/// error, wait `wait`, doubling up to [`MAX_RETRY`]. The caller aborts the
/// task when the session ends.
pub(crate) async fn send(
    lister: &dyn ChatLister,
    outbound: &mpsc::Sender<pb::ClientFrame>,
    mut wait: Duration,
) {
    loop {
        match lister.list_chats().await {
            Ok(chats) => {
                let count = chats.len();
                let list_id = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|now| now.as_nanos())
                    .unwrap_or_default()
                    .to_string();
                for page in pages(chats, &list_id) {
                    if outbound.send(page).await.is_err() {
                        return;
                    }
                }
                info!(chats = count, "chat list sent to core");
                return;
            }
            Err(error) => {
                warn!(%error, retry_in = ?wait, "could not list the account's chats");
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(MAX_RETRY);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn chats(n: usize) -> Vec<pb::ListedChat> {
        (0..n)
            .map(|i| pb::ListedChat {
                chat_id: format!("{i}@g.us"),
                name: Some(pb::ChatName {
                    kind: pb::ChatKind::Group.into(),
                    ..pb::ChatName::default()
                }),
            })
            .collect()
    }

    fn event(frame: &pb::ClientFrame) -> &pb::ChatListEvent {
        match &frame.body {
            Some(pb::client_frame::Body::ChatList(event)) => event,
            other => panic!("not a chat list: {other:?}"),
        }
    }

    #[test]
    fn a_full_list_is_paged_under_one_list_id() {
        let frames = pages(chats(2 * PAGE_SIZE + 1), "l1");
        let events: Vec<_> = frames.iter().map(event).collect();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|event| event.list_id == "l1"));
        assert_eq!(
            events.iter().map(|event| event.last).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(
            events.iter().map(|event| event.chats.len()).sum::<usize>(),
            2 * PAGE_SIZE + 1
        );

        // No chats is one empty last page, which forgets every chat.
        let empty = pages(Vec::new(), "l2");
        assert_eq!(empty.len(), 1);
        assert!(event(&empty[0]).last && event(&empty[0]).chats.is_empty());
    }

    #[test]
    fn chats_added_carry_no_list_id() {
        let added = chats_added(chats(1));
        let event = event(&added);
        assert!(event.list_id.is_empty() && !event.last);
    }

    /// Fails `failures` times, then lists one chat.
    struct Flaky {
        failures: usize,
        calls: AtomicUsize,
    }

    impl ChatLister for Flaky {
        fn list_chats(&self) -> BoxFuture<'_, Result<Vec<pb::ListedChat>, String>> {
            Box::pin(async move {
                if self.calls.fetch_add(1, Ordering::SeqCst) < self.failures {
                    Err("not connected yet".into())
                } else {
                    Ok(chats(1))
                }
            })
        }
    }

    #[tokio::test]
    async fn the_list_is_asked_again_until_it_answers() {
        let lister = Flaky {
            failures: 2,
            calls: AtomicUsize::new(0),
        };
        let (tx, mut rx) = mpsc::channel(4);
        send(&lister, &tx, Duration::from_millis(1)).await;
        assert_eq!(lister.calls.load(Ordering::SeqCst), 3);
        let page = rx.recv().await.unwrap();
        assert!(event(&page).last && !event(&page).list_id.is_empty());
    }
}
