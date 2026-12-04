//! Chat names as parts (plan 099) and person names, like the Go connector's
//! `ChatNamer` (`connectors/whatsapp/internal/whatsapp/names.go`): a group's
//! subject, a person's names and number, a channel's name. The core renders
//! the topic names; nothing here tags or decorates one.
//!
//! People are named from the connector's own contacts table (saved full
//! names from contact syncs, push names from messages and history syncs).
//! whatsapp-rust has no business-name source, so the order is the Go one
//! without its business step: saved full name, then push name, then number.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::warn;
use whatsapp_rust::client::Client;
use whatsapp_rust::types::message::MessageInfo;
use whatsapp_rust::{Jid, Server};

use crate::chats::{forms_of, lid_pn};
use crate::contacts::{ContactNames, Contacts};
use crate::groups::GroupDirectory;
use wuphf_proto::connector as pb;

/// A person as the connector can name them: the phone number (or the id when
/// no number is known) and the names on record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Person {
    pub number: String,
    pub names: ContactNames,
}

impl Person {
    /// The person's display name ("Alice Smith", "Ali (1555)", "1555").
    pub fn name(&self) -> String {
        format_person_name(&self.number, &self.names)
    }
}

/// Resolves the names the core names mirror threads from, and the names of
/// people. Group subjects are cached in the shared [`GroupDirectory`]; names
/// come from the [`Contacts`] table.
pub struct ChatTitles {
    groups: Arc<GroupDirectory>,
    contacts: Arc<Contacts>,
    /// Channel names by channel JID, with when they were fetched.
    channels: Mutex<HashMap<String, (String, Instant)>>,
}

/// How long a channel's title is reused before it is asked again, like the Go
/// connector's title TTL: a renamed channel is picked up after that.
const CHANNEL_TTL: Duration = Duration::from_secs(5 * 60);

/// The story feed's name (plan 094): its topic is named by the core's
/// status template (plan 099).
pub fn status_name() -> pb::ChatName {
    pb::ChatName {
        kind: pb::ChatKind::Status.into(),
        ..Default::default()
    }
}

/// The name of a broadcast chat: the story feed's, and none for a broadcast
/// list (its messages go to each person's direct chat).
pub fn broadcast_name(chat: &Jid) -> Option<pb::ChatName> {
    crate::posting::is_status_broadcast(chat).then(status_name)
}

impl ChatTitles {
    pub fn new(groups: Arc<GroupDirectory>, contacts: Arc<Contacts>) -> Self {
        Self {
            groups,
            contacts,
            channels: Mutex::default(),
        }
    }

    pub fn contacts(&self) -> &Contacts {
        &self.contacts
    }

    pub fn groups(&self) -> &GroupDirectory {
        &self.groups
    }

    /// The chat's name as parts, or `None` when nothing names the chat yet
    /// (the core then keeps the name it has).
    pub async fn name(&self, client: &Client, info: &MessageInfo) -> Option<pb::ChatName> {
        let chat = info.source.chat.to_non_ad();
        self.name_of(client, &chat, info.source.is_from_me).await
    }

    /// `chat`'s name as parts; `is_from_me` as for [`dm_name`].
    pub async fn name_of(
        &self,
        client: &Client,
        chat: &Jid,
        is_from_me: bool,
    ) -> Option<pb::ChatName> {
        match chat.server {
            Server::Group => self.groups.identity(client, chat).await?.0,
            Server::Pn | Server::Lid => self.dm_name(client, chat, is_from_me).await,
            Server::Newsletter => self.channel_name(client, chat).await,
            Server::Broadcast => broadcast_name(chat),
            _ => None,
        }
    }

    /// Drop what is cached about `chat`, so its name is looked up afresh
    /// (plan 099: the core asks before a /resync).
    pub fn forget(&self, chat: &Jid) {
        match chat.server {
            Server::Group => self.groups.forget(chat),
            Server::Newsletter => {
                self.channels.lock().unwrap().remove(&chat.to_string());
            }
            _ => {}
        }
    }

    /// A channel's name, from WhatsApp, reused for [`CHANNEL_TTL`]. A miss
    /// reads every followed channel (the one query an Android client can
    /// read, [`crate::channels`]) and keeps each one's name. A failed lookup
    /// names nothing (logged); only a non-empty name is cached.
    async fn channel_name(&self, client: &Client, channel: &Jid) -> Option<pb::ChatName> {
        let key = channel.to_string();
        if let Some(title) = fresh(self.channels.lock().unwrap().get(&key), Instant::now()) {
            return titled(pb::ChatKind::Channel, &title);
        }
        let followed = match crate::channels::subscribed(client).await {
            Ok(followed) => followed,
            Err(error) => {
                // Logged in full: a failure here names the topic by its id.
                warn!(%error, %channel, "could not look a WhatsApp channel's name up");
                return None;
            }
        };
        let now = Instant::now();
        let mut cached = self.channels.lock().unwrap();
        for followed in &followed {
            let title = followed.name.trim();
            if !title.is_empty() {
                cached.insert(followed.jid.to_string(), (title.to_owned(), now));
            }
        }
        let (title, _) = cached.get(&key)?;
        titled(pb::ChatKind::Channel, title)
    }

    /// A DM's name from the contacts table. `is_from_me` says the owner's
    /// side is the one speaking, so a bare number is no name.
    pub async fn dm_name(
        &self,
        client: &Client,
        chat: &Jid,
        is_from_me: bool,
    ) -> Option<pb::ChatName> {
        let person = self.person(client, chat, None).await;
        dm_name(is_from_me, &person.number, &person.names)
    }

    /// Look a person up under their JID, its other (phone or LID) form when
    /// the client knows the mapping, and `phone` when the caller has the
    /// phone form at hand (a group notification's participant).
    pub async fn person(&self, client: &Client, jid: &Jid, phone: Option<&Jid>) -> Person {
        let jid = jid.to_non_ad();
        let mapping = lid_pn(client, &jid).await;
        let mapping = mapping
            .as_ref()
            .map(|(lid, pn)| (lid.as_str(), pn.as_str()));
        let mut forms = forms_of(&jid, mapping);
        let phone = phone.map(Jid::to_non_ad);
        if let Some(phone) = &phone {
            let form = phone.to_string();
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
        Person {
            number: number_of(&jid, mapping, phone.as_ref()),
            names: self.contacts.get(forms).await,
        }
    }
}

/// A person's phone number: a phone JID's user part, the mapped number of a
/// LID, the phone form the caller had, or else the JID's user part.
pub fn number_of(jid: &Jid, mapping: Option<(&str, &str)>, phone: Option<&Jid>) -> String {
    if jid.server == Server::Pn {
        return jid.user.to_string();
    }
    if let Some((_, pn)) = mapping {
        return pn.to_owned();
    }
    if let Some(phone) = phone {
        return phone.user.to_string();
    }
    jid.user.to_string()
}

/// A DM's name: the contact's names for either side when a saved or push
/// name is known (so a DM the owner starts is named too); the number when
/// the other party wrote and nothing else is known; otherwise `None`. A
/// name appears only from real data, so a restart never renames a thread to
/// something worse.
pub fn dm_name(is_from_me: bool, number: &str, names: &ContactNames) -> Option<pb::ChatName> {
    if is_from_me && !names.is_named() {
        return None;
    }
    Some(person_parts(number, names))
}

/// A person's name as parts (plan 099): what [`format_person_name`] joins
/// into one string, for the core to render. whatsapp-rust knows no business
/// names; a first name alone is not shown, as there.
pub fn person_parts(number: &str, names: &ContactNames) -> pb::ChatName {
    let part = |name: &Option<String>| {
        name.as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    };
    pb::ChatName {
        kind: pb::ChatKind::Direct.into(),
        saved: part(&names.full_name),
        push: part(&names.push_name),
        number: number.to_owned(),
        ..Default::default()
    }
}

/// A cached title still within [`CHANNEL_TTL`] at `now`.
fn fresh(entry: Option<&(String, Instant)>, now: Instant) -> Option<String> {
    let (title, fetched_at) = entry?;
    (now.duration_since(*fetched_at) < CHANNEL_TTL).then(|| title.clone())
}

/// A name as one plain string, for a notice: a person as
/// [`format_person_name`] joins them, anything else its title (in its
/// community).
pub fn display(name: &pb::ChatName) -> String {
    if name.kind() == pb::ChatKind::Direct && !name.number.is_empty() {
        let names = ContactNames {
            full_name: (!name.saved.is_empty()).then(|| name.saved.clone()),
            first_name: None,
            push_name: (!name.push.is_empty()).then(|| name.push.clone()),
        };
        return format_person_name(&name.number, &names);
    }
    crate::community::community_name(
        (!name.community.is_empty()).then_some(name.community.as_str()),
        &name.title,
    )
}

/// A chat named by its own title (a group, a channel); `None` when the title
/// is empty.
pub fn titled(kind: pb::ChatKind, title: &str) -> Option<pb::ChatName> {
    let title = title.trim();
    (!title.is_empty()).then(|| pb::ChatName {
        kind: kind.into(),
        title: title.to_owned(),
        ..Default::default()
    })
}

/// A person by descending specificity, like the Go `formatPersonName`
/// without its business step: a saved full name alone; else the push name
/// with the number in brackets; else the number. No `+`, as in Go.
pub fn format_person_name(number: &str, names: &ContactNames) -> String {
    let named = |name: &Option<String>| {
        name.as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    if let Some(full) = named(&names.full_name) {
        return full;
    }
    match named(&names.push_name) {
        Some(push) => format!("{push} ({number})"),
        None => number.to_owned(),
    }
}

/// A name as the core's default topic templates render it (plan 099), so
/// the tests read as the topic names this connector gave before.
#[cfg(test)]
pub(crate) fn shown(name: &pb::ChatName) -> String {
    let person = || match (
        name.saved.as_str(),
        name.push.as_str(),
        name.number.as_str(),
    ) {
        (saved, _, _) if !saved.is_empty() => saved.to_owned(),
        (_, push, number) if !push.is_empty() && !number.is_empty() => format!("{push} ({number})"),
        (_, push, _) if !push.is_empty() => push.to_owned(),
        (_, _, number) if !number.is_empty() => number.to_owned(),
        _ => name.title.clone(),
    };
    match name.kind() {
        pb::ChatKind::Direct => format!("[P] {}", person()),
        pb::ChatKind::Group if !name.community.is_empty() => {
            format!("[G] {} › {}", name.community, name.title)
        }
        pb::ChatKind::Group | pb::ChatKind::Community => format!("[G] {}", name.title),
        pb::ChatKind::Channel => format!("[C] {}", name.title),
        pb::ChatKind::Status => "📢 Status".to_owned(),
        pb::ChatKind::Unspecified => name.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown_dm(is_from_me: bool, names: &ContactNames) -> Option<String> {
        dm_name(is_from_me, "1555", names).map(|name| shown(&name))
    }

    fn names(full: Option<&str>, push: Option<&str>) -> ContactNames {
        ContactNames {
            full_name: full.map(str::to_owned),
            first_name: None,
            push_name: push.map(str::to_owned),
        }
    }

    #[test]
    fn a_person_is_named_by_full_name_then_push_name_then_number() {
        assert_eq!(
            format_person_name("1555", &names(Some("Alice Smith"), Some("Ali"))),
            "Alice Smith"
        );
        assert_eq!(
            format_person_name("1555", &names(None, Some("Ali"))),
            "Ali (1555)"
        );
        assert_eq!(format_person_name("1555", &names(None, Some("  "))), "1555");
        assert_eq!(format_person_name("1555", &names(Some(" "), None)), "1555");
        assert_eq!(format_person_name("1555", &ContactNames::default()), "1555");
        // A first name alone names nobody.
        let first_only = ContactNames {
            first_name: Some("Alice".into()),
            ..Default::default()
        };
        assert_eq!(format_person_name("1555", &first_only), "1555");
    }

    #[test]
    fn the_story_feed_is_titled_and_a_broadcast_list_is_not() {
        let status: Jid = "status@broadcast".parse().unwrap();
        let feed = broadcast_name(&status).unwrap();
        assert_eq!(
            (feed.kind(), shown(&feed).as_str()),
            (pb::ChatKind::Status, "📢 Status")
        );
        let list: Jid = "1234567890@broadcast".parse().unwrap();
        assert_eq!(broadcast_name(&list), None);
    }

    #[test]
    fn an_empty_title_names_nothing() {
        assert_eq!(titled(pb::ChatKind::Group, " "), None);
        let family = titled(pb::ChatKind::Group, " Family ").unwrap();
        assert_eq!(family.title, "Family");
        assert_eq!(shown(&family), "[G] Family");
    }

    #[test]
    fn a_dm_is_named_from_the_contact_on_either_side() {
        assert_eq!(
            shown_dm(false, &names(Some("Alice Smith"), None)).as_deref(),
            Some("[P] Alice Smith")
        );
        assert_eq!(
            shown_dm(false, &names(None, Some("Ali"))).as_deref(),
            Some("[P] Ali (1555)")
        );
        assert_eq!(
            shown_dm(false, &ContactNames::default()).as_deref(),
            Some("[P] 1555")
        );
        // A DM the owner starts is named after the known contact.
        assert_eq!(
            shown_dm(true, &names(Some("Alice Smith"), None)).as_deref(),
            Some("[P] Alice Smith")
        );
        assert_eq!(
            shown_dm(true, &names(None, Some("Ali"))).as_deref(),
            Some("[P] Ali (1555)")
        );
        // Nothing known: never the bare number from the owner's side.
        assert_eq!(dm_name(true, "1555", &ContactNames::default()), None);
    }

    #[test]
    fn the_number_prefers_the_phone_form() {
        let pn: Jid = "1555@s.whatsapp.net".parse().unwrap();
        let lid: Jid = "8888@lid".parse().unwrap();
        assert_eq!(number_of(&pn, None, None), "1555");
        assert_eq!(number_of(&lid, Some(("8888", "1555")), None), "1555");
        assert_eq!(number_of(&lid, None, Some(&pn)), "1555");
        assert_eq!(number_of(&lid, None, None), "8888");
    }

    #[test]
    fn a_channel_is_named_by_its_name() {
        let news = titled(pb::ChatKind::Channel, " News ").unwrap();
        assert_eq!(shown(&news), "[C] News");
        assert_eq!(titled(pb::ChatKind::Channel, "  "), None);
    }

    #[test]
    fn a_channel_title_is_reused_until_it_expires() {
        let fetched = Instant::now();
        let entry = ("News".to_owned(), fetched);
        assert_eq!(
            fresh(Some(&entry), fetched + Duration::from_secs(60)).as_deref(),
            Some("News")
        );
        assert_eq!(fresh(Some(&entry), fetched + CHANNEL_TTL), None);
        assert_eq!(fresh(None, fetched), None);
    }
}
