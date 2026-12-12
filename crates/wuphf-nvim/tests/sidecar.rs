//! The sidecar end to end: msgpack frames in and out over in-memory pipes, the
//! fake core behind it.

use std::time::Duration;

use rmpv::Value;
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use wuphf_nvim::codec::{self, FrameReader};
use wuphf_nvim::{Backoff, LUA_RECEIVE, run};
use wuphf_observer_client::testing::FakeCore;
use wuphf_observer_client::{ClientConfig, ObserverClient, pb};

struct Plugin {
    core: FakeCore,
    to_sidecar: WriteHalf<DuplexStream>,
    from_sidecar: FrameReader<ReadHalf<DuplexStream>>,
    /// Pushes seen while waiting for something else.
    pushes: Vec<(String, Value)>,
    sidecar: tokio::task::JoinHandle<anyhow::Result<()>>,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_map()?
        .iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn map(pairs: &[(&str, Value)]) -> Value {
    Value::Map(
        pairs
            .iter()
            .map(|(k, v)| (Value::from(*k), v.clone()))
            .collect(),
    )
}

impl Plugin {
    async fn start() -> Self {
        let core = FakeCore::start(Some("secret")).await;
        let client = ObserverClient::connect_lazy(ClientConfig {
            endpoint: core.endpoint(),
            token: Some("secret".into()),
            client_name: "wuphf-nvim".into(),
        })
        .unwrap();
        let (plugin_side, sidecar_side) = tokio::io::duplex(1 << 16);
        let (sidecar_reader, sidecar_writer) = tokio::io::split(sidecar_side);
        let (plugin_reader, plugin_writer) = tokio::io::split(plugin_side);
        let backoff = Backoff {
            initial: Duration::from_millis(20),
            max: Duration::from_millis(80),
        };
        let sidecar = tokio::spawn(run(sidecar_reader, sidecar_writer, client, backoff));
        Self {
            core,
            to_sidecar: plugin_writer,
            from_sidecar: FrameReader::new(plugin_reader),
            pushes: Vec::new(),
            sidecar,
        }
    }

    async fn write(&mut self, value: Value) {
        self.to_sidecar
            .write_all(&codec::encode(&value))
            .await
            .unwrap();
    }

    /// The next frame, decoded as a Lua push `(kind, payload)` when it is one.
    async fn next_frame(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(5), self.from_sidecar.next())
            .await
            .expect("a frame within 5 s")
            .unwrap()
            .expect("the sidecar is still running")
    }

    async fn next_push(&mut self) -> (String, Value) {
        let frame = self.next_frame().await;
        let parts = frame.as_array().unwrap();
        assert_eq!(parts[0], Value::from(2), "a notification");
        assert_eq!(parts[1], Value::from("nvim_exec_lua"));
        let args = parts[2].as_array().unwrap();
        assert_eq!(args[0], Value::from(LUA_RECEIVE));
        let call = args[1].as_array().unwrap();
        (call[0].as_str().unwrap().to_owned(), call[1].clone())
    }

    /// Wait for a push of `kind` matching `pred`, keeping the others.
    async fn wait_push(&mut self, kind: &str, pred: impl Fn(&Value) -> bool) -> Value {
        if let Some(index) = self
            .pushes
            .iter()
            .position(|(k, payload)| k == kind && pred(payload))
        {
            return self.pushes.remove(index).1;
        }
        loop {
            let (k, payload) = self.next_push().await;
            if k == kind && pred(&payload) {
                return payload;
            }
            self.pushes.push((k, payload));
        }
    }

    /// Make a call as Lua does (a `call` notification) and wait for its
    /// `response` push.
    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.write(codec::notification(
            "call",
            vec![id.into(), method.into(), params],
        ))
        .await;
        self.wait_push("response", |payload| {
            field(payload, "id").and_then(Value::as_u64) == Some(id)
        })
        .await
    }

    async fn connected(&mut self) {
        self.wait_push("connection", |p| {
            field(p, "state").and_then(Value::as_str) == Some("connected")
        })
        .await;
    }
}

#[tokio::test]
async fn hello_answers_a_plain_request_with_the_protocol() {
    let mut plugin = Plugin::start().await;
    plugin
        .write(Value::Array(vec![
            0.into(),
            1.into(),
            "hello".into(),
            Value::Array(vec![]),
        ]))
        .await;
    loop {
        let frame = plugin.next_frame().await;
        let parts = frame.as_array().unwrap();
        if parts[0] == Value::from(1) {
            assert_eq!(parts[1], Value::from(1));
            assert!(parts[2].is_nil());
            assert_eq!(field(&parts[3], "protocol"), Some(&Value::from(1)));
            assert!(field(&parts[3], "version").is_some());
            break;
        }
    }
}

#[tokio::test]
async fn connects_lists_pages_and_follows_live_messages() {
    let mut plugin = Plugin::start().await;
    plugin.connected().await;
    plugin.core.state().chats.push(pb::ObservedChat {
        connector_id: "wa".into(),
        platform: pb::Platform::Whatsapp.into(),
        chat_id: "c1".into(),
        title: Some("Alice".into()),
        last_message_ts: 5,
        last_message_preview: "hey".into(),
    });
    plugin.core.state().messages.push(pb::ObservedMessage {
        connector_id: "wa".into(),
        chat_id: "c1".into(),
        platform_message_id: "m1".into(),
        text: Some("hey".into()),
        timestamp_ms: 5,
        ..Default::default()
    });

    let chats = plugin.call(1, "list_chats", Value::Nil).await;
    let chat = &field(&chats, "result").unwrap().as_array().unwrap()[0];
    assert_eq!(field(chat, "platform"), Some(&Value::from("whatsapp")));
    assert_eq!(field(chat, "title"), Some(&Value::from("Alice")));

    let page = plugin
        .call(
            2,
            "get_messages",
            map(&[("connector_id", "wa".into()), ("chat_id", "c1".into())]),
        )
        .await;
    let messages = field(&page, "result").unwrap().as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(
        field(&messages[0], "direction"),
        Some(&Value::from("incoming"))
    );

    plugin.core.publish(pb::ObservedMessage {
        connector_id: "wa".into(),
        chat_id: "c1".into(),
        platform_message_id: "m2".into(),
        text: Some("live".into()),
        timestamp_ms: 6,
        ..Default::default()
    });
    let live = plugin
        .wait_push("message", |p| {
            field(p, "platform_message_id") == Some(&Value::from("m2"))
        })
        .await;
    assert_eq!(field(&live, "text"), Some(&Value::from("live")));
}

#[tokio::test]
async fn sends_upload_files_with_progress_then_send_their_media_ids() {
    let mut plugin = Plugin::start().await;
    plugin.connected().await;
    let dir = std::env::temp_dir().join(format!("wuphf-nvim-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("photo.png");
    std::fs::write(&file, vec![7u8; 300_000]).unwrap();

    let reply = plugin
        .call(
            3,
            "send",
            map(&[
                ("connector_id", "wa".into()),
                ("chat_id", "c1".into()),
                ("text", "look".into()),
                ("reply_to", "m1".into()),
                ("files", Value::Array(vec![file.to_str().unwrap().into()])),
                ("client_ref", "pending-1".into()),
            ]),
        )
        .await;
    let result = field(&reply, "result").expect("a result");
    assert_eq!(
        field(result, "platform_message_id"),
        Some(&Value::from("ack-1"))
    );
    let media_ids = field(result, "media_ids").unwrap().as_array().unwrap();
    assert_eq!(media_ids.len(), 1);

    let last = plugin
        .wait_push("progress", |p| {
            field(p, "done") == Some(&Value::from(300_000))
        })
        .await;
    assert_eq!(field(&last, "client_ref"), Some(&Value::from("pending-1")));
    assert_eq!(field(&last, "total"), Some(&Value::from(300_000)));
    assert_eq!(field(&last, "file"), Some(&Value::from(0)));

    let sent = plugin.core.state().sent[0].clone();
    assert_eq!(
        sent.media_ids,
        vec![media_ids[0].as_str().unwrap().to_owned()]
    );
    assert_eq!(sent.reply_to_platform_message_id.as_deref(), Some("m1"));
    assert_eq!(sent.client.as_deref(), Some("wuphf-nvim"));
    let echo = plugin
        .wait_push("message", |p| {
            field(p, "sent_by") == Some(&Value::from("wuphf-nvim"))
        })
        .await;
    assert_eq!(field(&echo, "direction"), Some(&Value::from("outgoing")));
    assert_eq!(
        field(
            field(&echo, "attachments")
                .unwrap()
                .as_array()
                .unwrap()
                .first()
                .unwrap(),
            "kind"
        ),
        Some(&Value::from("image"))
    );

    // And back down again.
    let target = dir.join("cache/copy.png");
    let reply = plugin
        .call(
            4,
            "download",
            map(&[
                ("media_id", media_ids[0].clone()),
                ("path", target.to_str().unwrap().into()),
                ("size", 300_000.into()),
                ("client_ref", "dl-1".into()),
            ]),
        )
        .await;
    assert_eq!(
        field(field(&reply, "result").unwrap(), "bytes"),
        Some(&Value::from(300_000))
    );
    assert_eq!(std::fs::read(&target).unwrap(), vec![7u8; 300_000]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn failures_come_back_as_errors() {
    let mut plugin = Plugin::start().await;
    let unknown = plugin.call(5, "nope", Value::Nil).await;
    assert_eq!(
        field(&unknown, "error"),
        Some(&Value::from("unknown method nope"))
    );
    let bad = plugin.call(6, "get_messages", map(&[])).await;
    assert!(
        field(&bad, "error")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("bad parameters")
    );
    let missing = plugin
        .call(
            7,
            "send",
            map(&[
                ("connector_id", "wa".into()),
                ("chat_id", "c1".into()),
                ("files", Value::Array(vec!["/no/such/file.png".into()])),
            ]),
        )
        .await;
    assert!(
        field(&missing, "error")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("/no/such/file.png")
    );
    plugin.core.state().fail_sends = Some("connector offline".into());
    let failed = plugin
        .call(
            8,
            "send",
            map(&[
                ("connector_id", "wa".into()),
                ("chat_id", "c1".into()),
                ("text", "x".into()),
            ]),
        )
        .await;
    assert_eq!(
        field(&failed, "error"),
        Some(&Value::from("connector offline"))
    );
}

#[tokio::test]
async fn reconnects_with_backoff_when_the_core_goes_away() {
    let mut plugin = Plugin::start().await;
    plugin.connected().await;
    plugin.core.stop().await;
    let down = plugin
        .wait_push("connection", |p| {
            field(p, "state").and_then(Value::as_str) == Some("disconnected")
        })
        .await;
    assert!(field(&down, "retry_in_ms").is_some());
    assert!(field(&down, "error").is_some());
    plugin.core.restart().await;
    plugin.connected().await;

    // A reconnect call while connected resubscribes at once.
    let reply = plugin.call(9, "reconnect", Value::Nil).await;
    assert!(field(&reply, "error").is_none());
    plugin.connected().await;
}

#[tokio::test]
async fn the_sidecar_exits_when_neovim_closes_its_stdin() {
    let mut plugin = Plugin::start().await;
    plugin.to_sidecar.shutdown().await.unwrap();
    drop(plugin.to_sidecar);
    let result = tokio::time::timeout(Duration::from_secs(5), plugin.sidecar)
        .await
        .expect("exits within 5 s")
        .unwrap();
    assert!(result.is_ok());
}
