//! The sidecar: answers the plugin's calls through the observer client, and
//! keeps one live subscription open (reconnecting with backoff), pushing what
//! arrives to Lua.
//!
//! Calls come two ways. Lua makes them as notifications, `call [id, method,
//! params]`, answered with a `response` push, because `vim.rpcrequest` would
//! block the editor while a send waits for its acknowledgement. A plain
//! msgpack-RPC request is answered with a response too (tests, `hello`).
//! Pushes reach Lua as `nvim_exec_lua` notifications calling
//! `require("wuphf.rpc")._receive(kind, payload)`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rmpv::Value;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};
use wuphf_observer_client::{ObserverClient, Outgoing, PageRequest};

use crate::codec::{self, FrameReader, Incoming};
use crate::protocol::{self, Connection, Hello, PROTOCOL};

/// The Lua entry point every push calls.
pub const LUA_RECEIVE: &str = "return require('wuphf.rpc')._receive(...)";

/// Something to write to the plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The answer to a call.
    Reply {
        id: u64,
        via: Via,
        result: Result<Value, String>,
    },
    /// `message`, `connection` or `progress`.
    Push { kind: &'static str, payload: Value },
}

/// How a call was made, so its answer goes back the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// A msgpack-RPC request: answered with a response.
    Rpc,
    /// A `call` notification from Lua: answered with a `response` push.
    Lua,
}

impl Event {
    fn push(kind: &'static str, payload: &impl Serialize) -> Self {
        Self::Push {
            kind,
            payload: to_value(payload),
        }
    }

    /// The msgpack value written for this event.
    pub fn encode(&self) -> Value {
        match self {
            Event::Reply {
                id,
                via: Via::Rpc,
                result,
            } => codec::response(*id, result.clone()),
            Event::Reply {
                id,
                via: Via::Lua,
                result,
            } => {
                let mut payload = vec![(Value::from("id"), Value::from(*id))];
                match result {
                    Ok(Value::Nil) => {}
                    Ok(value) => payload.push(("result".into(), value.clone())),
                    Err(error) => payload.push(("error".into(), error.as_str().into())),
                }
                lua_push("response", Value::Map(payload))
            }
            Event::Push { kind, payload } => lua_push(kind, payload.clone()),
        }
    }
}

fn lua_push(kind: &str, payload: Value) -> Value {
    codec::notification(
        "nvim_exec_lua",
        vec![LUA_RECEIVE.into(), Value::Array(vec![kind.into(), payload])],
    )
}

fn to_value(value: &impl Serialize) -> Value {
    protocol::to_value(value)
}

fn from_value<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    rmpv::ext::from_value(params).map_err(|error| format!("bad parameters: {error}"))
}

/// Delays between attempts to resubscribe after the core went away.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial: Duration::from_millis(500),
            max: Duration::from_secs(30),
        }
    }
}

/// Emits a transfer's progress at most once per percent (and at the end), so
/// a large file does not flood the editor with redraws.
struct Throttle {
    last: Option<u64>,
}

impl Throttle {
    fn new() -> Self {
        Self { last: None }
    }

    fn admit(&mut self, done: u64, total: Option<u64>) -> bool {
        let step = total.map_or(256 * 1024, |total| (total / 100).max(1));
        let due = match self.last {
            None => true,
            Some(last) => done.saturating_sub(last) >= step || Some(done) == total,
        };
        if due {
            self.last = Some(done);
        }
        due
    }
}

/// Answers calls. Cheap to clone; each call runs on its own task.
#[derive(Clone)]
pub struct Sidecar {
    client: ObserverClient,
    events: mpsc::Sender<Event>,
    reconnect: Arc<Notify>,
}

impl Sidecar {
    pub fn new(client: ObserverClient, events: mpsc::Sender<Event>) -> Self {
        Self {
            client,
            events,
            reconnect: Arc::new(Notify::new()),
        }
    }

    /// Run one call to completion.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let params = match params {
            Value::Nil => Value::Map(Vec::new()),
            params => params,
        };
        match method {
            "hello" => Ok(to_value(&Hello {
                protocol: PROTOCOL,
                version: env!("CARGO_PKG_VERSION"),
            })),
            "list_chats" => {
                let chats = self.client.list_chats().await.map_err(|e| e.to_string())?;
                let chats: Vec<protocol::Chat> = chats.into_iter().map(Into::into).collect();
                Ok(to_value(&chats))
            }
            "get_messages" => {
                let page: protocol::GetMessages = from_value(params)?;
                let messages = self
                    .client
                    .get_messages(PageRequest {
                        connector_id: page.connector_id,
                        chat_id: page.chat_id,
                        before_ms: page.before_ms,
                        limit: page.limit,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let messages: Vec<protocol::Message> =
                    messages.into_iter().map(Into::into).collect();
                Ok(to_value(&messages))
            }
            "send" => self
                .send(from_value(params)?)
                .await
                .map(|sent| to_value(&sent)),
            "download" => self
                .download(from_value(params)?)
                .await
                .map(|done| to_value(&done)),
            "reconnect" => {
                self.reconnect.notify_one();
                Ok(Value::Nil)
            }
            other => Err(format!("unknown method {other}")),
        }
    }

    async fn send(&self, send: protocol::Send) -> Result<protocol::Sent, String> {
        let mut media_ids = Vec::with_capacity(send.files.len());
        for (index, file) in send.files.iter().enumerate() {
            let events = self.events.clone();
            let client_ref = send.client_ref.clone();
            let mut throttle = Throttle::new();
            let attachment = self
                .client
                .upload_file(&PathBuf::from(file), move |progress| {
                    if let Some(client_ref) = &client_ref
                        && throttle.admit(progress.done, progress.total)
                    {
                        let _ = events.try_send(Event::push(
                            "progress",
                            &protocol::Progress {
                                client_ref: client_ref.clone(),
                                file: Some(index),
                                done: progress.done,
                                total: progress.total,
                            },
                        ));
                    }
                })
                .await
                .map_err(|error| format!("upload of {file} failed: {error}"))?;
            media_ids.push(attachment.media_id);
        }
        let platform_message_id = self
            .client
            .send(Outgoing {
                connector_id: send.connector_id,
                chat_id: send.chat_id,
                thread_id: send.thread_id,
                text: send.text,
                reply_to_platform_message_id: send.reply_to,
                media_ids: media_ids.clone(),
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok(protocol::Sent {
            platform_message_id,
            media_ids,
        })
    }

    async fn download(&self, download: protocol::Download) -> Result<protocol::Downloaded, String> {
        let mut throttle = Throttle::new();
        let events = &self.events;
        let bytes = self
            .client
            .download_to(
                &download.media_id,
                &PathBuf::from(&download.path),
                |progress| {
                    if let Some(client_ref) = &download.client_ref
                        && throttle.admit(progress.done, download.size)
                    {
                        let _ = events.try_send(Event::push(
                            "progress",
                            &protocol::Progress {
                                client_ref: client_ref.clone(),
                                file: None,
                                done: progress.done,
                                total: download.size,
                            },
                        ));
                    }
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(protocol::Downloaded {
            path: download.path,
            bytes,
        })
    }

    /// Keep a live subscription open, pushing each message and every change of
    /// connection state. Runs until the task is dropped.
    pub async fn live(self, backoff: Backoff) {
        let mut delay = backoff.initial;
        loop {
            self.connection("connecting", None, None).await;
            let error = match self.client.subscribe().await {
                Ok(mut stream) => {
                    self.connection("connected", None, None).await;
                    delay = backoff.initial;
                    loop {
                        tokio::select! {
                            message = stream.message() => match message {
                                Ok(Some(message)) => {
                                    let message: protocol::Message = message.into();
                                    if self.events.send(Event::push("message", &message)).await.is_err() {
                                        return;
                                    }
                                }
                                Ok(None) => break "the core closed the live stream".to_owned(),
                                Err(status) => break status.message().to_owned(),
                            },
                            // A reconnect while connected resubscribes at once.
                            _ = self.reconnect.notified() => break "reconnecting".to_owned(),
                        }
                    }
                }
                Err(error) => error.to_string(),
            };
            self.connection("disconnected", Some(error), Some(delay.as_millis() as u64))
                .await;
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.reconnect.notified() => {}
            }
            delay = (delay * 2).min(backoff.max);
        }
    }

    async fn connection(
        &self,
        state: &'static str,
        error: Option<String>,
        retry_in_ms: Option<u64>,
    ) {
        let _ = self
            .events
            .send(Event::push(
                "connection",
                &Connection {
                    state,
                    error,
                    retry_in_ms,
                },
            ))
            .await;
    }
}

/// Serve the plugin on `reader`/`writer` (stdin/stdout) until the reader ends
/// (Neovim closed the job).
pub async fn run<R, W>(
    reader: R,
    mut writer: W,
    client: ObserverClient,
    backoff: Backoff,
) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (events, mut outbox) = mpsc::channel::<Event>(256);
    let writer_task = tokio::spawn(async move {
        while let Some(event) = outbox.recv().await {
            writer.write_all(&codec::encode(&event.encode())).await?;
            writer.flush().await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let sidecar = Sidecar::new(client, events.clone());
    let live = tokio::spawn(sidecar.clone().live(backoff));

    let mut frames = FrameReader::new(reader);
    let result = loop {
        let value = match frames.next().await {
            Ok(Some(value)) => value,
            Ok(None) => break Ok(()),
            Err(error) => break Err(anyhow::Error::from(error)),
        };
        let (id, via, method, params) = match Incoming::decode(value) {
            Ok(Incoming::Request { id, method, params }) => {
                (id, Via::Rpc, method, params.into_iter().next())
            }
            Ok(Incoming::Notification { method, params }) if method == "call" => {
                let mut params = params.into_iter();
                let (Some(id), Some(method)) = (
                    params.next().and_then(|id| id.as_u64()),
                    params.next().and_then(|m| m.as_str().map(str::to_owned)),
                ) else {
                    tracing::warn!("a call without an id and a method");
                    continue;
                };
                (id, Via::Lua, method, params.next())
            }
            Ok(Incoming::Notification { method, params }) => {
                tracing::warn!(%method, ?params, "notification ignored");
                continue;
            }
            Ok(Incoming::Response { .. }) => continue,
            Err(error) => {
                tracing::warn!(%error, "message ignored");
                continue;
            }
        };
        let sidecar = sidecar.clone();
        let events = events.clone();
        tokio::spawn(async move {
            let result = sidecar.call(&method, params.unwrap_or(Value::Nil)).await;
            let _ = events.send(Event::Reply { id, via, result }).await;
        });
    };
    live.abort();
    drop(sidecar);
    drop(events);
    // Calls still running hold senders; give them no say in shutting down.
    writer_task.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_admits_about_once_per_percent_and_the_end() {
        let mut throttle = Throttle::new();
        let admitted = (1..=1000u64)
            .map(|i| i * 1000)
            .filter(|&done| throttle.admit(done, Some(1_000_000)))
            .count();
        assert!((100..=101).contains(&admitted), "admitted {admitted}");
        let mut unknown = Throttle::new();
        assert!(unknown.admit(10, None));
        assert!(!unknown.admit(100_000, None));
        assert!(unknown.admit(10 + 256 * 1024, None));
    }

    #[test]
    fn lua_replies_leave_out_nil_results() {
        let reply = Event::Reply {
            id: 4,
            via: Via::Lua,
            result: Ok(Value::Nil),
        };
        let Value::Array(parts) = reply.encode() else {
            panic!()
        };
        assert_eq!(parts[1], Value::from("nvim_exec_lua"));
        let args = parts[2].as_array().unwrap();
        assert_eq!(args[0], Value::from(LUA_RECEIVE));
        let call = args[1].as_array().unwrap();
        assert_eq!(call[0], Value::from("response"));
        assert_eq!(call[1], Value::Map(vec![("id".into(), 4.into())]));
    }
}
