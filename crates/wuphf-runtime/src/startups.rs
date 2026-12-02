//! Startup notices: the owner is told, through the notice targets, each time
//! the core starts and each time a connector or function provider connects
//! to it (every reconnect included), so a restart or a deploy is seen to
//! have come up. `notices.startups` turns them off, read at each notice.
//!
//! Whoever sees something start reports it with [`StartupNotices::report`],
//! which never blocks; one task words and sends the notices in report order.
//! A notice is an ordinary durable owner message: one reported before its
//! target's connector is up (the core's own) is delivered once it connects.

use crate::OwnerMessageSender;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wuphf_model::ConnectorId;
use wuphf_storage::Storage;

/// Something that started, as the owner is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    /// The core is up and listening.
    Core { version: String },
    /// A connector's session registered with the core.
    Connector(ConnectorId),
    /// A function provider's session registered with the core.
    Provider(String),
}

impl Started {
    /// The notice the owner reads.
    pub fn text(&self) -> String {
        match self {
            Started::Core { version } => format!("🟢 wuphf core {version} started"),
            Started::Connector(id) => format!("🔌 {} connected", id.0),
            Started::Provider(id) => format!("🧩 Provider {id} connected"),
        }
    }
}

/// Where starts are reported. Cheap to clone; reports made after the
/// notices' task has stopped are dropped.
#[derive(Clone, Debug)]
pub struct StartupNotices {
    reports: mpsc::UnboundedSender<Started>,
}

impl StartupNotices {
    /// Start the task that tells the owner of each report through `sender`,
    /// while `enabled` says so.
    pub fn spawn<S: Storage>(
        sender: OwnerMessageSender<S>,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> (Self, JoinHandle<()>) {
        let (reports, mut received) = mpsc::unbounded_channel::<Started>();
        let task = tokio::spawn(async move {
            while let Some(started) = received.recv().await {
                if !enabled() {
                    continue;
                }
                let text = started.text();
                if let Err(error) = sender.announce(&text).await {
                    tracing::warn!(%error, text, "could not send a startup notice");
                }
            }
        });
        (Self { reports }, task)
    }

    /// Reports straight to a receiver, for tests of who reports.
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, mpsc::UnboundedReceiver<Started>) {
        let (reports, received) = mpsc::unbounded_channel();
        (Self { reports }, received)
    }

    /// Report that something started.
    pub fn report(&self, started: Started) {
        let _ = self.reports.send(started);
    }
}

#[cfg(test)]
mod tests;
