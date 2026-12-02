//! Plan 093, end to end: what the import writes, routed by the real core.
//! These are the plan's STOP conditions: an imported topic is reused, a reply
//! to an imported message quotes it, an edit of one crosses, and a direct
//! chat imported under its phone number keeps its topic when the connector
//! later moves it to its LID.

use std::sync::Arc;

use wuphf_core::{Core, RoutingConfig};
use wuphf_model::{
    Action, ChatAddress, ChatFilter, Connector, ConnectorCapabilities, ConnectorId, Event,
    EventKind, IngestOutcome, NewMessage, Platform, Rule, RuleId, RuleKind, SourceAddress,
};
use wuphf_storage::InMemoryStorage;
use wuphf_watgbridge::{
    BridgeRows, ImportTarget, LidRow, LoginRows, PairRow, TopicRow, apply, translate,
};

const WHATSAPP: &str = "whatsapp-main";
const TELEGRAM: &str = "telegram-main";
const FORUM: &str = "telegram:channel:1234";

fn routing() -> RoutingConfig {
    RoutingConfig::new(
        vec![Rule {
            id: RuleId("wa".into()),
            flow: RuleKind::ManyToOne {
                source_connector: ConnectorId(WHATSAPP.into()),
                source_chats_filter: ChatFilter::All,
                destination_connector: ConnectorId(TELEGRAM.into()),
                destination_chat: ChatAddress::new(FORUM, None),
            },
        }],
        vec![
            Connector {
                id: ConnectorId(WHATSAPP.into()),
                platform: Platform::WhatsApp,
                capabilities: ConnectorCapabilities::default(),
            },
            Connector {
                id: ConnectorId(TELEGRAM.into()),
                platform: Platform::Telegram,
                capabilities: ConnectorCapabilities {
                    supports_sticker_packs: false,
                    supports_threads: true,
                    supports_topic_create: true,
                    supports_disappearing_timers: false,
                },
            },
        ],
    )
}

/// A core over a database a watgbridge import filled: a group (thread 7,
/// message wa-1 ↔ 70), a DM with a known LID (thread 8) and one without
/// (thread 9).
async fn imported() -> Core<InMemoryStorage> {
    let topic = |chat: &str, thread| TopicRow {
        wa_chat_id: chat.into(),
        tg_chat_id: -1001234,
        tg_thread_id: thread,
    };
    let bridge = BridgeRows {
        topics: vec![
            topic("1203@g.us", 7),
            topic("1555@s.whatsapp.net", 8),
            topic("1666@s.whatsapp.net", 9),
        ],
        pairs: vec![PairRow {
            wa_msg_id: "wa-1".into(),
            participant_id: "77@lid".into(),
            wa_chat_id: "1203@g.us".into(),
            tg_chat_id: -1001234,
            tg_thread_id: 7,
            tg_msg_id: 70,
        }],
        contacts: Vec::new(),
    };
    let login = LoginRows {
        lids: vec![LidRow {
            lid: "77".into(),
            pn: "1555".into(),
        }],
        own_users: Vec::new(),
    };
    let target = ImportTarget {
        rule_id: RuleId("wa".into()),
        whatsapp: ConnectorId(WHATSAPP.into()),
        telegram: ConnectorId(TELEGRAM.into()),
        telegram_platform: Platform::Telegram,
        forum_chat_id: FORUM.into(),
    };
    let storage = Arc::new(InMemoryStorage::default());
    apply(&*storage, &translate(&bridge, &login, &target))
        .await
        .unwrap();
    Core::new(storage, Arc::new(routing()))
}

fn message(id: &str) -> NewMessage {
    NewMessage {
        native_id: id.into(),
        author_id: "77@lid".into(),
        participant: Some("77@lid".into()),
        author_name: None,
        text: Some("hello".into()),
        spans: Vec::new(),
        attachments: Vec::new(),
        reply_to_native_id: None,
        sticker_pack: None,
        timestamp_ms: 1,
        disappearing: None,
        author_account: None,
        reply_to_chat_id: None,
    }
}

fn event(connector: &str, chat: &str, thread: Option<&str>, payload: EventKind) -> Event {
    Event {
        source: SourceAddress {
            connector_id: ConnectorId(connector.into()),
            address: ChatAddress::new(chat, thread.map(str::to_owned)),
            chat_title: None,
        },
        payload,
    }
}

fn routed(outcome: IngestOutcome) -> Vec<wuphf_model::Dispatch> {
    match outcome {
        IngestOutcome::Routed { dispatches, .. } => dispatches,
        other => panic!("expected a routed outcome, got {other:?}"),
    }
}

/// The one dispatch, into thread `thread` of the forum, opening nothing.
fn into_topic(dispatches: &[wuphf_model::Dispatch], thread: &str) -> Action {
    assert_eq!(dispatches.len(), 1, "{dispatches:#?}");
    let dispatch = &dispatches[0];
    assert_eq!(dispatch.to.address.chat_id, FORUM);
    assert_eq!(dispatch.to.address.thread_id.as_deref(), Some(thread));
    assert!(dispatch.to.create_thread.is_none(), "no topic is opened");
    dispatch.action.clone()
}

#[tokio::test]
async fn a_new_message_goes_to_the_imported_topic_without_an_info_card() {
    let core = imported().await;
    let new = message("wa-2");
    let dispatches = routed(
        core.ingest(event(
            WHATSAPP,
            "1203@g.us",
            None,
            EventKind::NewMessage(new),
        ))
        .await
        .unwrap(),
    );
    assert!(matches!(into_topic(&dispatches, "7"), Action::Send { .. }));
}

#[tokio::test]
async fn a_direct_chat_is_found_under_its_lid_and_its_phone_number() {
    let core = imported().await;
    for (chat, id) in [("77@lid", "wa-2"), ("1555@s.whatsapp.net", "wa-3")] {
        let new = message(id);
        let dispatches = routed(
            core.ingest(event(WHATSAPP, chat, None, EventKind::NewMessage(new)))
                .await
                .unwrap(),
        );
        into_topic(&dispatches, "8");
    }
}

#[tokio::test]
async fn a_telegram_reply_to_an_imported_message_quotes_its_whatsapp_copy() {
    let core = imported().await;
    let mut reply = message("71");
    reply.reply_to_native_id = Some("70".into());
    let dispatches = routed(
        core.ingest(event(
            TELEGRAM,
            FORUM,
            Some("7"),
            EventKind::NewMessage(reply),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(dispatches.len(), 1, "{dispatches:#?}");
    assert_eq!(dispatches[0].to.address.chat_id, "1203@g.us");
    let Action::Send { reply, .. } = &dispatches[0].action else {
        panic!("a reply is a send");
    };
    let quote = reply
        .as_ref()
        .expect("the reply quotes the imported message");
    assert_eq!(quote.native_id, "wa-1");
    assert_eq!(quote.participant.as_deref(), Some("77@lid"));
}

#[tokio::test]
async fn a_whatsapp_edit_of_an_imported_message_edits_its_telegram_copy() {
    let core = imported().await;
    let edit = EventKind::Edit {
        native_id: "wa-1".into(),
        text: Some("edited".into()),
        spans: Vec::new(),
    };
    let dispatches = routed(
        core.ingest(event(WHATSAPP, "1203@g.us", None, edit))
            .await
            .unwrap(),
    );
    let Action::Edit { native_id, message } = into_topic(&dispatches, "7") else {
        panic!("an edit is an edit");
    };
    assert_eq!(native_id, "70");
    assert_eq!(message.text.as_deref(), Some("edited"));
}

#[tokio::test]
async fn a_phone_keyed_direct_chat_keeps_its_topic_when_moved_to_its_lid() {
    let core = imported().await;
    core.migrate_identity(
        ConnectorId(WHATSAPP.into()),
        ChatAddress::new("1666@s.whatsapp.net", None),
        ChatAddress::new("88@lid", None),
    )
    .await
    .unwrap();
    let new = message("wa-2");
    let dispatches = routed(
        core.ingest(event(WHATSAPP, "88@lid", None, EventKind::NewMessage(new)))
            .await
            .unwrap(),
    );
    into_topic(&dispatches, "9");
}
