//! A chat's name as parts (plan 099). Connectors report what the platform
//! knows about a chat's name; the core renders the mirror topic's name from
//! it with the owner's templates (`[topics.names]`), so no connector tags or
//! decorates a name.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// What kind of chat a name belongs to: it picks the template.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    Direct,
    Group,
    Channel,
    /// A chat grouping others (a WhatsApp community, plan 085).
    Community,
    /// The account's story feed (WhatsApp status@broadcast, plan 094).
    Status,
    /// The core's own Calls chat (plan 094).
    Calls,
}

impl ChatKind {
    /// Every kind, in the order the settings list them.
    pub const ALL: [ChatKind; 6] = [
        ChatKind::Direct,
        ChatKind::Group,
        ChatKind::Channel,
        ChatKind::Community,
        ChatKind::Status,
        ChatKind::Calls,
    ];

    /// The word the config and the templates' `kind` use.
    pub fn as_str(self) -> &'static str {
        match self {
            ChatKind::Direct => "direct",
            ChatKind::Group => "group",
            ChatKind::Channel => "channel",
            ChatKind::Community => "community",
            ChatKind::Status => "status",
            ChatKind::Calls => "calls",
        }
    }
}

impl fmt::Display for ChatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChatKind {
    type Err = String;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        ChatKind::ALL
            .into_iter()
            .find(|kind| kind.as_str() == word)
            .ok_or_else(|| format!("unknown chat kind `{word}`"))
    }
}

/// A chat's name as parts. Every part is empty when unknown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatName {
    pub kind: ChatKind,
    /// The chat's own name: a group's subject, a channel's name, an
    /// Instagram thread's title. Empty for a WhatsApp direct chat.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// A direct chat's person: the address-book name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub saved: String,
    /// The name they set themselves.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub push: String,
    /// Their business name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub business: String,
    /// Their phone number, digits only; when none is known, the id the
    /// platform shows instead (an unmapped LID's user part).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub number: String,
    /// Their handle (Instagram).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// The plain name of the community a group belongs to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub community: String,
}

impl ChatName {
    /// A name of `kind` with no parts known.
    pub fn new(kind: ChatKind) -> Self {
        Self {
            kind,
            title: String::new(),
            saved: String::new(),
            push: String::new(),
            business: String::new(),
            number: String::new(),
            username: String::new(),
            community: String::new(),
        }
    }

    /// A name that is only its own title (a group, a channel).
    pub fn titled(kind: ChatKind, title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::new(kind)
        }
    }

    /// Whether any part names a person.
    pub fn names_person(&self) -> bool {
        [&self.saved, &self.push, &self.business, &self.number]
            .iter()
            .any(|part| !part.trim().is_empty())
    }

    /// The chat's best name, the templates' `name`. A person: their saved
    /// name, else `Business (Business)`, else `Push (number)`, else the
    /// number (what WhatsApp topics were always named). Anything else: its
    /// own title. Empty when nothing is known.
    pub fn display(&self) -> String {
        if !self.names_person() {
            return self.title.trim().to_owned();
        }
        let saved = self.saved.trim();
        if !saved.is_empty() {
            return saved.to_owned();
        }
        let business = self.business.trim();
        if !business.is_empty() {
            return format!("{business} (Business)");
        }
        let push = self.push.trim();
        let number = self.number.trim();
        match (push.is_empty(), number.is_empty()) {
            (false, false) => format!("{push} ({number})"),
            (false, true) => push.to_owned(),
            _ => number.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(saved: &str, business: &str, push: &str, number: &str) -> ChatName {
        ChatName {
            saved: saved.into(),
            business: business.into(),
            push: push.into(),
            number: number.into(),
            ..ChatName::new(ChatKind::Direct)
        }
    }

    #[test]
    fn a_person_is_named_as_whatsapp_topics_always_were() {
        assert_eq!(person("Alice", "Shop", "Al", "1555").display(), "Alice");
        assert_eq!(
            person("", "Shop", "Al", "1555").display(),
            "Shop (Business)"
        );
        assert_eq!(person("", "", "Al", "1555").display(), "Al (1555)");
        assert_eq!(person("", "", "", "1555").display(), "1555");
        assert_eq!(person("", "", "Al", "").display(), "Al");
    }

    #[test]
    fn anything_else_is_its_title() {
        assert_eq!(
            ChatName::titled(ChatKind::Group, " Family ").display(),
            "Family"
        );
        assert_eq!(ChatName::new(ChatKind::Group).display(), "");
        // An Instagram DM: its thread title, with a handle beside it.
        let dm = ChatName {
            username: "bob.ig".into(),
            ..ChatName::titled(ChatKind::Direct, "Bob")
        };
        assert_eq!(dm.display(), "Bob");
    }

    #[test]
    fn kinds_round_trip_their_words() {
        for kind in ChatKind::ALL {
            assert_eq!(kind.as_str().parse::<ChatKind>(), Ok(kind));
        }
        assert!("broadcast".parse::<ChatKind>().is_err());
    }

    #[test]
    fn empty_parts_are_left_out_when_stored() {
        let json = serde_json::to_string(&ChatName::titled(ChatKind::Group, "Family")).unwrap();
        assert_eq!(json, r#"{"kind":"group","title":"Family"}"#);
        let back: ChatName = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ChatName::titled(ChatKind::Group, "Family"));
    }
}
