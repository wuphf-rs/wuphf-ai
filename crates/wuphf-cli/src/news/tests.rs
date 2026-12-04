use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Mutex;

use async_trait::async_trait;
use wuphf_model::{ChatAddress, ChatRef, ConnectorId, Conversation, ConversationId};
use wuphf_storage::{InMemoryStorage, TopologyStore};
use wuphf_update::Error;
use wuphf_update::news::NOTICES_COMMENT;

use super::*;

/// Records what the owner was told; fails every message when `failing`.
#[derive(Default)]
struct Owner {
    told: Mutex<Vec<String>>,
    failing: bool,
}

impl Tell for Owner {
    async fn tell(&self, text: &str) -> Result<()> {
        if self.failing {
            anyhow::bail!("no connector");
        }
        self.told.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

impl Owner {
    fn told(&self) -> Vec<String> {
        self.told.lock().unwrap().clone()
    }
}

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn notes() -> Vec<ReleaseNote> {
    ["0.4.0", "0.5.0"]
        .into_iter()
        .map(|v| ReleaseNote {
            version: version(v),
            text: format!("notes {v}"),
        })
        .collect()
}

async fn with_a_conversation(storage: &InMemoryStorage) {
    storage
        .put_conversation(Conversation {
            id: ConversationId::new(),
            rule_id: None,
            source: ChatRef {
                connector_id: ConnectorId("whatsapp".into()),
                address: ChatAddress::new("1@g.us", None),
            },
            endpoints: Vec::new(),
            title: None,
            icon: None,
            introduced: false,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn an_upgraded_core_tells_this_versions_note_then_nothing_twice() {
    let storage = InMemoryStorage::default();
    with_a_conversation(&storage).await;
    let owner = Owner::default();

    let sent = send_release_notes(&storage, &owner, &notes(), &version("0.5.0"), true)
        .await
        .unwrap();

    assert_eq!(sent, 1);
    assert_eq!(
        owner.told(),
        ["📝 What's new in wuphf 0.5.0\n\nnotes 0.5.0"]
    );
    let again = send_release_notes(&storage, &owner, &notes(), &version("0.5.0"), true)
        .await
        .unwrap();
    assert_eq!(again, 0);
    assert_eq!(
        storage.announced_ids().await.unwrap(),
        HashSet::from(["release-notes/0.4.0".into(), "release-notes/0.5.0".into()])
    );
}

#[tokio::test]
async fn a_fresh_install_is_told_nothing_but_its_next_update_is() {
    let storage = InMemoryStorage::default();
    let owner = Owner::default();
    let at_four = &notes()[..1];

    let sent = send_release_notes(&storage, &owner, at_four, &version("0.4.0"), true)
        .await
        .unwrap();
    assert_eq!(sent, 0);

    let sent = send_release_notes(&storage, &owner, &notes(), &version("0.5.0"), true)
        .await
        .unwrap();
    assert_eq!(sent, 1);
    assert_eq!(
        owner.told(),
        ["📝 What's new in wuphf 0.5.0\n\nnotes 0.5.0"]
    );
}

#[tokio::test]
async fn a_note_that_could_not_be_sent_is_tried_at_the_next_start() {
    let storage = InMemoryStorage::default();
    storage
        .record_announced(&["release-notes/0.4.0".into()], 1)
        .await
        .unwrap();
    let down = Owner {
        failing: true,
        ..Owner::default()
    };
    assert!(
        send_release_notes(&storage, &down, &notes(), &version("0.5.0"), true)
            .await
            .is_err()
    );

    let owner = Owner::default();
    let sent = send_release_notes(&storage, &owner, &notes(), &version("0.5.0"), true)
        .await
        .unwrap();
    assert_eq!(sent, 1);
}

/// Serves fixed bodies by URL.
struct Fixtures(HashMap<String, Vec<u8>>);

#[async_trait]
impl Fetch for Fixtures {
    async fn get(
        &self,
        url: &str,
        _headers: &[(String, String)],
        _limit: u64,
    ) -> Result<Vec<u8>, Error> {
        self.0
            .get(url)
            .cloned()
            .ok_or_else(|| Error::Http(format!("GET {url}: 404 Not Found")))
    }
}

const FEED: &str = r#"
[[notice]]
id = "login"
versions = "<0.5.1"
text = "Update to 0.5.1."

[[notice]]
id = "later"
versions = ">=0.6.0"
text = "Not for this core."
"#;

#[tokio::test]
async fn notices_for_this_version_are_relayed_once() {
    let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let public = pair.pk.to_box().unwrap().to_string();
    let signature = minisign::sign(
        Some(&pair.pk),
        &pair.sk,
        Cursor::new(FEED.as_bytes()),
        Some(NOTICES_COMMENT),
        None,
    )
    .unwrap()
    .to_string();
    let url = "https://example.test/notices.toml";
    let http = Fixtures(HashMap::from([
        (url.to_owned(), FEED.as_bytes().to_vec()),
        (format!("{url}.minisig"), signature.into_bytes()),
    ]));
    let storage = InMemoryStorage::default();
    let owner = Owner::default();

    let sent = relay_notices(&storage, &owner, &http, url, &public, &version("0.5.0"))
        .await
        .unwrap();
    assert_eq!(sent, 1);
    assert_eq!(
        owner.told(),
        ["📣 From wuphf's developer\n\nUpdate to 0.5.1."]
    );

    let again = relay_notices(&storage, &owner, &http, url, &public, &version("0.5.0"))
        .await
        .unwrap();
    assert_eq!(again, 0);

    let stranger = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let wrong_key = stranger.pk.to_box().unwrap().to_string();
    assert!(
        relay_notices(&storage, &owner, &http, url, &wrong_key, &version("0.4.0"))
            .await
            .is_err()
    );
    assert_eq!(owner.told().len(), 1);
}
