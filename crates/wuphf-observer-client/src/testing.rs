//! An in-process stand-in for the core's observer and media services, for the
//! tests of observer clients. It serves canned chats and messages, records
//! sends, stores uploads in memory, and can drop its live subscribers or stop
//! and restart on the same address (to exercise reconnects).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::metadata::MetadataMap;
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming};
use wuphf_proto::connector::media_transport_server::{MediaTransport, MediaTransportServer};
use wuphf_proto::connector::observer_transport_server::{
    ObserverTransport, ObserverTransportServer,
};

use crate::pb;

/// What the fake serves and what it was sent. Tests set and inspect it.
#[derive(Debug)]
pub struct FakeState {
    /// Returned by `ListChats` as is.
    pub chats: Vec<pb::ObservedChat>,
    /// Every message, in any order; `GetMessages` filters and orders them.
    pub messages: Vec<pb::ObservedMessage>,
    /// Every `SendMessage` request received.
    pub sent: Vec<pb::SendMessageRequest>,
    /// Uploaded media by id.
    pub media: HashMap<String, (pb::MediaMetadata, Vec<u8>)>,
    /// The native id `SendMessage` answers; empty acts as a late
    /// acknowledgement.
    pub ack_id: String,
    /// When set, `SendMessage` fails with this message.
    pub fail_sends: Option<String>,
    /// Whether a send is echoed on the live stream as an outgoing message.
    pub echo_sends: bool,
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            chats: Vec::new(),
            messages: Vec::new(),
            sent: Vec::new(),
            media: HashMap::new(),
            ack_id: "ack-1".into(),
            fail_sends: None,
            echo_sends: true,
        }
    }
}

#[derive(Clone)]
struct Service {
    state: Arc<Mutex<FakeState>>,
    live: broadcast::Sender<pb::ObservedMessage>,
    disconnect: watch::Sender<u64>,
    token: Option<String>,
}

impl Service {
    #[allow(clippy::result_large_err)]
    fn check(&self, metadata: &MetadataMap) -> Result<(), Status> {
        let Some(token) = &self.token else {
            return Ok(());
        };
        let presented = metadata
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        if presented == Some(token.as_str()) {
            Ok(())
        } else {
            Err(Status::unauthenticated("valid bearer token required"))
        }
    }

    fn publish(&self, message: pb::ObservedMessage) {
        self.state
            .lock()
            .expect("fake state")
            .messages
            .push(message.clone());
        let _ = self.live.send(message);
    }
}

#[tonic::async_trait]
impl ObserverTransport for Service {
    async fn list_chats(
        &self,
        request: Request<pb::ListChatsRequest>,
    ) -> Result<Response<pb::ListChatsResponse>, Status> {
        self.check(request.metadata())?;
        let chats = self.state.lock().expect("fake state").chats.clone();
        Ok(Response::new(pb::ListChatsResponse { chats }))
    }

    async fn get_messages(
        &self,
        request: Request<pb::GetMessagesRequest>,
    ) -> Result<Response<pb::GetMessagesResponse>, Status> {
        self.check(request.metadata())?;
        let page = request.into_inner();
        let mut messages: Vec<_> = self
            .state
            .lock()
            .expect("fake state")
            .messages
            .iter()
            .filter(|message| {
                message.connector_id == page.connector_id
                    && message.chat_id == page.chat_id
                    && page
                        .before_ms
                        .is_none_or(|before| message.timestamp_ms < before)
            })
            .cloned()
            .collect();
        messages.sort_by_key(|message| std::cmp::Reverse(message.timestamp_ms));
        messages.truncate(page.limit as usize);
        Ok(Response::new(pb::GetMessagesResponse { messages }))
    }

    type SubscribeMessagesStream = ReceiverStream<Result<pb::ObservedMessage, Status>>;

    async fn subscribe_messages(
        &self,
        request: Request<pb::SubscribeMessagesRequest>,
    ) -> Result<Response<Self::SubscribeMessagesStream>, Status> {
        self.check(request.metadata())?;
        let mut live = self.live.subscribe();
        let mut disconnect = self.disconnect.subscribe();
        disconnect.mark_unchanged();
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    message = live.recv() => match message {
                        Ok(message) => {
                            if tx.send(Ok(message)).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    _ = disconnect.changed() => break,
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn send_message(
        &self,
        request: Request<pb::SendMessageRequest>,
    ) -> Result<Response<pb::SendMessageResponse>, Status> {
        self.check(request.metadata())?;
        let sent = request.into_inner();
        let (ack_id, fail, echo, attachments) = {
            let mut state = self.state.lock().expect("fake state");
            state.sent.push(sent.clone());
            let attachments = sent
                .media_ids
                .iter()
                .filter_map(|id| {
                    state.media.get(id).map(|(metadata, _)| pb::Attachment {
                        media_id: id.clone(),
                        kind: metadata.kind,
                        file_name: metadata.file_name.clone(),
                        mime_type: metadata.mime_type.clone(),
                        size_bytes: metadata.size_bytes,
                        animated: metadata.animated,
                        emojis: metadata.emojis.clone(),
                    })
                })
                .collect();
            (
                state.ack_id.clone(),
                state.fail_sends.clone(),
                state.echo_sends,
                attachments,
            )
        };
        if let Some(message) = fail {
            return Err(Status::unavailable(message));
        }
        if echo {
            let count = self.state.lock().expect("fake state").sent.len();
            self.publish(pb::ObservedMessage {
                connector_id: sent.connector_id,
                chat_id: sent.chat_id,
                thread_id: sent.thread_id,
                platform_message_id: if ack_id.is_empty() {
                    format!("late-{count}")
                } else {
                    ack_id.clone()
                },
                sender: "owner".into(),
                text: Some(sent.text),
                attachments,
                reply_to_platform_message_id: sent.reply_to_platform_message_id,
                direction: pb::ObservedDirection::Outgoing.into(),
                timestamp_ms: 1_000_000 + count as i64,
                sent_by: sent.client,
                ..Default::default()
            });
        }
        Ok(Response::new(pb::SendMessageResponse {
            platform_message_id: ack_id,
        }))
    }
}

#[tonic::async_trait]
impl MediaTransport for Service {
    async fn upload_media(
        &self,
        request: Request<Streaming<pb::UploadMediaFrame>>,
    ) -> Result<Response<pb::Attachment>, Status> {
        self.check(request.metadata())?;
        let mut frames = request.into_inner();
        let mut metadata = None;
        let mut bytes = Vec::new();
        while let Some(frame) = frames.message().await? {
            match frame.body {
                Some(pb::upload_media_frame::Body::Metadata(m)) => metadata = Some(m),
                Some(pb::upload_media_frame::Body::Chunk(chunk)) => bytes.extend(chunk),
                None => {}
            }
        }
        let metadata =
            metadata.ok_or_else(|| Status::invalid_argument("metadata frame missing"))?;
        let mut state = self.state.lock().expect("fake state");
        let media_id = format!("media-{}", state.media.len() + 1);
        let attachment = pb::Attachment {
            media_id: media_id.clone(),
            kind: metadata.kind,
            file_name: metadata.file_name.clone(),
            mime_type: metadata.mime_type.clone(),
            size_bytes: Some(bytes.len() as u64),
            animated: metadata.animated,
            emojis: metadata.emojis.clone(),
        };
        state.media.insert(media_id, (metadata, bytes));
        Ok(Response::new(attachment))
    }

    type DownloadMediaStream = ReceiverStream<Result<pb::MediaChunk, Status>>;

    async fn download_media(
        &self,
        request: Request<pb::DownloadMediaRequest>,
    ) -> Result<Response<Self::DownloadMediaStream>, Status> {
        self.check(request.metadata())?;
        let media_id = request.into_inner().media_id;
        let bytes = self
            .state
            .lock()
            .expect("fake state")
            .media
            .get(&media_id)
            .map(|(_, bytes)| bytes.clone())
            .ok_or_else(|| Status::not_found(format!("media {media_id} not found")))?;
        let (tx, rx) = mpsc::channel(8);
        tokio::spawn(async move {
            for chunk in bytes.chunks(4) {
                if tx
                    .send(Ok(pb::MediaChunk {
                        chunk: chunk.to_vec(),
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }
}

/// A running fake core. Stops when dropped.
pub struct FakeCore {
    service: Service,
    address: SocketAddr,
    server: Option<(oneshot::Sender<()>, JoinHandle<()>)>,
}

impl FakeCore {
    /// Serve on a free local port, requiring `token` when one is given.
    pub async fn start(token: Option<&str>) -> Self {
        let (live, _) = broadcast::channel(256);
        let (disconnect, _) = watch::channel(0);
        let service = Service {
            state: Arc::default(),
            live,
            disconnect,
            token: token.map(str::to_owned),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let mut core = Self {
            service,
            address,
            server: None,
        };
        core.serve(listener);
        core
    }

    fn serve(&mut self, listener: TcpListener) {
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let service = self.service.clone();
        let task = tokio::spawn(async move {
            let _ = Server::builder()
                .add_service(ObserverTransportServer::new(service.clone()))
                .add_service(MediaTransportServer::new(service))
                .serve_with_incoming_shutdown(TcpListenerStream::new(listener), async {
                    let _ = stop_rx.await;
                })
                .await;
        });
        self.server = Some((stop_tx, task));
    }

    /// The endpoint clients connect to, e.g. `http://127.0.0.1:41234`.
    pub fn endpoint(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The served and recorded state.
    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        self.service.state.lock().expect("fake state")
    }

    /// Store `message` and deliver it to the live subscribers.
    pub fn publish(&self, message: pb::ObservedMessage) {
        self.service.publish(message);
    }

    /// End every live subscription (as when the core restarts).
    pub fn drop_subscribers(&self) {
        self.service.disconnect.send_modify(|count| *count += 1);
    }

    /// Stop serving: subscriptions end and new calls fail until `restart`.
    pub async fn stop(&mut self) {
        self.drop_subscribers();
        if let Some((stop, task)) = self.server.take() {
            let _ = stop.send(());
            let _ = task.await;
        }
    }

    /// Serve again on the same address, with the same state.
    pub async fn restart(&mut self) {
        self.stop().await;
        let listener = TcpListener::bind(self.address).await.expect("rebind");
        self.serve(listener);
    }
}

impl Drop for FakeCore {
    fn drop(&mut self) {
        self.service.disconnect.send_modify(|count| *count += 1);
        if let Some((stop, task)) = self.server.take() {
            let _ = stop.send(());
            task.abort();
        }
    }
}
