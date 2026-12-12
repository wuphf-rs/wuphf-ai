//! A client of the core's observer and media services: what an observer client
//! (the TUI, the Neovim sidecar) needs to list chats, page a chat's history,
//! follow live activity, send owner-authored messages, and move attachments.
//!
//! Every call carries the observer token as `authorization: Bearer <token>`
//! when one is set. The client is cheap to clone: clones share one channel, so
//! a live subscription can run on its own clone.

mod media;
#[cfg(feature = "testing")]
pub mod testing;

use std::path::Path;

use thiserror::Error;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Streaming};
use wuphf_proto::connector::media_transport_client::MediaTransportClient;
use wuphf_proto::connector::observer_transport_client::ObserverTransportClient;

pub use media::{Progress, metadata_for_path};
pub use wuphf_proto::connector as pb;

/// Why a call failed.
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("invalid server endpoint {endpoint}: {source}")]
    Endpoint {
        endpoint: String,
        source: tonic::transport::Error,
    },
    #[error("failed to connect to the core at {endpoint}: {source}")]
    Connect {
        endpoint: String,
        source: tonic::transport::Error,
    },
    #[error("the observer token is not a valid header value")]
    Token(#[from] tonic::metadata::errors::InvalidMetadataValue),
    /// The core refused or failed the call (boxed: a `Status` is large).
    #[error("{}", .0.message())]
    Status(Box<tonic::Status>),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<tonic::Status> for ClientError {
    fn from(status: tonic::Status) -> Self {
        Self::Status(Box::new(status))
    }
}

/// Where the core is and who is calling.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The core's gRPC endpoint, e.g. `http://127.0.0.1:50051`.
    pub endpoint: String,
    /// The core's observer token, when it requires one.
    pub token: Option<String>,
    /// Names the client on its sends (`SendMessageRequest.client`), e.g.
    /// `wuphf-tui`; the core stores it as the message's `sent_by`.
    pub client_name: String,
}

/// One page of a chat's history.
#[derive(Debug, Clone, Default)]
pub struct PageRequest {
    pub connector_id: String,
    pub chat_id: String,
    /// Messages strictly older than this timestamp; `None` for the newest page.
    pub before_ms: Option<i64>,
    pub limit: u32,
}

/// An owner-authored message to send into a chat.
#[derive(Debug, Clone, Default)]
pub struct Outgoing {
    pub connector_id: String,
    pub chat_id: String,
    pub thread_id: Option<String>,
    /// May be empty when `media_ids` is not.
    pub text: String,
    pub reply_to_platform_message_id: Option<String>,
    /// Media already stored in the core (see [`ObserverClient::upload_file`]).
    pub media_ids: Vec<String>,
}

#[derive(Clone)]
pub struct ObserverClient {
    observer: ObserverTransportClient<Channel>,
    media: MediaTransportClient<Channel>,
    authorization: Option<MetadataValue<Ascii>>,
    client_name: String,
}

impl ObserverClient {
    /// Connect now, failing when the core cannot be reached.
    pub async fn connect(config: ClientConfig) -> Result<Self, ClientError> {
        let endpoint = Self::endpoint(&config.endpoint)?;
        let channel = endpoint
            .connect()
            .await
            .map_err(|source| ClientError::Connect {
                endpoint: config.endpoint.clone(),
                source,
            })?;
        Self::with_channel(channel, config)
    }

    /// Connect on first use, and reconnect on the next call after the core
    /// went away, so a client can start (and keep running) while the core is
    /// down. A call made while the core is unreachable fails with a status.
    pub fn connect_lazy(config: ClientConfig) -> Result<Self, ClientError> {
        let channel = Self::endpoint(&config.endpoint)?.connect_lazy();
        Self::with_channel(channel, config)
    }

    fn endpoint(endpoint: &str) -> Result<Endpoint, ClientError> {
        Endpoint::from_shared(endpoint.to_owned()).map_err(|source| ClientError::Endpoint {
            endpoint: endpoint.to_owned(),
            source,
        })
    }

    fn with_channel(channel: Channel, config: ClientConfig) -> Result<Self, ClientError> {
        let authorization = config
            .token
            .filter(|token| !token.is_empty())
            .map(|token| format!("Bearer {token}").parse())
            .transpose()?;
        Ok(Self {
            observer: ObserverTransportClient::new(channel.clone()),
            media: MediaTransportClient::new(channel),
            authorization,
            client_name: config.client_name,
        })
    }

    /// Wrap a message in a request carrying the bearer token, when one is set.
    fn authed<T>(&self, message: T) -> Request<T> {
        let mut request = Request::new(message);
        if let Some(value) = &self.authorization {
            request
                .metadata_mut()
                .insert("authorization", value.clone());
        }
        request
    }

    /// Every chat the observation log has seen, most recently active first.
    pub async fn list_chats(&self) -> Result<Vec<pb::ObservedChat>, ClientError> {
        let request = self.authed(pb::ListChatsRequest {});
        Ok(self
            .observer
            .clone()
            .list_chats(request)
            .await?
            .into_inner()
            .chats)
    }

    /// One page of a chat's history, newest first.
    pub async fn get_messages(
        &self,
        page: PageRequest,
    ) -> Result<Vec<pb::ObservedMessage>, ClientError> {
        let request = self.authed(pb::GetMessagesRequest {
            connector_id: page.connector_id,
            chat_id: page.chat_id,
            before_ms: page.before_ms,
            limit: page.limit,
        });
        Ok(self
            .observer
            .clone()
            .get_messages(request)
            .await?
            .into_inner()
            .messages)
    }

    /// Send an owner-authored message into a chat. Returns the native message
    /// id from the connector's acknowledgement, or an empty string when the
    /// server timed out waiting for it (the send still proceeds, and the
    /// message arrives on the live stream once acknowledged).
    pub async fn send(&self, message: Outgoing) -> Result<String, ClientError> {
        let request = self.authed(pb::SendMessageRequest {
            connector_id: message.connector_id,
            chat_id: message.chat_id,
            thread_id: message.thread_id,
            text: message.text,
            reply_to_platform_message_id: message.reply_to_platform_message_id,
            media_ids: message.media_ids,
            client: Some(self.client_name.clone()),
        });
        Ok(self
            .observer
            .clone()
            .send_message(request)
            .await?
            .into_inner()
            .platform_message_id)
    }

    /// Follow new activity in every chat. The stream ends (or errs) when the
    /// connection to the core drops; subscribe again to resume.
    pub async fn subscribe(&self) -> Result<Streaming<pb::ObservedMessage>, ClientError> {
        let request = self.authed(pb::SubscribeMessagesRequest::default());
        Ok(self
            .observer
            .clone()
            .subscribe_messages(request)
            .await?
            .into_inner())
    }

    /// Upload the file at `path` into the core's media store, streamed from
    /// disk in 64 KiB frames. `progress` is called as frames are sent. Returns
    /// the stored attachment; send its `media_id` in [`Outgoing::media_ids`].
    pub async fn upload_file(
        &self,
        path: &Path,
        progress: impl FnMut(Progress) + Send + 'static,
    ) -> Result<pb::Attachment, ClientError> {
        media::upload_file(self, path, progress).await
    }

    /// Download the stored media `media_id` to `path`. The bytes land in a
    /// `.part` file renamed over `path` when complete, so `path` never holds
    /// a partial download. `progress` is called per chunk (`total` unknown).
    /// Returns the number of bytes written.
    pub async fn download_to(
        &self,
        media_id: &str,
        path: &Path,
        progress: impl FnMut(Progress),
    ) -> Result<u64, ClientError> {
        media::download_to(self, media_id, path, progress).await
    }
}
