//! Keeping a binary attached to the core's lifecycle stream (plan 102) and
//! re-executing it when the core asks for a restart (`/restart`, `/update`).
//! The Rust counterpart of Go's `connectors/shared/lifecycle`.

use std::io;
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tonic::transport::Endpoint;
use tracing::{debug, error, info};
use wuphf_process::Image;
use wuphf_proto::connector as pb;
use wuphf_proto::connector::lifecycle_transport_client::LifecycleTransportClient;

use crate::client::core_uri;

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// An attendance that lasted this long starts the next backoff over.
const STEADY: Duration = Duration::from_secs(30);

/// Where the core is and who this binary is.
#[derive(Clone, Debug)]
pub struct Attendance {
    pub core_address: String,
    /// Any token the core takes from this binary (its connector token).
    pub token: String,
    /// The connector, provider or plugin id it runs as.
    pub part: String,
    /// What its `--version` says.
    pub version: String,
    /// What it was started with ([`Image::capture`], first thing in `main`).
    pub image: Image,
}

/// Stays attached to the core until `cancel`, attending again with backoff
/// while the core is away. On a restart it re-executes the binary; if that
/// fails it logs why and stays attached, still running.
pub async fn attend(attendance: Attendance, cancel: CancellationToken) {
    let image = attendance.image.clone();
    attend_with(attendance, cancel, move || image.exec()).await;
}

async fn attend_with(
    attendance: Attendance,
    cancel: CancellationToken,
    exec: impl Fn() -> io::Error,
) {
    let mut backoff = MIN_BACKOFF;
    while !cancel.is_cancelled() {
        let started = Instant::now();
        let ended = tokio::select! {
            ended = attend_once(&attendance) => ended,
            () = cancel.cancelled() => return,
        };
        match ended {
            Ok(true) => {
                info!("the core asked for a restart; re-executing");
                let error = exec();
                error!(%error, "could not re-execute; still running");
                continue;
            }
            Ok(false) => debug!("lifecycle stream ended; attending again"),
            Err(status) if status.code() == tonic::Code::Unimplemented => {
                debug!(
                    "the core has no lifecycle stream (older than 0.6); restart this binary by hand"
                );
            }
            Err(status) => debug!(%status, "lifecycle stream failed; attending again"),
        }
        if started.elapsed() > STEADY {
            backoff = MIN_BACKOFF;
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            () = cancel.cancelled() => return,
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// Attends until the stream ends; `true` when it ended with a restart.
async fn attend_once(attendance: &Attendance) -> Result<bool, tonic::Status> {
    let unavailable = |error: &dyn std::fmt::Display| tonic::Status::unavailable(error.to_string());
    let uri = core_uri(&attendance.core_address).map_err(|error| unavailable(&error))?;
    let channel = Endpoint::from(uri)
        .connect()
        .await
        .map_err(|error| unavailable(&error))?;
    let mut request = tonic::Request::new(pb::AttendRequest {
        binary: attendance.image.binary(),
        version: attendance.version.clone(),
        part: attendance.part.clone(),
    });
    let token = format!("Bearer {}", attendance.token)
        .parse()
        .map_err(|_| tonic::Status::invalid_argument("the token is not a header value"))?;
    request.metadata_mut().insert("authorization", token);
    let mut signals = LifecycleTransportClient::new(channel)
        .attend(request)
        .await?
        .into_inner();
    while let Some(signal) = signals.message().await? {
        if matches!(signal.body, Some(pb::lifecycle_signal::Body::Restart(_))) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use tokio_stream::Stream;
    use wuphf_proto::connector::lifecycle_transport_server::{
        LifecycleTransport, LifecycleTransportServer,
    };

    /// Sends a restart to each part that attends.
    #[derive(Clone, Default)]
    struct FakeCore {
        attended: Arc<Mutex<Vec<(pb::AttendRequest, String)>>>,
    }

    #[tonic::async_trait]
    impl LifecycleTransport for FakeCore {
        type AttendStream =
            Pin<Box<dyn Stream<Item = Result<pb::LifecycleSignal, tonic::Status>> + Send>>;

        async fn attend(
            &self,
            request: tonic::Request<pb::AttendRequest>,
        ) -> Result<tonic::Response<Self::AttendStream>, tonic::Status> {
            let token = request
                .metadata()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            self.attended
                .lock()
                .unwrap()
                .push((request.into_inner(), token));
            let restart = pb::LifecycleSignal {
                body: Some(pb::lifecycle_signal::Body::Restart(pb::Restart {})),
            };
            let stream = tokio_stream::iter([Ok(restart)]).chain(tokio_stream::pending());
            Ok(tonic::Response::new(Box::pin(stream)))
        }
    }

    use tokio_stream::StreamExt;

    #[tokio::test]
    async fn a_restart_from_the_core_re_executes_the_binary() {
        let core = FakeCore::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(LifecycleTransportServer::new(core.clone()))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
        let image = Image::capture().unwrap();
        let attendance = Attendance {
            core_address: address.to_string(),
            token: "secret".into(),
            part: "whatsapp-main".into(),
            version: "0.6.0".into(),
            image: image.clone(),
        };
        let cancel = CancellationToken::new();
        let (execs, mut exec_seen) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(attend_with(attendance, cancel.clone(), move || {
            let _ = execs.send(());
            // A failed exec: the binary keeps running and attends again.
            io::Error::other("no such binary")
        }));
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), exec_seen.recv())
                .await
                .expect("a re-exec after the core asked for a restart");
        }
        cancel.cancel();
        task.await.unwrap();
        server.abort();

        let attended = core.attended.lock().unwrap();
        assert!(attended.len() >= 2, "it attends again after a failed exec");
        let (request, token) = &attended[0];
        assert_eq!(request.binary, image.binary());
        assert_eq!(request.part, "whatsapp-main");
        assert_eq!(request.version, "0.6.0");
        assert_eq!(token, "Bearer secret");
    }
}
