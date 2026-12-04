//! The project's own news for the owner (plan 097): the release notes built
//! into this binary, and the developer's notices from a signed feed. Each is
//! told once, through the notice chats; what was told is kept by id
//! ([`ReleaseNote::id`], [`Notice::key`]), so this module only decides.
//!
//! A release note is `release/notes/<version>.md`, embedded by `build.rs`.
//! The feed is `release/notices.toml`, signed with the release key under the
//! trusted comment [`NOTICES_COMMENT`] and fetched with its `.minisig`.

use std::collections::HashSet;

use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::Error;
use crate::http::Fetch;
use crate::verify::check_signature;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/release_notes.rs"));
}

/// Where the developer's notices are published: the file on `main`.
pub const NOTICES_FEED_URL: &str =
    "https://raw.githubusercontent.com/wuphf-rs/wuphf-ai/main/release/notices.toml";
/// The trusted comment the feed's signature carries, so no other file signed
/// with the release key (a release's checksums) passes as the feed.
pub const NOTICES_COMMENT: &str = "wuphf notices";
/// A feed larger than this is not one.
const FEED_LIMIT: u64 = 256 * 1024;
/// Nor is a signature larger than this.
const SIGNATURE_LIMIT: u64 = 4 * 1024;

/// One release's notes, as built into this binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNote {
    pub version: Version,
    pub text: String,
}

impl ReleaseNote {
    /// Its id among what the owner was told.
    pub fn id(&self) -> String {
        format!("release-notes/{}", self.version)
    }

    /// What the owner reads.
    pub fn message(&self) -> String {
        format!(
            "📝 What's new in wuphf {}\n\n{}",
            self.version,
            self.text.trim()
        )
    }
}

/// Every release note built into this binary, oldest first.
pub fn release_notes() -> Vec<ReleaseNote> {
    embedded::RELEASE_NOTES
        .iter()
        .map(|(version, text)| ReleaseNote {
            // build.rs parsed every name already.
            version: Version::parse(version).expect("an embedded note's version"),
            text: (*text).to_owned(),
        })
        .collect()
}

/// What the database has seen, deciding which notes are news.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    /// A new install: no announcements, no conversations. No note is news.
    Fresh,
    /// A database from before plan 097: conversations, no announcements.
    /// Only this version's note is news.
    Upgraded,
    /// Announcements were recorded: every note not yet told is news.
    Known,
}

impl History {
    pub fn of(announced: &HashSet<String>, has_conversations: bool) -> Self {
        match (announced.is_empty(), has_conversations) {
            (false, _) => History::Known,
            (true, true) => History::Upgraded,
            (true, false) => History::Fresh,
        }
    }
}

/// Which release notes to send at start, and which to only record as told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotesDecision {
    /// To send, oldest first; each recorded once sent.
    pub send: Vec<ReleaseNote>,
    /// To record without sending.
    pub quiet: Vec<ReleaseNote>,
}

/// The notes up to `current` not told yet, split by `history`; with
/// `enabled` off (`notices.release_notes`), all are recorded quietly, so
/// turning it on later sends no backlog. Notes newer than `current` (a dev
/// build ahead of its release) wait for that release.
pub fn decide_release_notes(
    notes: &[ReleaseNote],
    current: &Version,
    history: History,
    announced: &HashSet<String>,
    enabled: bool,
) -> NotesDecision {
    let mut decision = NotesDecision::default();
    for note in notes {
        if &note.version > current || announced.contains(&note.id()) {
            continue;
        }
        let news = match history {
            History::Fresh => false,
            History::Upgraded => &note.version == current,
            History::Known => true,
        };
        if news && enabled {
            decision.send.push(note.clone());
        } else {
            decision.quiet.push(note.clone());
        }
    }
    decision
}

/// The developer's notices, as the feed holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    pub notices: Vec<Notice>,
}

/// One notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// Unique forever: a core tells each id once.
    pub id: String,
    /// The core versions it is for; `None` for every version.
    pub versions: Option<VersionReq>,
    pub text: String,
}

impl Notice {
    /// Its id among what the owner was told.
    pub fn key(&self) -> String {
        format!("notice/{}", self.id)
    }

    /// What the owner reads.
    pub fn message(&self) -> String {
        format!("📣 From wuphf's developer\n\n{}", self.text.trim())
    }

    /// Whether a core at `version` should get it.
    pub fn is_for(&self, version: &Version) -> bool {
        self.versions
            .as_ref()
            .is_none_or(|versions| versions.matches(version))
    }
}

/// The feed file's shape. Unknown keys are ignored, so a newer feed still
/// reads on an older core.
#[derive(Deserialize)]
struct FeedFile {
    #[serde(default)]
    notice: Vec<NoticeEntry>,
}

#[derive(Deserialize)]
struct NoticeEntry {
    id: String,
    #[serde(default)]
    versions: Option<String>,
    text: String,
}

impl Feed {
    /// Read a feed's text. Every notice must have a non-empty, unique id and
    /// text, and a valid `versions` when it has one: a mistake rejects the
    /// whole feed, rather than sending part of it.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let text = std::str::from_utf8(data)
            .map_err(|error| Error::Verify(format!("the notices feed is not UTF-8: {error}")))?;
        let file: FeedFile = toml::from_str(text)
            .map_err(|error| Error::Verify(format!("the notices feed: {error}")))?;
        let mut ids = HashSet::new();
        let mut notices = Vec::new();
        for entry in file.notice {
            let id = entry.id.trim().to_owned();
            if id.is_empty() || entry.text.trim().is_empty() {
                return Err(Error::Verify(
                    "the notices feed: every notice needs an id and a text".into(),
                ));
            }
            if !ids.insert(id.clone()) {
                return Err(Error::Verify(format!(
                    "the notices feed: notice {id} appears twice"
                )));
            }
            let versions = entry
                .versions
                .map(|versions| {
                    VersionReq::parse(&versions).map_err(|error| {
                        Error::Verify(format!(
                            "the notices feed: notice {id}'s versions {versions:?}: {error}"
                        ))
                    })
                })
                .transpose()?;
            notices.push(Notice {
                id,
                versions,
                text: entry.text,
            });
        }
        Ok(Self { notices })
    }

    /// Check `signature` (the `.minisig`) is `public_key`'s on `data` under
    /// [`NOTICES_COMMENT`], then read the feed.
    pub fn verify(data: &[u8], signature: &str, public_key: &str) -> Result<Self, Error> {
        check_signature(data, signature, public_key, Some(NOTICES_COMMENT))?;
        Self::parse(data)
    }

    /// Fetch the feed at `url` and its signature at `url` + `.minisig`, and
    /// [`Self::verify`] it.
    pub async fn fetch(http: &dyn Fetch, url: &str, public_key: &str) -> Result<Self, Error> {
        let data = http.get(url, &[], FEED_LIMIT).await?;
        let signature = http
            .get(&format!("{url}.minisig"), &[], SIGNATURE_LIMIT)
            .await?;
        let signature = String::from_utf8(signature).map_err(|error| {
            Error::Verify(format!(
                "the notices feed's signature is not UTF-8: {error}"
            ))
        })?;
        Self::verify(&data, &signature, public_key)
    }

    /// The notices a core at `version` should get that it was not told yet,
    /// in feed order.
    pub fn due<'a>(&'a self, version: &Version, announced: &HashSet<String>) -> Vec<&'a Notice> {
        self.notices
            .iter()
            .filter(|notice| notice.is_for(version) && !announced.contains(&notice.key()))
            .collect()
    }
}

#[cfg(test)]
mod tests;
