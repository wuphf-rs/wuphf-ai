//! Writing an [`ImportPlan`] through the `Storage` traits: no SQL here.

use wuphf_storage::{MessageStore, StorageResult, TopologyStore};

use crate::translate::ImportPlan;

/// Write `plan` into `storage`. Endpoints and their aliases first, so every
/// conversation and copy written after them names known endpoints.
pub async fn apply<S>(storage: &S, plan: &ImportPlan) -> StorageResult<()>
where
    S: TopologyStore + MessageStore,
{
    for endpoint in &plan.endpoints {
        storage.put_endpoint(endpoint.clone()).await?;
    }
    for alias in &plan.aliases {
        storage.put_alias(alias.clone()).await?;
    }
    for link in &plan.links {
        storage.put_address_link(link.clone()).await?;
    }
    for conversation in &plan.conversations {
        storage.put_conversation(conversation.clone()).await?;
    }
    for message in &plan.messages {
        storage.put_message(message.clone()).await?;
    }
    for copy in &plan.received {
        storage.put_received_copy(copy.clone()).await?;
    }
    for copy in &plan.sent {
        storage.record_sent_copy(copy.clone()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{BridgeRows, LidRow, LoginRows, PairRow, TopicRow};
    use crate::target::ImportTarget;
    use crate::translate::translate;
    use wuphf_model::{ChatAddress, ConnectorId, Platform, RuleId};
    use wuphf_storage::{InMemoryStorage, SqliteStorage, Storage};

    fn plan() -> ImportPlan {
        let bridge = BridgeRows {
            topics: vec![TopicRow {
                wa_chat_id: "1555@s.whatsapp.net".into(),
                tg_chat_id: -1001234,
                tg_thread_id: 7,
            }],
            pairs: vec![PairRow {
                wa_msg_id: "wa-1".into(),
                participant_id: "77@lid".into(),
                wa_chat_id: "77@lid".into(),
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
        translate(
            &bridge,
            &login,
            &ImportTarget {
                rule_id: RuleId("wa".into()),
                whatsapp: ConnectorId("whatsapp-main".into()),
                telegram: ConnectorId("telegram-main".into()),
                telegram_platform: Platform::Telegram,
                forum_chat_id: "telegram:channel:1234".into(),
            },
        )
    }

    /// After an import, the core finds the conversation under the LID only,
    /// resolves the phone alias and the topic, and maps both copies.
    async fn imports_into<S: Storage>(storage: S) {
        let plan = plan();
        apply(&storage, &plan).await.unwrap();
        let whatsapp = ConnectorId("whatsapp-main".into());
        let telegram = ConnectorId("telegram-main".into());
        let rule = RuleId("wa".into());

        let conversation = storage
            .conversation_for_source(&rule, &whatsapp, &ChatAddress::new("77@lid", None))
            .await
            .unwrap()
            .expect("the conversation is under the LID");
        assert!(
            storage
                .conversation_for_source(
                    &rule,
                    &whatsapp,
                    &ChatAddress::new("1555@s.whatsapp.net", None)
                )
                .await
                .unwrap()
                .is_none()
        );
        let source = storage
            .resolve_endpoint(&whatsapp, &ChatAddress::new("1555@s.whatsapp.net", None))
            .await
            .unwrap()
            .expect("the phone form resolves");
        assert_eq!(source, conversation.endpoints[0]);
        assert_eq!(
            storage.canonical_chat_id(source).await.unwrap().as_deref(),
            Some("77@lid")
        );
        let topic = storage
            .resolve_endpoint(
                &telegram,
                &ChatAddress::new("telegram:channel:1234", Some("7".into())),
            )
            .await
            .unwrap()
            .expect("the topic resolves");
        assert_eq!(topic, conversation.endpoints[1]);

        let message_id = plan.messages[0].id;
        assert_eq!(
            storage.message_id_for_copy(source, "wa-1").await.unwrap(),
            Some(message_id)
        );
        assert_eq!(
            storage.message_id_for_copy(topic, "70").await.unwrap(),
            Some(message_id)
        );
        assert!(storage.is_sent_copy(topic, "70").await.unwrap());
        assert!(!storage.is_sent_copy(source, "wa-1").await.unwrap());
        assert_eq!(
            storage
                .linked_addresses(&whatsapp, &ChatAddress::new("77@lid", None))
                .await
                .unwrap(),
            [ChatAddress::new("1555@s.whatsapp.net", None)]
        );
        assert!(storage.has_conversations().await.unwrap());
    }

    #[tokio::test]
    async fn imports_into_memory() {
        imports_into(InMemoryStorage::default()).await;
    }

    #[tokio::test]
    async fn imports_into_sqlite() {
        let path = std::env::temp_dir().join(format!(
            "wuphf-import-{}.sqlite",
            wuphf_model::MessageId::new()
        ));
        imports_into(
            SqliteStorage::connect(&format!("sqlite://{}", path.display()))
                .await
                .unwrap(),
        )
        .await;
    }
}
