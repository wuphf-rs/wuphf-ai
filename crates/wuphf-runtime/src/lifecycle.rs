//! The core's line to every running part (plan 102): who is attached and at
//! what version, and a `Restart` down the stream of each part a restart
//! targets. The parts re-exec themselves; a part attending again is the
//! answer.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio_stream::Stream;
use tonic::{Request, Response, Status};
use wuphf_proto::connector as pb;
use wuphf_proto::connector::lifecycle_transport_server::LifecycleTransport;

use crate::owner_send::now_ms;

/// Signals waiting for a part that is not reading them: a restart is one
/// signal, so this never fills in practice.
const SIGNAL_QUEUE: usize = 4;

/// A running part attached to the core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attendee {
    /// Its binary's file name (`wuphf-telegram`).
    pub binary: String,
    /// What its `--version` says.
    pub version: String,
    /// The connector, provider or plugin id it runs as.
    pub part: String,
    /// When it attached (Unix ms).
    pub since_ms: i64,
    /// This attendance's number: a later attendance has a larger one, within
    /// one run of the core (see [`Lifecycle::next_seat`]).
    pub seat: u64,
}

/// Which parts a restart is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Every part, and the core.
    All,
    /// The parts whose id or binary contains this, ignoring case
    /// (`/restart telegram`).
    Matching(String),
    /// The part with exactly this id (a button on the restart page).
    Part(String),
}

impl Target {
    /// The target `/restart <rest>` names: everything when `rest` is empty.
    pub fn parse(rest: &str) -> Self {
        match rest.trim() {
            "" => Self::All,
            query => Self::Matching(query.to_lowercase()),
        }
    }

    /// Whether the part `part` running `binary` is one of the targets.
    pub fn includes(&self, part: &str, binary: &str) -> bool {
        match self {
            Self::All => true,
            Self::Matching(query) => {
                part.to_lowercase().contains(query) || binary.to_lowercase().contains(query)
            }
            Self::Part(id) => part == id,
        }
    }
}

struct Seat {
    attendee: Attendee,
    signals: mpsc::Sender<pb::LifecycleSignal>,
}

#[derive(Default)]
struct Seats {
    next: u64,
    taken: BTreeMap<u64, Seat>,
}

/// The attached parts. Cheap to clone: every clone is the same set.
#[derive(Clone)]
pub struct Lifecycle {
    seats: Arc<Mutex<Seats>>,
    /// Bumped on every attach and leave, for [`Lifecycle::wait_until`].
    changed: watch::Sender<u64>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            seats: Arc::default(),
            changed: watch::Sender::new(0),
        }
    }
}

impl Lifecycle {
    /// Every attached part, oldest first.
    pub fn attendees(&self) -> Vec<Attendee> {
        let seats = self.seats.lock().expect("lifecycle seats");
        seats
            .taken
            .values()
            .map(|seat| seat.attendee.clone())
            .collect()
    }

    /// The seat the next attendance gets: every attendance from now on has
    /// at least this one, so it tells a part that attended again from the
    /// attendance it had.
    pub fn next_seat(&self) -> u64 {
        self.seats.lock().expect("lifecycle seats").next
    }

    /// Sends `Restart` to every attached part `target` includes; they are
    /// returned.
    pub fn restart(&self, target: &Target) -> Vec<Attendee> {
        let seats = self.seats.lock().expect("lifecycle seats");
        seats
            .taken
            .values()
            .filter(|seat| target.includes(&seat.attendee.part, &seat.attendee.binary))
            .filter(|seat| {
                let restart = pb::LifecycleSignal {
                    body: Some(pb::lifecycle_signal::Body::Restart(pb::Restart {})),
                };
                seat.signals.try_send(restart).is_ok()
            })
            .map(|seat| seat.attendee.clone())
            .collect()
    }

    /// The attached parts once `done` holds for them, or when `timeout`
    /// passes.
    pub async fn wait_until(
        &self,
        timeout: Duration,
        done: impl Fn(&[Attendee]) -> bool,
    ) -> Vec<Attendee> {
        let mut changes = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            changes.borrow_and_update();
            let attendees = self.attendees();
            if done(&attendees) {
                return attendees;
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => continue,
                _ => return self.attendees(),
            }
        }
    }

    fn attend(&self, attendee: Attendee) -> (u64, mpsc::Receiver<pb::LifecycleSignal>) {
        let (signals, receiver) = mpsc::channel(SIGNAL_QUEUE);
        let id = {
            let mut seats = self.seats.lock().expect("lifecycle seats");
            let id = seats.next;
            seats.next += 1;
            let attendee = Attendee {
                seat: id,
                ..attendee
            };
            seats.taken.insert(id, Seat { attendee, signals });
            id
        };
        self.changed.send_modify(|count| *count += 1);
        (id, receiver)
    }

    fn leave(&self, id: u64) {
        let left = self
            .seats
            .lock()
            .expect("lifecycle seats")
            .taken
            .remove(&id);
        if let Some(seat) = left {
            tracing::info!(
                binary = %seat.attendee.binary,
                part = %seat.attendee.part,
                "part detached"
            );
            self.changed.send_modify(|count| *count += 1);
        }
    }
}

/// `LifecycleTransport` over the attached parts.
pub struct GrpcLifecycleService {
    lifecycle: Lifecycle,
}

impl GrpcLifecycleService {
    pub fn new(lifecycle: Lifecycle) -> Self {
        Self { lifecycle }
    }
}

#[tonic::async_trait]
impl LifecycleTransport for GrpcLifecycleService {
    type AttendStream = Attendance;

    async fn attend(
        &self,
        request: Request<pb::AttendRequest>,
    ) -> Result<Response<Self::AttendStream>, Status> {
        let request = request.into_inner();
        if request.binary.trim().is_empty() {
            return Err(Status::invalid_argument("binary is required"));
        }
        tracing::info!(
            binary = %request.binary,
            part = %request.part,
            version = %request.version,
            "part attached"
        );
        let (id, signals) = self.lifecycle.attend(Attendee {
            binary: request.binary,
            version: request.version,
            part: request.part,
            since_ms: now_ms(),
            seat: 0,
        });
        Ok(Response::new(Attendance {
            signals,
            _leave: Leave {
                lifecycle: self.lifecycle.clone(),
                id,
            },
        }))
    }
}

/// A part's stream of signals; dropping it (the part went away) detaches it.
pub struct Attendance {
    signals: mpsc::Receiver<pb::LifecycleSignal>,
    _leave: Leave,
}

impl Stream for Attendance {
    type Item = Result<pb::LifecycleSignal, Status>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut()
            .signals
            .poll_recv(context)
            .map(|signal| signal.map(Ok))
    }
}

struct Leave {
    lifecycle: Lifecycle,
    id: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.lifecycle.leave(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_stream::StreamExt;

    fn request(binary: &str, part: &str) -> Request<pb::AttendRequest> {
        Request::new(pb::AttendRequest {
            binary: binary.into(),
            version: "0.6.0".into(),
            part: part.into(),
        })
    }

    async fn attend(service: &GrpcLifecycleService, binary: &str, part: &str) -> Attendance {
        service
            .attend(request(binary, part))
            .await
            .unwrap()
            .into_inner()
    }

    fn is_restart(signal: Option<Result<pb::LifecycleSignal, Status>>) -> bool {
        matches!(
            signal,
            Some(Ok(pb::LifecycleSignal {
                body: Some(pb::lifecycle_signal::Body::Restart(_))
            }))
        )
    }

    #[tokio::test]
    async fn a_part_is_attached_while_its_stream_lives() {
        let lifecycle = Lifecycle::default();
        let service = GrpcLifecycleService::new(lifecycle.clone());
        let stream = attend(&service, "wuphf-telegram", "telegram-main").await;
        let attendees = lifecycle.attendees();
        assert_eq!(attendees.len(), 1);
        assert_eq!(attendees[0].binary, "wuphf-telegram");
        assert_eq!(attendees[0].part, "telegram-main");
        assert_eq!(attendees[0].version, "0.6.0");
        drop(stream);
        assert!(lifecycle.attendees().is_empty());
    }

    #[tokio::test]
    async fn a_restart_reaches_only_the_parts_it_targets() {
        let lifecycle = Lifecycle::default();
        let service = GrpcLifecycleService::new(lifecycle.clone());
        let mut telegram = attend(&service, "wuphf-telegram", "telegram-main").await;
        let mut whatsapp = attend(&service, "wuphf-whatsapp-rust", "whatsapp-main").await;

        let restarted = lifecycle.restart(&Target::parse("TELEGRAM"));
        assert_eq!(restarted.len(), 1);
        assert_eq!(restarted[0].part, "telegram-main");
        assert!(is_restart(telegram.next().await));

        let restarted = lifecycle.restart(&Target::parse(""));
        assert_eq!(restarted.len(), 2);
        assert!(is_restart(telegram.next().await));
        assert!(is_restart(whatsapp.next().await));
    }

    #[test]
    fn a_target_matches_by_part_or_binary() {
        assert!(Target::All.includes("misc", "wuphf-misc"));
        let target = Target::parse(" Rust ");
        assert!(target.includes("whatsapp-main", "wuphf-whatsapp-rust"));
        assert!(!target.includes("whatsapp-go", "wuphf-whatsapp"));
        assert!(Target::parse("mediaconv").includes("mediaconv", "wuphf-mediaconv"));
        let exact = Target::Part("telegram-main".into());
        assert!(exact.includes("telegram-main", "wuphf-telegram"));
        assert!(!exact.includes("telegram-main2", "wuphf-telegram"));
    }

    #[tokio::test]
    async fn waiting_ends_when_the_parts_are_back_or_time_is_up() {
        let lifecycle = Lifecycle::default();
        let service = Arc::new(GrpcLifecycleService::new(lifecycle.clone()));
        let late = Arc::clone(&service);
        let attach = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            attend(&late, "wuphf-misc", "misc").await
        });
        let back = lifecycle
            .wait_until(Duration::from_secs(5), |attendees| {
                attendees.iter().any(|attendee| attendee.part == "misc")
            })
            .await;
        assert_eq!(back.len(), 1);
        let _stream = attach.await.unwrap();

        let none = lifecycle
            .wait_until(Duration::from_millis(20), |attendees| attendees.len() > 5)
            .await;
        assert_eq!(none.len(), 1);
    }
}
