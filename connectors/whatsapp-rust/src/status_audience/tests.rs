use super::*;
use std::collections::HashMap;

/// A LID store knowing the pairs it was given (phone number user → LID user).
struct Pairs(HashMap<String, String>);

impl Pairs {
    fn new(pairs: &[(&str, &str)]) -> Self {
        Self(
            pairs
                .iter()
                .map(|(pn, lid)| ((*pn).to_owned(), (*lid).to_owned()))
                .collect(),
        )
    }
}

impl LidStore for Pairs {
    async fn lid_for_pn(&self, pn: &Jid) -> Option<Jid> {
        let lid = self.0.get(pn.user.as_str())?;
        format!("{lid}@lid").parse().ok()
    }

    async fn pn_for_lid(&self, lid: &Jid) -> Option<Jid> {
        let (pn, _) = self
            .0
            .iter()
            .find(|(_, known)| *known == lid.user.as_str())?;
        format!("{pn}@s.whatsapp.net").parse().ok()
    }
}

fn jid(text: &str) -> Jid {
    text.parse().unwrap()
}

fn privacy(mode: StatusDistributionMode, listed: &[&str]) -> StatusPrivacyAction {
    let mut privacy = StatusPrivacyAction::default();
    privacy.mode = Some(mode.into());
    privacy.user_jid = listed.iter().map(|jid| (*jid).to_owned()).collect();
    privacy
}

fn sent_to(audience: &Audience) -> Vec<String> {
    audience.recipients.iter().map(Jid::to_string).collect()
}

#[test]
fn the_label_says_who_sees_the_stories() {
    assert_eq!(label(None), None);
    let label_of = |mode, listed: &[&str]| label(Some(&privacy(mode, listed))).unwrap();
    assert_eq!(
        label_of(StatusDistributionMode::CONTACTS, &[]),
        "My contacts"
    );
    assert_eq!(
        label_of(
            StatusDistributionMode::DENY_LIST,
            &["1@lid", "2@lid", "3@lid"]
        ),
        "My contacts except 3"
    );
    assert_eq!(
        label_of(StatusDistributionMode::ALLOW_LIST, &["1@lid"]),
        "Only 1 contact"
    );
    assert_eq!(
        label_of(StatusDistributionMode::ALLOW_LIST, &["1@lid", "2@lid"]),
        "Only 2 contacts"
    );

    let mut custom = privacy(StatusDistributionMode::CUSTOM_LIST, &[]);
    let mut family = CustomList::default();
    family.name = Some("Family".into());
    family.is_selected = Some(true);
    let mut work = CustomList::default();
    work.name = Some("Work".into());
    custom.custom_lists = vec![family, work];
    assert_eq!(label(Some(&custom)).as_deref(), Some("Family"));

    // `modes` stands in for an absent `mode`.
    let mut modes = StatusPrivacyAction::default();
    modes.modes = vec![StatusDistributionMode::CONTACTS.into()];
    assert_eq!(label(Some(&modes)).as_deref(), Some("My contacts"));
}

#[tokio::test]
async fn my_contacts_reach_every_saved_contact_once() {
    let store = Pairs::new(&[("111", "901")]);
    // One person saved under both addresses, one known by number only.
    let contacts = vec![
        jid("111@s.whatsapp.net"),
        jid("901@lid"),
        jid("222@s.whatsapp.net"),
    ];
    let audience = audience(
        &store,
        Some(&privacy(StatusDistributionMode::CONTACTS, &[])),
        contacts,
    )
    .await
    .unwrap();
    assert_eq!(audience.setting, StatusPrivacySetting::Contacts);
    assert_eq!(sent_to(&audience), ["901@lid", "222@s.whatsapp.net"]);
}

#[tokio::test]
async fn a_denied_person_is_left_out_under_either_address() {
    let store = Pairs::new(&[("111", "901"), ("333", "903")]);
    let contacts = vec![
        jid("111@s.whatsapp.net"),
        jid("333@s.whatsapp.net"),
        // Known by number only, and a LID-only person is denied: cannot be
        // told apart, so left out.
        jid("444@s.whatsapp.net"),
    ];
    let denied = ["901@lid", "999@lid"];
    let audience = audience(
        &store,
        Some(&privacy(StatusDistributionMode::DENY_LIST, &denied)),
        contacts,
    )
    .await
    .unwrap();
    assert_eq!(audience.setting, StatusPrivacySetting::DenyList);
    assert_eq!(sent_to(&audience), ["903@lid"]);
}

#[tokio::test]
async fn only_share_with_reaches_the_listed_people() {
    let store = Pairs::new(&[("111", "901")]);
    let audience = audience(
        &store,
        Some(&privacy(
            StatusDistributionMode::ALLOW_LIST,
            &["111@s.whatsapp.net", "902@lid", "not a jid"],
        )),
        vec![jid("555@s.whatsapp.net")],
    )
    .await
    .unwrap();
    assert_eq!(audience.setting, StatusPrivacySetting::AllowList);
    assert_eq!(sent_to(&audience), ["901@lid", "902@lid"]);
}

#[tokio::test]
async fn nothing_is_posted_without_a_known_audience() {
    let store = Pairs::new(&[]);
    let contacts = || vec![jid("555@s.whatsapp.net")];
    assert!(audience(&store, None, contacts()).await.is_err());
    assert!(
        audience(
            &store,
            Some(&privacy(StatusDistributionMode::CLOSE_FRIENDS, &[])),
            contacts()
        )
        .await
        .is_err()
    );
    assert!(
        audience(
            &store,
            Some(&privacy(StatusDistributionMode::ALLOW_LIST, &[])),
            contacts()
        )
        .await
        .is_err()
    );
}
