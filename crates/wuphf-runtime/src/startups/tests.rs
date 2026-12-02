use super::*;
use crate::Observer;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wuphf_core::Core;
use wuphf_model::{Action, Dispatch};
use wuphf_settings::{LiveRouting, WuphfSchema, base, load};
use wuphf_storage::InMemoryStorage;

const CONFIG: &str = r#"
listen = "127.0.0.1:50051"
database_url = "sqlite://unused.sqlite"
notify = ["telegram-main:telegram:user:1"]

[[connectors]]
id = "telegram-main"
platform = "telegram"
token_env = "TG"
"#;

fn config_file() -> PathBuf {
    let path = std::env::temp_dir().join(format!("wuphf-startups-{}.toml", uuid::Uuid::new_v4()));
    std::fs::write(&path, CONFIG).unwrap();
    path
}

/// Startup notices sending through a core whose notice target is a Telegram
/// chat, while `enabled` is set, and the dispatches they make.
async fn notices(enabled: Arc<AtomicBool>) -> (StartupNotices, mpsc::Receiver<Dispatch>) {
    let schema = WuphfSchema::with_env(|name| Some(format!("secret-{name}")));
    let settings = Arc::new(
        load(
            schema,
            base(&config_file()).unwrap(),
            Arc::new(botconf::MemoryStorage::new()),
        )
        .await
        .unwrap(),
    );
    let storage = Arc::new(InMemoryStorage::default());
    let core = Arc::new(Core::new(Arc::clone(&storage), LiveRouting::new(settings)));
    let (tx, sent) = mpsc::channel(16);
    let sender = OwnerMessageSender::new(core, Arc::new(Observer::new(storage)), tx);
    let (notices, _task) = StartupNotices::spawn(sender, move || enabled.load(Ordering::SeqCst));
    (notices, sent)
}

async fn next_text(sent: &mut mpsc::Receiver<Dispatch>) -> Option<String> {
    let dispatch = tokio::time::timeout(Duration::from_millis(500), sent.recv())
        .await
        .ok()??;
    match dispatch.action {
        Action::Send { message, .. } => message.text,
        _ => None,
    }
}

#[test]
fn notices_name_what_started() {
    assert_eq!(
        Started::Core {
            version: "0.3.0".into()
        }
        .text(),
        "🟢 wuphf core 0.3.0 started"
    );
    assert_eq!(
        Started::Connector(ConnectorId("whatsapp-main".into())).text(),
        "🔌 whatsapp-main connected"
    );
    assert_eq!(
        Started::Provider("mediaconv".into()).text(),
        "🧩 Provider mediaconv connected"
    );
}

#[tokio::test]
async fn each_start_is_told_in_order_through_the_notice_targets() {
    let (notices, mut sent) = notices(Arc::new(AtomicBool::new(true))).await;

    notices.report(Started::Core {
        version: "0.3.0".into(),
    });
    notices.report(Started::Connector(ConnectorId("telegram-main".into())));
    // A reconnect is told again.
    notices.report(Started::Connector(ConnectorId("telegram-main".into())));

    assert_eq!(
        next_text(&mut sent).await.as_deref(),
        Some("🟢 wuphf core 0.3.0 started")
    );
    assert_eq!(
        next_text(&mut sent).await.as_deref(),
        Some("🔌 telegram-main connected")
    );
    assert_eq!(
        next_text(&mut sent).await.as_deref(),
        Some("🔌 telegram-main connected")
    );
}

#[tokio::test]
async fn turned_off_they_are_not_sent() {
    let enabled = Arc::new(AtomicBool::new(false));
    let (notices, mut sent) = notices(Arc::clone(&enabled)).await;

    notices.report(Started::Provider("mediaconv".into()));
    assert_eq!(next_text(&mut sent).await, None);

    // Read at each notice: turning them back on applies to the next one.
    enabled.store(true, Ordering::SeqCst);
    notices.report(Started::Provider("mediaconv".into()));
    assert_eq!(
        next_text(&mut sent).await.as_deref(),
        Some("🧩 Provider mediaconv connected")
    );
}
