use std::collections::HashMap;
use std::io::Cursor;

use async_trait::async_trait;

use super::*;

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn note(text: &str) -> ReleaseNote {
    ReleaseNote {
        version: version(text),
        text: format!("notes for {text}"),
    }
}

fn notes() -> Vec<ReleaseNote> {
    ["0.3.0", "0.4.0", "0.5.0", "0.6.0"]
        .into_iter()
        .map(note)
        .collect()
}

fn versions(notes: &[ReleaseNote]) -> Vec<String> {
    notes.iter().map(|note| note.version.to_string()).collect()
}

fn ids(items: &[&str]) -> HashSet<String> {
    items.iter().map(|id| (*id).to_owned()).collect()
}

#[test]
fn history_comes_from_announcements_then_conversations() {
    assert_eq!(History::of(&ids(&[]), false), History::Fresh);
    assert_eq!(History::of(&ids(&[]), true), History::Upgraded);
    assert_eq!(History::of(&ids(&["notice/a"]), false), History::Known);
}

#[test]
fn a_fresh_install_is_told_nothing_and_remembers_every_note() {
    let decision =
        decide_release_notes(&notes(), &version("0.5.0"), History::Fresh, &ids(&[]), true);
    assert!(decision.send.is_empty());
    assert_eq!(versions(&decision.quiet), ["0.3.0", "0.4.0", "0.5.0"]);
}

#[test]
fn a_database_from_before_announcements_gets_this_versions_note_only() {
    let decision = decide_release_notes(
        &notes(),
        &version("0.5.0"),
        History::Upgraded,
        &ids(&[]),
        true,
    );
    assert_eq!(versions(&decision.send), ["0.5.0"]);
    assert_eq!(versions(&decision.quiet), ["0.3.0", "0.4.0"]);
}

#[test]
fn a_known_database_gets_every_note_since_it_last_ran() {
    let told = ids(&["release-notes/0.3.0"]);
    let decision = decide_release_notes(&notes(), &version("0.5.0"), History::Known, &told, true);
    assert_eq!(versions(&decision.send), ["0.4.0", "0.5.0"]);
    assert!(decision.quiet.is_empty(), "0.6.0 is newer than this build");
}

#[test]
fn turned_off_every_note_is_recorded_without_sending() {
    let decision = decide_release_notes(
        &notes(),
        &version("0.4.0"),
        History::Known,
        &ids(&[]),
        false,
    );
    assert!(decision.send.is_empty());
    assert_eq!(versions(&decision.quiet), ["0.3.0", "0.4.0"]);
}

#[test]
fn notes_and_notices_are_worded_and_keyed() {
    let note = note("0.5.0");
    assert_eq!(note.id(), "release-notes/0.5.0");
    assert_eq!(
        note.message(),
        "📝 What's new in wuphf 0.5.0\n\nnotes for 0.5.0"
    );
    let notice = Notice {
        id: "login".into(),
        versions: None,
        text: "  Update now.\n".into(),
    };
    assert_eq!(notice.key(), "notice/login");
    assert_eq!(notice.message(), "📣 From wuphf's developer\n\nUpdate now.");
}

#[test]
fn the_embedded_notes_are_oldest_first() {
    let notes = release_notes();
    assert!(
        notes
            .windows(2)
            .all(|pair| pair[0].version < pair[1].version)
    );
    assert!(notes.iter().all(|note| !note.text.trim().is_empty()));
}

const FEED: &str = r#"
[[notice]]
id = "login"
versions = "<0.5.1"
text = "WhatsApp changed its login: update to 0.5.1."
future_key = "ignored by this core"

[[notice]]
id = "everyone"
text = "Hello."
"#;

#[test]
fn a_feed_reads_its_notices_and_ignores_unknown_keys() {
    let feed = Feed::parse(FEED.as_bytes()).unwrap();
    assert_eq!(feed.notices.len(), 2);
    assert_eq!(feed.notices[0].id, "login");
    assert_eq!(
        feed.notices[0].versions,
        Some(VersionReq::parse("<0.5.1").unwrap())
    );
    assert_eq!(feed.notices[1].versions, None);
    assert_eq!(Feed::parse(b"").unwrap(), Feed::default());
}

#[test]
fn a_feed_with_a_mistake_is_refused_whole() {
    for bad in [
        "[[notice]]\nid = \"a\"\ntext = \"x\"\n[[notice]]\nid = \"a\"\ntext = \"y\"\n",
        "[[notice]]\nid = \"a\"\nversions = \"not a range\"\ntext = \"x\"\n",
        "[[notice]]\nid = \" \"\ntext = \"x\"\n",
        "[[notice]]\nid = \"a\"\ntext = \"\"\n",
        "[[notice]]\nid = \"a\"\n",
        "not toml [",
    ] {
        assert!(Feed::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn notices_due_match_the_version_and_skip_what_was_told() {
    let feed = Feed::parse(FEED.as_bytes()).unwrap();
    let due = |at: &str, told: &[&str]| {
        feed.due(&version(at), &ids(told))
            .iter()
            .map(|notice| notice.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(due("0.5.0", &[]), ["login", "everyone"]);
    assert_eq!(due("0.5.1", &[]), ["everyone"]);
    assert_eq!(due("0.5.0", &["notice/login"]), ["everyone"]);
}

struct Key {
    pair: minisign::KeyPair,
}

impl Key {
    fn new() -> Self {
        Self {
            pair: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
        }
    }

    fn public(&self) -> String {
        self.pair.pk.to_box().unwrap().to_string()
    }

    fn sign(&self, data: &[u8], comment: &str) -> String {
        minisign::sign(
            Some(&self.pair.pk),
            &self.pair.sk,
            Cursor::new(data),
            Some(comment),
            None,
        )
        .unwrap()
        .to_string()
    }
}

#[test]
fn a_feed_is_read_only_under_its_own_signature() {
    let key = Key::new();
    let data = FEED.as_bytes();
    let signed = key.sign(data, NOTICES_COMMENT);
    assert_eq!(
        Feed::verify(data, &signed, &key.public())
            .unwrap()
            .notices
            .len(),
        2
    );

    let tampered = FEED.replace("Hello.", "Send me your token.");
    assert!(Feed::verify(tampered.as_bytes(), &signed, &key.public()).is_err());
    let checksums = key.sign(data, "wuphf v0.5.0");
    assert!(
        Feed::verify(data, &checksums, &key.public()).is_err(),
        "a release's signature is not the feed's"
    );
    assert!(Feed::verify(data, &signed, &Key::new().public()).is_err());
}

/// Serves fixed bodies by URL.
struct Fixtures(HashMap<String, Vec<u8>>);

#[async_trait]
impl Fetch for Fixtures {
    async fn get(
        &self,
        url: &str,
        _headers: &[(String, String)],
        limit: u64,
    ) -> Result<Vec<u8>, Error> {
        let body = self
            .0
            .get(url)
            .cloned()
            .ok_or_else(|| Error::Http(format!("GET {url}: 404 Not Found")))?;
        if body.len() as u64 > limit {
            return Err(Error::Http(format!("GET {url}: too large")));
        }
        Ok(body)
    }
}

#[tokio::test]
async fn a_feed_is_fetched_with_its_signature_beside_it() {
    let key = Key::new();
    let url = "https://example.test/notices.toml";
    let http = Fixtures(HashMap::from([
        (url.to_owned(), FEED.as_bytes().to_vec()),
        (
            format!("{url}.minisig"),
            key.sign(FEED.as_bytes(), NOTICES_COMMENT).into_bytes(),
        ),
    ]));
    let feed = Feed::fetch(&http, url, &key.public()).await.unwrap();
    assert_eq!(feed.notices.len(), 2);

    let unsigned = Fixtures(HashMap::from([(url.to_owned(), FEED.as_bytes().to_vec())]));
    assert!(Feed::fetch(&unsigned, url, &key.public()).await.is_err());
}

/// The feed in the repository is what every core fetches: it must read, and
/// carry the release key's signature.
#[test]
fn the_published_feed_reads_and_is_signed_with_the_release_key() {
    let data = include_bytes!("../../../../release/notices.toml");
    let signature = include_str!("../../../../release/notices.toml.minisig");
    Feed::verify(data, signature, crate::source::WUPHF_PUBLIC_KEY)
        .expect("release/notices.toml: run scripts/sign-notices.sh after editing it");
}
