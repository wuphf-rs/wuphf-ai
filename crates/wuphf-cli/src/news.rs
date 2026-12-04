//! The project's own news for the owner (plan 097), through the notice chats:
//! the release notes built into this binary, once at start, and the
//! developer's notices, polled from their signed feed. What to say is
//! decided in `wuphf_update::news`; this module reads and records what was
//! told (`AnnouncementLog`) and sends.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use tokio::task::JoinHandle;
use wuphf_runtime::owner_send::OwnerMessageSender;
use wuphf_settings::SettingsStore;
use wuphf_storage::{AnnouncementLog, Storage};
use wuphf_update::Version;
use wuphf_update::http::{Client, Fetch};
use wuphf_update::news::{Feed, History, ReleaseNote, decide_release_notes, release_notes};
use wuphf_update::source::WUPHF_PUBLIC_KEY;

/// The first read of the developer's feed waits this long after start, so
/// the connectors are up to deliver what it brings.
const FIRST_FEED_READ: Duration = Duration::from_secs(2 * 60);
/// Then the feed is read this often.
const FEED_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Sends one notice to the owner.
pub(crate) trait Tell: Send + Sync {
    fn tell(&self, text: &str) -> impl Future<Output = Result<()>> + Send;
}

impl<S: Storage> Tell for OwnerMessageSender<S> {
    async fn tell(&self, text: &str) -> Result<()> {
        self.announce(text).await?;
        Ok(())
    }
}

/// Send the release notes this start owes the owner, in the background.
/// `enabled` is `notices.release_notes` at start.
pub(crate) fn spawn_release_notes<S, T>(storage: Arc<S>, teller: T, enabled: bool) -> JoinHandle<()>
where
    S: Storage + AnnouncementLog,
    T: Tell + 'static,
{
    tokio::spawn(async move {
        let current = current_version();
        match send_release_notes(&*storage, &teller, &release_notes(), &current, enabled).await {
            Ok(0) => {}
            Ok(sent) => tracing::info!(sent, "told the owner what changed in this release"),
            Err(error) => tracing::warn!(%error, "could not send the release notes"),
        }
    })
}

/// Send the notes of `notes` the owner was not told yet (see
/// [`decide_release_notes`]), recording each; returns how many were sent.
/// A note is recorded only once sent, so one that fails is tried again at
/// the next start.
pub(crate) async fn send_release_notes<S, T>(
    storage: &S,
    teller: &T,
    notes: &[ReleaseNote],
    current: &Version,
    enabled: bool,
) -> Result<usize>
where
    S: Storage + AnnouncementLog,
    T: Tell,
{
    let announced = storage.announced_ids().await?;
    let history = History::of(&announced, storage.has_conversations().await?);
    let decision = decide_release_notes(notes, current, history, &announced, enabled);
    let quiet = decision
        .quiet
        .iter()
        .map(ReleaseNote::id)
        .collect::<Vec<_>>();
    storage.record_announced(&quiet, now_ms()).await?;
    for note in &decision.send {
        teller.tell(&note.message()).await?;
        storage.record_announced(&[note.id()], now_ms()).await?;
    }
    Ok(decision.send.len())
}

/// Read the developer's feed now and then, while `notices.developer` is on,
/// and relay each notice for this version once.
pub(crate) fn spawn_developer_notices<S, T>(
    storage: Arc<S>,
    teller: T,
    settings: Arc<SettingsStore>,
) -> JoinHandle<()>
where
    S: AnnouncementLog,
    T: Tell + 'static,
{
    tokio::spawn(async move {
        let http = match Client::new() {
            Ok(http) => http,
            Err(error) => {
                tracing::warn!(%error, "developer notices are off: no HTTP client");
                return;
            }
        };
        let current = current_version();
        tokio::time::sleep(FIRST_FEED_READ).await;
        loop {
            let snapshot = settings.current();
            let config = &snapshot.config;
            if config.notices.developer {
                let key = config
                    .updates
                    .wuphf
                    .public_key
                    .as_deref()
                    .unwrap_or(WUPHF_PUBLIC_KEY);
                match relay_notices(
                    &*storage,
                    &teller,
                    &http,
                    &config.notices.feed_url,
                    key,
                    &current,
                )
                .await
                {
                    Ok(0) => {}
                    Ok(sent) => tracing::info!(sent, "relayed the developer's notices"),
                    Err(error) => tracing::warn!(%error, "could not read the developer's notices"),
                }
            }
            tokio::time::sleep(FEED_EVERY).await;
        }
    })
}

/// Fetch and check the feed at `url`, then send the notices due for
/// `current`, recording each once sent; returns how many were sent.
pub(crate) async fn relay_notices<S, T>(
    storage: &S,
    teller: &T,
    http: &dyn Fetch,
    url: &str,
    public_key: &str,
    current: &Version,
) -> Result<usize>
where
    S: AnnouncementLog,
    T: Tell,
{
    let feed = Feed::fetch(http, url, public_key)
        .await
        .with_context(|| format!("the feed at {url}"))?;
    let announced = storage.announced_ids().await?;
    let due = feed.due(current, &announced);
    for notice in &due {
        teller.tell(&notice.message()).await?;
        storage.record_announced(&[notice.key()], now_ms()).await?;
    }
    Ok(due.len())
}

fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate's version is semver")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
