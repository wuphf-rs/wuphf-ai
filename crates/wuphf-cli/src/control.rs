//! `/restart` and `/update` (plan 102): every attached part is told to
//! restart and re-execs itself, the core last; an update first installs the
//! newest release into the install directory. What the core expects back is
//! written to `restart.json` in the update state directory, so the core that
//! comes up reads it and tells the owner, through the notice targets, once
//! the parts are back (or which are not).

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wuphf_process::Image;
use wuphf_runtime::lifecycle::{Attendee, Lifecycle, Target};
use wuphf_runtime::owner_send::now_ms;
use wuphf_update::plan::Plan;
use wuphf_update::{PlanOptions, Updater};

mod pages;
#[cfg(test)]
mod tests;

pub(crate) use pages::{ControlPages, is_control_route};

/// The core, as a restart target names it (`/restart core`).
pub(crate) const CORE: &str = "core";
/// What the core expects back after a restart, in the update state dir.
const PENDING_FILE: &str = "restart.json";
/// A `restart.json` older than this is from another time: not reported.
const PENDING_TTL_MS: i64 = 10 * 60 * 1000;

/// Tells the owner, through the notice targets.
pub(crate) type Announce =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
/// Replaces the process with a fresh run; returns only on failure.
pub(crate) type Exec = Arc<dyn Fn(&Image) -> io::Error + Send + Sync>;

/// How long things wait.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// Before acting, so the reply to the command is out first; and between
    /// signalling the parts and the core's own exec, so the signals are.
    pub grace: Duration,
    /// How long the parts have to attend again.
    pub back_within: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(1),
            back_within: Duration::from_secs(60),
        }
    }
}

/// Restarts and updates for the panel's pages and commands.
pub(crate) struct Control {
    image: Option<Image>,
    version: String,
    lifecycle: Lifecycle,
    /// Why updates are off when they are.
    updater: Result<Arc<Updater>, String>,
    state_dir: PathBuf,
    announce: Announce,
    exec: Exec,
    timing: Timing,
    /// A restart or update is under way.
    busy: AtomicBool,
}

impl Control {
    /// `image` is the core's own (none: the core cannot restart itself);
    /// `version` what it runs.
    pub(crate) fn new(
        image: Option<Image>,
        version: impl Into<String>,
        lifecycle: Lifecycle,
        updater: Result<Arc<Updater>, String>,
        state_dir: PathBuf,
        announce: Announce,
    ) -> Self {
        Self {
            image,
            version: version.into(),
            lifecycle,
            updater,
            state_dir,
            announce,
            exec: Arc::new(Image::exec),
            timing: Timing::default(),
            busy: AtomicBool::new(false),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_exec(mut self, exec: Exec, timing: Timing) -> Self {
        self.exec = exec;
        self.timing = timing;
        self
    }

    pub(crate) fn lifecycle(&self) -> &Lifecycle {
        &self.lifecycle
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    fn core_binary(&self) -> String {
        self.image
            .as_ref()
            .map(Image::binary)
            .unwrap_or_else(|| "wuphf-server".into())
    }

    /// Restarts what `target` names; the reply says what restarts. Done in
    /// the background, after the reply.
    pub(crate) fn restart(self: &Arc<Self>, target: Target) -> Result<String, String> {
        let parts: Vec<Attendee> = self
            .lifecycle
            .attendees()
            .into_iter()
            .filter(|attendee| target.includes(&attendee.part, &attendee.binary))
            .collect();
        let core = target.includes(CORE, &self.core_binary());
        if parts.is_empty() && !core {
            return Err(format!(
                "No running part matches that. Running: {}.",
                self.running()
            ));
        }
        if core && self.image.is_none() {
            return Err("The core cannot restart itself: it did not record how it was started (see its log). Restart it by hand.".into());
        }
        self.claim()?;
        let pending = Pending {
            kind: Kind::Restart,
            requested_ms: now_ms(),
            after_seat: Some(self.lifecycle.next_seat()),
            core: core.then(|| Expected {
                part: CORE.into(),
                binary: self.core_binary(),
                version: None,
            }),
            parts: parts.iter().map(Expected::any_version).collect(),
        };
        let reply = format!(
            "🔄 Restarting {}. You get a message once {} back.",
            pending.names(),
            if pending.count() == 1 {
                "it is"
            } else {
                "they are"
            }
        );
        let control = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(control.timing.grace).await;
            control.carry_out(target, pending).await;
        });
        Ok(reply)
    }

    /// The updater, when this host can be updated.
    pub(crate) fn updater(&self) -> Result<&Arc<Updater>, String> {
        let updater = self.updater.as_ref().map_err(Clone::clone)?;
        match unwritable(updater.installer().install_dir()) {
            Some(reason) => Err(reason),
            None => Ok(updater),
        }
    }

    /// Installs the newest release and restarts everything; the reply says
    /// what is installed. The install runs in the background, after the
    /// reply; a failure is told to the owner.
    pub(crate) async fn update_now(self: &Arc<Self>) -> Result<String, String> {
        let updater = Arc::clone(self.updater()?);
        let plan = updater
            .plan(&PlanOptions::default())
            .await
            .map_err(|error| format!("Could not check for updates: {error}"))?;
        if !plan.has_updates() {
            return Ok(format!("✅ Nothing to update ({}).", releases(&plan)));
        }
        if self.image.is_none() {
            return Err("The core cannot restart itself: it did not record how it was started (see its log). Run wuphf-server update on the host.".into());
        }
        self.claim()?;
        let reply = format!(
            "⬆️ Installing {}. Every part restarts once it is in; you get a message when they are back.",
            releases(&plan)
        );
        let control = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(control.timing.grace).await;
            control.install_and_restart(&updater, &plan).await;
        });
        Ok(reply)
    }

    async fn install_and_restart(&self, updater: &Updater, plan: &Plan) {
        let progress = |step: &str| tracing::info!(step, "update");
        let applied = match updater.apply(plan, None, &progress).await {
            Ok(applied) => applied,
            Err(error) => {
                (self.announce)(format!(
                    "⚠️ The update failed: {error}. Nothing was restarted; everything still runs {}.",
                    self.version
                ))
                .await;
                self.release();
                return;
            }
        };
        let installed = |binary: &str| {
            applied
                .installed
                .iter()
                .find(|(name, _, _)| name == binary)
                .map(|(_, _, version)| version.clone())
        };
        let core_binary = self.core_binary();
        let pending = Pending {
            kind: Kind::Update,
            requested_ms: now_ms(),
            after_seat: Some(self.lifecycle.next_seat()),
            core: Some(Expected {
                part: CORE.into(),
                version: installed(&core_binary),
                binary: core_binary,
            }),
            parts: self
                .lifecycle
                .attendees()
                .iter()
                .map(|attendee| Expected {
                    part: attendee.part.clone(),
                    binary: attendee.binary.clone(),
                    version: installed(&attendee.binary),
                })
                .collect(),
        };
        self.carry_out(Target::All, pending).await;
    }

    /// Signals the parts, then re-execs the core when it is a target. Back
    /// here only when the core stays: the report then comes from this one.
    async fn carry_out(&self, target: Target, pending: Pending) {
        self.lifecycle.restart(&target);
        if pending.core.is_some()
            && let Some(image) = &self.image
        {
            if let Err(error) = pending.save(&self.state_dir) {
                tracing::warn!(%error, "could not record the restart; the owner hears nothing once it is back");
            }
            tokio::time::sleep(self.timing.grace).await;
            tracing::info!("re-executing the core");
            let error = (self.exec)(image);
            tracing::error!(%error, "could not re-execute the core; still running");
            let _ = std::fs::remove_file(self.state_dir.join(PENDING_FILE));
            (self.announce)(format!(
                "⚠️ The core could not restart ({error}); it keeps running {}.",
                self.version
            ))
            .await;
            let parts = Pending {
                core: None,
                ..pending
            };
            if !parts.parts.is_empty() {
                self.report(parts).await;
            }
        } else {
            self.report(pending).await;
        }
        self.release();
    }

    /// Tells the owner what came back, once everything expected is back or
    /// the parts' time is up.
    async fn report(&self, pending: Pending) {
        let back = self
            .lifecycle
            .wait_until(self.timing.back_within, |attendees| {
                pending
                    .parts
                    .iter()
                    .all(|expected| expected.is_back(attendees, pending.after_seat))
            })
            .await;
        let text = pending.summary(&back, &self.version, self.timing.back_within);
        (self.announce)(text).await;
    }

    /// After a start: the restart the previous run recorded, reported once
    /// its parts are back. In the background.
    pub(crate) fn report_previous(self: &Arc<Self>) {
        let path = self.state_dir.join(PENDING_FILE);
        let Ok(contents) = std::fs::read(&path) else {
            return;
        };
        let _ = std::fs::remove_file(&path);
        let pending: Pending = match serde_json::from_slice(&contents) {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "unreadable restart record; ignored");
                return;
            }
        };
        if now_ms() - pending.requested_ms > PENDING_TTL_MS {
            return;
        }
        let control = Arc::clone(self);
        tokio::spawn(async move { control.report(pending).await });
    }

    /// The running parts, for a reply that names none of them.
    fn running(&self) -> String {
        let mut names = vec![CORE.to_owned()];
        names.extend(
            self.lifecycle
                .attendees()
                .into_iter()
                .map(|attendee| attendee.part),
        );
        names.join(", ")
    }

    fn claim(&self) -> Result<(), String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            Err("A restart or update is already under way.".into())
        } else {
            Ok(())
        }
    }

    fn release(&self) {
        self.busy.store(false, Ordering::SeqCst);
    }
}

/// The newest release of each source that has updates (`wuphf 0.6.0`), or
/// of every source when none has.
fn releases(plan: &Plan) -> String {
    let with_updates = plan.has_updates();
    let names: Vec<String> = plan
        .sources
        .iter()
        .filter(|source| !with_updates || source.updates().next().is_some())
        .filter_map(|source| {
            let release = source.release()?;
            Some(format!("{} {}", source.source.name, release.version))
        })
        .collect();
    if names.is_empty() {
        "no release found".into()
    } else {
        names.join(", ")
    }
}

/// Why wuphf cannot replace its binaries in `dir`, when it cannot.
pub(crate) fn unwritable(dir: &Path) -> Option<String> {
    if dir.starts_with("/nix/store") {
        return Some(
            "This host runs wuphf from the Nix store: update it through its flake (nixos-rebuild). /restart works here."
                .into(),
        );
    }
    let probe = dir.join(format!(".wuphf-write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            None
        }
        Err(error) => Some(format!(
            "wuphf cannot write its binaries in {} ({error}). Update this host the way it was installed (a new image or package), or move the binaries to a folder the core's user owns (see deploy/systemd/README.md). /restart works here.",
            dir.display()
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Restart,
    Update,
}

/// A part a restart expects back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Expected {
    part: String,
    binary: String,
    /// The version it should come back on (an update installed it); any
    /// when none.
    version: Option<String>,
}

impl Expected {
    fn any_version(attendee: &Attendee) -> Self {
        Self {
            part: attendee.part.clone(),
            binary: attendee.binary.clone(),
            version: None,
        }
    }

    /// Its attendance since the restart, if it attended again: one from seat
    /// `after` on, or any (in a new core every attendance is new).
    fn back<'a>(&self, attendees: &'a [Attendee], after: Option<u64>) -> Option<&'a Attendee> {
        attendees.iter().rev().find(|attendee| {
            attendee.part == self.part
                && attendee.binary == self.binary
                && after.is_none_or(|after| attendee.seat >= after)
        })
    }

    fn is_back(&self, attendees: &[Attendee], after: Option<u64>) -> bool {
        self.back(attendees, after)
            .is_some_and(|attendee| self.on_version(&attendee.version))
    }

    fn on_version(&self, version: &str) -> bool {
        self.version
            .as_deref()
            .is_none_or(|expected| expected == version)
    }
}

/// What a restart expects back: `restart.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    kind: Kind,
    requested_ms: i64,
    /// The first seat of a part that attended again. Not in `restart.json`:
    /// seats start over in the core that reads it.
    #[serde(skip)]
    after_seat: Option<u64>,
    /// The core, when it restarts too.
    core: Option<Expected>,
    parts: Vec<Expected>,
}

impl Pending {
    fn save(&self, state_dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(state_dir)?;
        let path = state_dir.join(PENDING_FILE);
        let staging = state_dir.join(format!("{PENDING_FILE}.new"));
        std::fs::write(&staging, serde_json::to_vec(self)?)?;
        std::fs::rename(staging, path)
    }

    fn count(&self) -> usize {
        self.parts.len() + usize::from(self.core.is_some())
    }

    /// What restarts, as the reply names it.
    fn names(&self) -> String {
        let mut names: Vec<&str> = self.parts.iter().map(|part| part.part.as_str()).collect();
        if self.core.is_some() {
            names.push("the core");
        }
        match names.as_slice() {
            [] => "nothing".into(),
            [one] => (*one).into(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    }

    /// The owner's message: what is back, on what, and what is not.
    fn summary(&self, attendees: &[Attendee], core_version: &str, waited: Duration) -> String {
        let mut back = Vec::new();
        let mut stale = Vec::new();
        let mut missing = Vec::new();
        if let Some(core) = &self.core {
            if core.on_version(core_version) {
                back.push(format!("core {core_version}"));
            } else {
                stale.push(format!("core ({core_version})"));
            }
        }
        for part in &self.parts {
            match part.back(attendees, self.after_seat) {
                Some(attendee) if part.on_version(&attendee.version) => {
                    back.push(format!("{} {}", part.part, attendee.version));
                }
                Some(attendee) => stale.push(format!("{} ({})", part.part, attendee.version)),
                None => missing.push(format!("{} ({})", part.part, part.binary)),
            }
        }
        let mut text = match self.kind {
            Kind::Restart => "🔄 Restarted.".to_owned(),
            Kind::Update => "⬆️ Updated.".to_owned(),
        };
        if !back.is_empty() {
            text.push_str(&format!("\n✅ Back: {}.", back.join(", ")));
        }
        if !stale.is_empty() {
            text.push_str(&format!(
                "\n⚠️ Still on an older version: {}.",
                stale.join(", ")
            ));
        }
        if !missing.is_empty() {
            text.push_str(&format!(
                "\n⚠️ Not back within {} s: {}. Restart them by hand.",
                waited.as_secs(),
                missing.join(", ")
            ));
        }
        text
    }
}
