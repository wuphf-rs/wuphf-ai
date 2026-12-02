//! Who sees the owner's stories (plan 084; Go `statusAudience`): the
//! phone's status privacy, as the app-state sync hands it to whatsapp-rust,
//! turned into the label the core shows on a post's preview and the list a
//! story is sent to. whatsapp-rust sends a story only to an explicit list and
//! infers none, so the connector builds it the way the phone would:
//!
//! - "My contacts": every saved contact;
//! - "My contacts except…": every saved contact but the listed people;
//! - "Only share with…": the listed people;
//! - a custom list: the people of the selected lists.
//!
//! People are compared across their two addresses (phone number and LID).
//! With a deny list, a contact that cannot be compared with a listed person
//! (one is known only by phone number, the other only by LID) is left out:
//! a story never reaches a denied person under their other address. A
//! privacy not synced yet, or one this connector does not know ("close
//! friends"), posts nothing rather than guessing.

use whatsapp_rust::waproto::protobuf::EnumValue;
use whatsapp_rust::waproto::whatsapp::sync_action_value::StatusPrivacyAction;
use whatsapp_rust::waproto::whatsapp::sync_action_value::status_privacy_action::{
    CustomList, StatusDistributionMode,
};
use whatsapp_rust::{Jid, StatusPrivacySetting};

use crate::identity::LidStore;

/// The privacy's mode: the single `mode`, else the first of `modes`; `None`
/// for none, or one this connector does not know.
fn mode(privacy: &StatusPrivacyAction) -> Option<StatusDistributionMode> {
    privacy
        .mode
        .as_ref()
        .or_else(|| privacy.modes.first())
        .and_then(EnumValue::as_known)
}

/// The custom lists the owner picked.
fn selected(privacy: &StatusPrivacyAction) -> impl Iterator<Item = &CustomList> {
    privacy
        .custom_lists
        .iter()
        .filter(|list| list.is_selected == Some(true))
}

/// Who sees the owner's stories, for a post's preview: "My contacts", "My
/// contacts except 3", "Only 5 contacts", a custom list's name. `None` when
/// the privacy has not synced yet.
pub(crate) fn label(privacy: Option<&StatusPrivacyAction>) -> Option<String> {
    let privacy = privacy?;
    Some(match mode(privacy)? {
        StatusDistributionMode::CONTACTS => "My contacts".to_owned(),
        StatusDistributionMode::DENY_LIST => {
            format!("My contacts except {}", privacy.user_jid.len())
        }
        StatusDistributionMode::ALLOW_LIST => match privacy.user_jid.len() {
            1 => "Only 1 contact".to_owned(),
            count => format!("Only {count} contacts"),
        },
        StatusDistributionMode::CLOSE_FRIENDS => "Close friends".to_owned(),
        StatusDistributionMode::CUSTOM_LIST => {
            let names: Vec<&str> = selected(privacy)
                .filter_map(|list| list.name.as_deref())
                .collect();
            if names.is_empty() {
                "A custom list".to_owned()
            } else {
                names.join(", ")
            }
        }
        _ => return None,
    })
}

/// Where a story goes: the privacy setting the stanza names, and the people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Audience {
    pub setting: StatusPrivacySetting,
    pub recipients: Vec<Jid>,
}

/// One person, by the addresses known for them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Person {
    pn: Option<Jid>,
    lid: Option<Jid>,
}

impl Person {
    /// The address a story is sent to: the LID when known (status is
    /// LID-addressed), else the phone number.
    fn address(&self) -> Option<Jid> {
        self.lid.clone().or_else(|| self.pn.clone())
    }

    /// Whether the two can be compared: they share a kind of address.
    fn comparable(&self, other: &Person) -> bool {
        (self.lid.is_some() && other.lid.is_some()) || (self.pn.is_some() && other.pn.is_some())
    }

    fn same(&self, other: &Person) -> bool {
        let user = |a: &Option<Jid>, b: &Option<Jid>| match (a, b) {
            (Some(a), Some(b)) => a.user == b.user,
            _ => false,
        };
        user(&self.lid, &other.lid) || user(&self.pn, &other.pn)
    }
}

/// `jid` with both of its addresses, as far as the LID store knows them.
async fn person<L: LidStore>(store: &L, jid: &Jid) -> Person {
    let jid = jid.to_non_ad();
    if jid.is_lid() {
        Person {
            pn: store.pn_for_lid(&jid).await.map(|pn| pn.to_non_ad()),
            lid: Some(jid),
        }
    } else {
        Person {
            lid: store.lid_for_pn(&jid).await.map(|lid| lid.to_non_ad()),
            pn: Some(jid),
        }
    }
}

/// The people `jids` name (user JIDs only), each once.
async fn people<L: LidStore>(store: &L, jids: Vec<Jid>) -> Vec<Person> {
    let mut found: Vec<Person> = Vec::new();
    for jid in jids {
        if !(jid.is_pn() || jid.is_lid()) {
            continue;
        }
        let person = person(store, &jid).await;
        if !found.iter().any(|known| known.same(&person)) {
            found.push(person);
        }
    }
    found
}

fn parse(jids: &[String]) -> Vec<Jid> {
    jids.iter().filter_map(|jid| jid.parse().ok()).collect()
}

/// The audience of a story under `privacy`, from the saved `contacts`;
/// an `Err` says why nothing can be posted.
pub(crate) async fn audience<L: LidStore>(
    store: &L,
    privacy: Option<&StatusPrivacyAction>,
    contacts: Vec<Jid>,
) -> Result<Audience, String> {
    let privacy = privacy
        .ok_or("your status privacy has not synced from your phone yet; try again in a minute")?;
    let (setting, recipients) = match mode(privacy) {
        Some(StatusDistributionMode::CONTACTS) => (
            StatusPrivacySetting::Contacts,
            people(store, contacts).await,
        ),
        Some(StatusDistributionMode::DENY_LIST) => {
            let denied = people(store, parse(&privacy.user_jid)).await;
            let kept = people(store, contacts)
                .await
                .into_iter()
                .filter(|contact| {
                    denied
                        .iter()
                        .all(|denied| contact.comparable(denied) && !contact.same(denied))
                })
                .collect();
            (StatusPrivacySetting::DenyList, kept)
        }
        Some(StatusDistributionMode::ALLOW_LIST) => (
            StatusPrivacySetting::AllowList,
            people(store, parse(&privacy.user_jid)).await,
        ),
        Some(StatusDistributionMode::CUSTOM_LIST) => {
            let listed: Vec<Jid> = selected(privacy)
                .flat_map(|list| parse(&list.user_jid))
                .collect();
            (StatusPrivacySetting::AllowList, people(store, listed).await)
        }
        Some(StatusDistributionMode::CLOSE_FRIENDS) => {
            return Err(
                "your status privacy is \"close friends\", which this connector cannot post to yet"
                    .into(),
            );
        }
        _ => return Err("your status privacy names no audience this connector knows".into()),
    };
    let recipients: Vec<Jid> = recipients.iter().filter_map(Person::address).collect();
    if recipients.is_empty() {
        return Err("nobody would see this story: your status audience is empty".into());
    }
    Ok(Audience {
        setting,
        recipients,
    })
}

#[cfg(test)]
mod tests;
