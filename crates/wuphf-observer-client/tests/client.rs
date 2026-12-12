//! The client against the in-process fake core.

use std::sync::{Arc, Mutex};

use wuphf_observer_client::testing::FakeCore;
use wuphf_observer_client::{
    ClientConfig, ClientError, ObserverClient, Outgoing, PageRequest, Progress, pb,
};

fn config(core: &FakeCore, token: Option<&str>) -> ClientConfig {
    ClientConfig {
        endpoint: core.endpoint(),
        token: token.map(str::to_owned),
        client_name: "test-client".into(),
    }
}

fn message(id: &str, chat: &str, timestamp_ms: i64) -> pb::ObservedMessage {
    pb::ObservedMessage {
        connector_id: "wa".into(),
        chat_id: chat.into(),
        platform_message_id: id.into(),
        sender: "alice".into(),
        text: Some(format!("text {id}")),
        direction: pb::ObservedDirection::Incoming.into(),
        timestamp_ms,
        ..Default::default()
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wuphf-observer-client-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn lists_chats_and_pages_history_with_the_token() {
    let core = FakeCore::start(Some("secret")).await;
    core.state().chats.push(pb::ObservedChat {
        connector_id: "wa".into(),
        chat_id: "c1".into(),
        title: Some("Alice".into()),
        ..Default::default()
    });
    for (id, ts) in [("m1", 10), ("m2", 20), ("m3", 30)] {
        core.publish(message(id, "c1", ts));
    }
    core.publish(message("other", "c2", 40));

    let client = ObserverClient::connect(config(&core, Some("secret")))
        .await
        .unwrap();
    let chats = client.list_chats().await.unwrap();
    assert_eq!(chats[0].title.as_deref(), Some("Alice"));

    let page = PageRequest {
        connector_id: "wa".into(),
        chat_id: "c1".into(),
        before_ms: None,
        limit: 2,
    };
    let newest = client.get_messages(page.clone()).await.unwrap();
    let ids: Vec<_> = newest
        .iter()
        .map(|m| m.platform_message_id.as_str())
        .collect();
    assert_eq!(ids, ["m3", "m2"]);
    let older = client
        .get_messages(PageRequest {
            before_ms: Some(20),
            ..page
        })
        .await
        .unwrap();
    assert_eq!(older.len(), 1);
    assert_eq!(older[0].platform_message_id, "m1");
}

#[tokio::test]
async fn a_wrong_or_missing_token_is_refused() {
    let core = FakeCore::start(Some("secret")).await;
    for token in [None, Some("wrong"), Some("")] {
        let client = ObserverClient::connect(config(&core, token)).await.unwrap();
        match client.list_chats().await {
            Err(ClientError::Status(status)) => {
                assert_eq!(status.code(), tonic::Code::Unauthenticated)
            }
            other => panic!("expected unauthenticated, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn sends_name_the_client_and_arrive_on_the_live_stream() {
    let core = FakeCore::start(None).await;
    let client = ObserverClient::connect(config(&core, None)).await.unwrap();
    let mut live = client.subscribe().await.unwrap();

    let id = client
        .send(Outgoing {
            connector_id: "wa".into(),
            chat_id: "c1".into(),
            text: "hi".into(),
            reply_to_platform_message_id: Some("m1".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(id, "ack-1");
    let sent = core.state().sent[0].clone();
    assert_eq!(sent.client.as_deref(), Some("test-client"));
    assert_eq!(sent.reply_to_platform_message_id.as_deref(), Some("m1"));

    let echo = live.message().await.unwrap().unwrap();
    assert_eq!(echo.sent_by.as_deref(), Some("test-client"));
    assert_eq!(echo.text.as_deref(), Some("hi"));
}

#[tokio::test]
async fn a_dropped_subscription_ends_and_a_lazy_client_resubscribes_after_a_restart() {
    let mut core = FakeCore::start(None).await;
    let client = ObserverClient::connect_lazy(config(&core, None)).unwrap();
    let mut live = client.subscribe().await.unwrap();
    core.stop().await;
    assert!(matches!(live.message().await, Ok(None) | Err(_)));
    assert!(client.list_chats().await.is_err());

    core.restart().await;
    let mut live = client.subscribe().await.unwrap();
    core.publish(message("m9", "c1", 90));
    let delivered = live.message().await.unwrap().unwrap();
    assert_eq!(delivered.platform_message_id, "m9");
}

#[tokio::test]
async fn uploads_stream_a_file_with_progress_and_downloads_land_whole() {
    let core = FakeCore::start(Some("secret")).await;
    let client = ObserverClient::connect(config(&core, Some("secret")))
        .await
        .unwrap();
    let dir = scratch("media");
    let source = dir.join("clip.mp4");
    let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&source, &bytes).unwrap();

    let seen: Arc<Mutex<Vec<Progress>>> = Arc::default();
    let record = Arc::clone(&seen);
    let attachment = client
        .upload_file(&source, move |progress| {
            record.lock().unwrap().push(progress)
        })
        .await
        .unwrap();
    assert_eq!(attachment.kind, pb::attachment::Kind::Video as i32);
    assert_eq!(attachment.file_name.as_deref(), Some("clip.mp4"));
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.len() >= 3,
        "200 kB in 64 KiB frames reports several times"
    );
    assert_eq!(
        seen.last(),
        Some(&Progress {
            done: 200_000,
            total: Some(200_000)
        })
    );

    let target = dir.join("cache/nested/copy.mp4");
    let mut chunks = 0;
    let written = client
        .download_to(&attachment.media_id, &target, |_| chunks += 1)
        .await
        .unwrap();
    assert_eq!(written, 200_000);
    assert!(chunks > 1);
    assert_eq!(std::fs::read(&target).unwrap(), bytes);
    assert!(!dir.join("cache/nested/copy.mp4.part").exists());
}

#[tokio::test]
async fn a_failed_download_leaves_no_file() {
    let core = FakeCore::start(None).await;
    let client = ObserverClient::connect(config(&core, None)).await.unwrap();
    let dir = scratch("missing");
    let target = dir.join("never.bin");
    let error = client
        .download_to("no-such-media", &target, |_| {})
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Status(status) if status.code() == tonic::Code::NotFound));
    assert!(!target.exists());
    assert!(!dir.join("never.bin.part").exists());
}

#[tokio::test]
async fn uploading_a_missing_file_fails_before_any_call() {
    let core = FakeCore::start(None).await;
    let client = ObserverClient::connect(config(&core, None)).await.unwrap();
    let error = client
        .upload_file(std::path::Path::new("/nonexistent/file.png"), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Io(_)));
    assert!(core.state().media.is_empty());
}
