//! watgbridge's rows as wuphf model objects, with no I/O.
//!
//! - A topic becomes a conversation of the target rule: the WhatsApp chat as
//!   its source endpoint, the Telegram topic as its mirror. A direct chat
//!   watgbridge keyed by phone number is keyed by its LID when the login
//!   database knows it, as both wuphf connectors name it, with the phone
//!   form kept as an alias.
//! - A message pair becomes a message with a received WhatsApp copy and a
//!   sent Telegram copy, joined to its topic by Telegram chat and thread
//!   (watgbridge's chat column for a message does not always match its
//!   topic's: one is a phone JID, the other a LID).
//! - Every phone ↔ LID pair the login database knows becomes an address link.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use wuphf_model::{
    AddressLink, Alias, CALLS_CHAT_ID, ChatAddress, ChatRef, Conversation, ConversationId,
    Endpoint, EndpointId, Message, MessageCopy, MessageId, Platform,
};

use crate::source::{BridgeRows, ContactRow, LoginRows, PairRow, TopicRow, user_part};
use crate::target::{ImportTarget, forum_chat_id};

const PHONE_SERVER: &str = "s.whatsapp.net";
const STATUS_CHAT_ID: &str = "status@broadcast";
/// How many example ids the report names per reason.
const EXAMPLES: usize = 3;

/// Why something was not imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skip {
    /// In another Telegram chat than the rule's forum.
    OtherGroup,
    /// watgbridge's chat is not a supergroup, so it has no topics.
    NotAForum,
    /// A watgbridge pseudo-chat wuphf has no equivalent of.
    NoEquivalent,
    /// A second topic for a chat another topic was kept for.
    DuplicateTopic,
    /// A story: long expired.
    StatusMessage,
    /// A call note: it carries no call id to edit later.
    CallNote,
    /// A pair whose topic is unknown or was skipped.
    NoTopic,
    /// A pair without a Telegram message, or one whose Telegram message
    /// another pair already holds.
    TelegramCopy,
}

impl Skip {
    fn reason(self) -> &'static str {
        match self {
            Skip::OtherGroup => "in another Telegram group than the rule's",
            Skip::NotAForum => "the Telegram chat is not a forum supergroup",
            Skip::NoEquivalent => "a watgbridge pseudo-chat wuphf has no equivalent of",
            Skip::DuplicateTopic => "a second topic for the same chat (the newest was kept)",
            Skip::StatusMessage => "a story (long expired)",
            Skip::CallNote => "an old call note (no call id to edit)",
            Skip::NoTopic => "its topic is unknown or was skipped",
            Skip::TelegramCopy => "no Telegram message, or one another pair holds",
        }
    }
}

/// What the import does, told before and after it writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub groups: usize,
    pub direct_by_lid: usize,
    pub direct_by_phone: usize,
    pub channels: usize,
    pub status: bool,
    pub calls: bool,
    pub messages: usize,
    pub links: usize,
    /// Skipped topics by reason: how many, and a few of their chat ids.
    pub skipped_topics: BTreeMap<Skip, (usize, Vec<String>)>,
    /// Skipped message pairs by reason: how many, and a few message ids.
    pub skipped_pairs: BTreeMap<Skip, (usize, Vec<String>)>,
}

impl Report {
    pub fn topics(&self) -> usize {
        self.groups
            + self.direct_by_lid
            + self.direct_by_phone
            + self.channels
            + usize::from(self.status)
            + usize::from(self.calls)
    }

    fn skip(map: &mut BTreeMap<Skip, (usize, Vec<String>)>, skip: Skip, id: &str) {
        let (count, examples) = map.entry(skip).or_default();
        *count += 1;
        if examples.len() < EXAMPLES {
            examples.push(id.to_owned());
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Topics: {}", self.topics())?;
        writeln!(f, "  groups: {}", self.groups)?;
        writeln!(f, "  direct chats under their LID: {}", self.direct_by_lid)?;
        writeln!(
            f,
            "  direct chats under their phone number (no LID known): {}",
            self.direct_by_phone
        )?;
        writeln!(f, "  channels: {}", self.channels)?;
        writeln!(f, "  Status: {}", if self.status { "yes" } else { "no" })?;
        writeln!(f, "  Calls: {}", if self.calls { "yes" } else { "no" })?;
        writeln!(f, "Messages: {}", self.messages)?;
        writeln!(f, "Phone ↔ LID links: {}", self.links)?;
        for (what, skipped) in [
            ("topics", &self.skipped_topics),
            ("messages", &self.skipped_pairs),
        ] {
            for (skip, (count, examples)) in skipped {
                writeln!(
                    f,
                    "Skipped {count} {what}: {} (e.g. {})",
                    skip.reason(),
                    examples.join(", ")
                )?;
            }
        }
        Ok(())
    }
}

/// Everything the import writes, in the order [`crate::apply`] writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub endpoints: Vec<Endpoint>,
    pub aliases: Vec<Alias>,
    pub links: Vec<AddressLink>,
    pub conversations: Vec<Conversation>,
    pub messages: Vec<Message>,
    /// The WhatsApp copies, received: WhatsApp is taken as every message's
    /// origin, as watgbridge does not record which side a message came from.
    pub received: Vec<MessageCopy>,
    /// The Telegram copies, sent by the bridge.
    pub sent: Vec<MessageCopy>,
    pub report: Report,
}

/// A topic the import keeps.
struct Kept<'a> {
    row: &'a TopicRow,
    conversation_id: ConversationId,
    whatsapp: EndpointId,
    telegram: EndpointId,
}

/// What kind of chat a WhatsApp chat id names.
enum Kind {
    Group,
    Direct { phone: Option<String> },
    Channel,
    Status,
    Calls,
}

/// Translate watgbridge's rows into what the import writes for `target`.
pub fn translate(bridge: &BridgeRows, login: &LoginRows, target: &ImportTarget) -> ImportPlan {
    let mut plan = ImportPlan::default();
    let lid_of: HashMap<&str, &str> = login
        .lids
        .iter()
        .map(|row| (row.pn.as_str(), row.lid.as_str()))
        .collect();
    let pn_of: HashMap<&str, &str> = login
        .lids
        .iter()
        .map(|row| (row.lid.as_str(), row.pn.as_str()))
        .collect();

    // The newest Telegram message of each topic decides which of two topics
    // for one chat is kept.
    let mut newest: HashMap<(i64, i64), i64> = HashMap::new();
    for pair in &bridge.pairs {
        let entry = newest
            .entry((pair.tg_chat_id, pair.tg_thread_id))
            .or_default();
        *entry = (*entry).max(pair.tg_msg_id);
    }
    let mut by_chat: BTreeMap<String, (Kind, &TopicRow)> = BTreeMap::new();
    for row in &bridge.topics {
        let Some(forum) = forum_chat_id(row.tg_chat_id) else {
            Report::skip(
                &mut plan.report.skipped_topics,
                Skip::NotAForum,
                &row.wa_chat_id,
            );
            continue;
        };
        if forum != target.forum_chat_id {
            Report::skip(
                &mut plan.report.skipped_topics,
                Skip::OtherGroup,
                &row.wa_chat_id,
            );
            continue;
        }
        let Some((chat, kind)) = classify(&row.wa_chat_id, &lid_of) else {
            Report::skip(
                &mut plan.report.skipped_topics,
                Skip::NoEquivalent,
                &row.wa_chat_id,
            );
            continue;
        };
        let rank = |row: &TopicRow| {
            (
                newest.get(&(row.tg_chat_id, row.tg_thread_id)).copied(),
                row.tg_thread_id,
            )
        };
        match by_chat.get(&chat) {
            Some((_, kept)) if rank(kept) >= rank(row) => {
                Report::skip(
                    &mut plan.report.skipped_topics,
                    Skip::DuplicateTopic,
                    &row.wa_chat_id,
                );
            }
            Some((_, replaced)) => {
                let replaced = replaced.wa_chat_id.clone();
                Report::skip(
                    &mut plan.report.skipped_topics,
                    Skip::DuplicateTopic,
                    &replaced,
                );
                by_chat.insert(chat, (kind, row));
            }
            None => {
                by_chat.insert(chat, (kind, row));
            }
        }
    }

    let mut kept: HashMap<(i64, i64), Kept<'_>> = HashMap::new();
    for (chat, (kind, row)) in by_chat {
        let kept_topic = Kept {
            row,
            conversation_id: ConversationId::new(),
            whatsapp: EndpointId::new(),
            telegram: EndpointId::new(),
        };
        let report = &mut plan.report;
        match &kind {
            Kind::Group => report.groups += 1,
            Kind::Direct { phone: Some(_) } => report.direct_by_lid += 1,
            Kind::Direct { phone: None } => report.direct_by_phone += 1,
            Kind::Channel => report.channels += 1,
            Kind::Status => report.status = true,
            Kind::Calls => report.calls = true,
        }
        let thread = row.tg_thread_id.to_string();
        plan.endpoints.push(Endpoint {
            id: kept_topic.whatsapp,
            connector_id: target.whatsapp.clone(),
            platform: Platform::WhatsApp,
            chat_id: chat.clone(),
            thread_id: None,
        });
        plan.endpoints.push(Endpoint {
            id: kept_topic.telegram,
            connector_id: target.telegram.clone(),
            platform: target.telegram_platform.clone(),
            chat_id: target.forum_chat_id.clone(),
            thread_id: Some(thread.clone()),
        });
        plan.aliases.push(Alias {
            connector_id: target.whatsapp.clone(),
            address: ChatAddress::new(chat.clone(), None),
            endpoint_id: kept_topic.whatsapp,
            is_canonical: true,
        });
        if let Kind::Direct { phone: Some(phone) } = &kind {
            plan.aliases.push(Alias {
                connector_id: target.whatsapp.clone(),
                address: ChatAddress::new(phone.clone(), None),
                endpoint_id: kept_topic.whatsapp,
                is_canonical: false,
            });
        }
        plan.aliases.push(Alias {
            connector_id: target.telegram.clone(),
            address: ChatAddress::new(target.forum_chat_id.clone(), Some(thread)),
            endpoint_id: kept_topic.telegram,
            is_canonical: true,
        });
        // No title: the first title the chat reports renames the topic into
        // wuphf's form. No info card: the topic has existed for long.
        plan.conversations.push(Conversation {
            id: kept_topic.conversation_id,
            rule_id: Some(target.rule_id.clone()),
            source: ChatRef {
                connector_id: target.whatsapp.clone(),
                address: ChatAddress::new(chat, None),
            },
            endpoints: vec![kept_topic.whatsapp, kept_topic.telegram],
            title: None,
            icon: None,
            introduced: true,
        });
        kept.insert((row.tg_chat_id, row.tg_thread_id), kept_topic);
    }

    let names = Names::new(&bridge.contacts, &pn_of, &login.own_users);
    let mut telegram_ids: HashSet<(EndpointId, i64)> = HashSet::new();
    for pair in &bridge.pairs {
        let skip = |plan: &mut ImportPlan, skip: Skip| {
            Report::skip(&mut plan.report.skipped_pairs, skip, &pair.wa_msg_id)
        };
        let Some(topic) = kept.get(&(pair.tg_chat_id, pair.tg_thread_id)) else {
            skip(&mut plan, Skip::NoTopic);
            continue;
        };
        match topic.row.wa_chat_id.as_str() {
            STATUS_CHAT_ID => {
                skip(&mut plan, Skip::StatusMessage);
                continue;
            }
            CALLS_CHAT_ID => {
                skip(&mut plan, Skip::CallNote);
                continue;
            }
            _ => {}
        }
        if pair.tg_msg_id == 0 || !telegram_ids.insert((topic.telegram, pair.tg_msg_id)) {
            skip(&mut plan, Skip::TelegramCopy);
            continue;
        }
        let message = message(pair, topic, &names);
        plan.received.push(MessageCopy {
            message_id: message.id,
            endpoint_id: topic.whatsapp,
            native_id: pair.wa_msg_id.clone(),
            parts: Vec::new(),
        });
        plan.sent.push(MessageCopy {
            message_id: message.id,
            endpoint_id: topic.telegram,
            native_id: pair.tg_msg_id.to_string(),
            parts: Vec::new(),
        });
        plan.messages.push(message);
    }
    plan.report.messages = plan.messages.len();

    plan.links = login
        .lids
        .iter()
        .filter(|row| !row.pn.is_empty() && !row.lid.is_empty())
        .map(|row| AddressLink {
            connector_id: target.whatsapp.clone(),
            address: ChatAddress::new(format!("{}@{PHONE_SERVER}", row.pn), None),
            linked_address: ChatAddress::new(format!("{}@lid", row.lid), None),
        })
        .collect();
    plan.report.links = plan.links.len();
    plan
}

/// The chat id wuphf names `wa_chat_id` by and what kind of chat it is;
/// `None` for a watgbridge pseudo-chat with no wuphf equivalent.
fn classify(wa_chat_id: &str, lid_of: &HashMap<&str, &str>) -> Option<(String, Kind)> {
    match wa_chat_id {
        STATUS_CHAT_ID => return Some((wa_chat_id.to_owned(), Kind::Status)),
        CALLS_CHAT_ID => return Some((wa_chat_id.to_owned(), Kind::Calls)),
        _ => {}
    }
    let (_, server) = wa_chat_id.split_once('@')?;
    let user = user_part(wa_chat_id);
    match server {
        "g.us" => Some((wa_chat_id.to_owned(), Kind::Group)),
        "newsletter" => Some((wa_chat_id.to_owned(), Kind::Channel)),
        "lid" => Some((format!("{user}@lid"), Kind::Direct { phone: None })),
        PHONE_SERVER => {
            let phone = format!("{user}@{PHONE_SERVER}");
            Some(match lid_of.get(user.as_str()) {
                Some(lid) => (format!("{lid}@lid"), Kind::Direct { phone: Some(phone) }),
                None => (phone, Kind::Direct { phone: None }),
            })
        }
        _ => None,
    }
}

fn message(pair: &PairRow, topic: &Kept<'_>, names: &Names<'_>) -> Message {
    let author = match pair.participant_id.trim() {
        "" => topic.row.wa_chat_id.clone(),
        participant => strip_device(participant),
    };
    Message {
        id: MessageId::new(),
        conversation_id: topic.conversation_id,
        author_name: names.name(&author),
        participant: Some(author.clone()),
        author_id: author,
        text: None,
        spans: Vec::new(),
        attachments: Vec::new(),
        reply_to: None,
        sticker_pack: None,
        // watgbridge kept no time: a zero reads as old wherever it is
        // compared.
        timestamp_ms: 0,
        deleted: false,
        call: None,
        by_owner: false,
    }
}

/// `1555:3@s.whatsapp.net` as `1555@s.whatsapp.net`.
fn strip_device(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user_part(user)),
        None => jid.to_owned(),
    }
}

/// People's names from watgbridge's contacts.
struct Names<'a> {
    contacts: HashMap<(&'a str, &'a str), &'a ContactRow>,
    pn_of: &'a HashMap<&'a str, &'a str>,
    own: &'a [String],
}

impl<'a> Names<'a> {
    fn new(
        contacts: &'a [ContactRow],
        pn_of: &'a HashMap<&'a str, &'a str>,
        own: &'a [String],
    ) -> Self {
        Self {
            contacts: contacts
                .iter()
                .map(|row| ((row.user.as_str(), row.server.as_str()), row))
                .collect(),
            pn_of,
            own,
        }
    }

    /// The best name of the author `jid`: a full name, else a first, push or
    /// business name. None for the account's own messages.
    fn name(&self, jid: &str) -> Option<String> {
        let user = user_part(jid);
        if self.own.contains(&user) {
            return None;
        }
        let server = jid.split_once('@').map_or("", |(_, server)| server);
        let mut forms = vec![(user.clone(), server.to_owned())];
        if server == "lid"
            && let Some(pn) = self.pn_of.get(user.as_str())
        {
            forms.push(((*pn).to_owned(), PHONE_SERVER.to_owned()));
        }
        forms.iter().find_map(|(user, server)| {
            let row = self.contacts.get(&(user.as_str(), server.as_str()))?;
            [
                &row.full_name,
                &row.first_name,
                &row.push_name,
                &row.business_name,
            ]
            .into_iter()
            .flatten()
            .map(|name| name.trim())
            .find(|name| !name.is_empty())
            .map(str::to_owned)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::LidRow;
    use wuphf_model::{ConnectorId, RuleId};

    const FORUM: i64 = -1001234;

    fn target() -> ImportTarget {
        ImportTarget {
            rule_id: RuleId("wa".into()),
            whatsapp: ConnectorId("whatsapp-main".into()),
            telegram: ConnectorId("telegram-main".into()),
            telegram_platform: Platform::Telegram,
            forum_chat_id: "telegram:channel:1234".into(),
        }
    }

    fn topic(chat: &str, thread: i64) -> TopicRow {
        TopicRow {
            wa_chat_id: chat.into(),
            tg_chat_id: FORUM,
            tg_thread_id: thread,
        }
    }

    fn pair(id: &str, participant: &str, chat: &str, thread: i64, tg: i64) -> PairRow {
        PairRow {
            wa_msg_id: id.into(),
            participant_id: participant.into(),
            wa_chat_id: chat.into(),
            tg_chat_id: FORUM,
            tg_thread_id: thread,
            tg_msg_id: tg,
        }
    }

    fn login() -> LoginRows {
        LoginRows {
            lids: vec![LidRow {
                lid: "77".into(),
                pn: "1555".into(),
            }],
            own_users: vec!["1999".into()],
        }
    }

    fn conversation_of<'a>(plan: &'a ImportPlan, chat: &str) -> &'a Conversation {
        plan.conversations
            .iter()
            .find(|conversation| conversation.source.address.chat_id == chat)
            .unwrap_or_else(|| panic!("no conversation for {chat}"))
    }

    #[test]
    fn a_phone_dm_with_a_lid_is_keyed_by_it_and_keeps_its_phone_alias() {
        let bridge = BridgeRows {
            topics: vec![topic("1555@s.whatsapp.net", 7)],
            ..Default::default()
        };
        let plan = translate(&bridge, &login(), &target());
        let conversation = conversation_of(&plan, "77@lid");
        assert!(conversation.introduced);
        assert_eq!(conversation.title, None);
        assert_eq!(conversation.rule_id, Some(RuleId("wa".into())));
        let whatsapp = conversation.endpoints[0];
        let forms: Vec<(&str, bool)> = plan
            .aliases
            .iter()
            .filter(|alias| alias.endpoint_id == whatsapp)
            .map(|alias| (alias.address.chat_id.as_str(), alias.is_canonical))
            .collect();
        assert_eq!(forms, [("77@lid", true), ("1555@s.whatsapp.net", false)]);
        let telegram = plan
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == conversation.endpoints[1])
            .unwrap();
        assert_eq!(telegram.chat_id, "telegram:channel:1234");
        assert_eq!(telegram.thread_id.as_deref(), Some("7"));
        assert_eq!(plan.report.direct_by_lid, 1);
        assert_eq!(plan.links.len(), 1);
        assert_eq!(plan.links[0].address.chat_id, "1555@s.whatsapp.net");
        assert_eq!(plan.links[0].linked_address.chat_id, "77@lid");
    }

    #[test]
    fn a_phone_dm_without_a_lid_stays_under_its_number() {
        let bridge = BridgeRows {
            topics: vec![topic("1666@s.whatsapp.net", 7)],
            ..Default::default()
        };
        let plan = translate(&bridge, &login(), &target());
        conversation_of(&plan, "1666@s.whatsapp.net");
        assert_eq!(plan.report.direct_by_phone, 1);
        assert_eq!(plan.aliases.len(), 2);
    }

    #[test]
    fn a_pair_joins_its_topic_by_thread_whatever_its_chat_column_says() {
        let bridge = BridgeRows {
            topics: vec![topic("1555@s.whatsapp.net", 7)],
            pairs: vec![pair("wa-1", "77@lid", "77@lid", 7, 70)],
            contacts: vec![ContactRow {
                user: "1555".into(),
                server: "s.whatsapp.net".into(),
                full_name: Some("Bob Smith".into()),
                ..Default::default()
            }],
        };
        let plan = translate(&bridge, &login(), &target());
        let conversation = conversation_of(&plan, "77@lid");
        let message = &plan.messages[0];
        assert_eq!(message.conversation_id, conversation.id);
        assert_eq!(message.author_id, "77@lid");
        assert_eq!(message.participant.as_deref(), Some("77@lid"));
        // The LID's phone form names the contact.
        assert_eq!(message.author_name.as_deref(), Some("Bob Smith"));
        assert_eq!(
            plan.received,
            [MessageCopy {
                message_id: message.id,
                endpoint_id: conversation.endpoints[0],
                native_id: "wa-1".into(),
                parts: Vec::new(),
            }]
        );
        assert_eq!(
            plan.sent,
            [MessageCopy {
                message_id: message.id,
                endpoint_id: conversation.endpoints[1],
                native_id: "70".into(),
                parts: Vec::new(),
            }]
        );
    }

    #[test]
    fn the_owners_messages_have_no_author_name() {
        let bridge = BridgeRows {
            topics: vec![topic("1203@g.us", 7)],
            pairs: vec![pair("wa-1", "1999:12@s.whatsapp.net", "1203@g.us", 7, 70)],
            contacts: vec![ContactRow {
                user: "1999".into(),
                server: "s.whatsapp.net".into(),
                push_name: Some("Me".into()),
                ..Default::default()
            }],
        };
        let plan = translate(&bridge, &login(), &target());
        assert_eq!(plan.messages[0].author_id, "1999@s.whatsapp.net");
        assert_eq!(plan.messages[0].author_name, None);
        assert_eq!(plan.report.groups, 1);
    }

    #[test]
    fn status_and_calls_keep_their_topics_but_not_their_messages() {
        let bridge = BridgeRows {
            topics: vec![topic("status@broadcast", 5), topic("calls", 6)],
            pairs: vec![
                pair("st-1", "1555@s.whatsapp.net", "status@broadcast", 5, 50),
                pair("call-1", "", "calls", 6, 60),
            ],
            ..Default::default()
        };
        let plan = translate(&bridge, &login(), &target());
        conversation_of(&plan, "status@broadcast");
        conversation_of(&plan, "calls");
        assert!(plan.report.status && plan.report.calls);
        assert!(plan.messages.is_empty());
        assert_eq!(plan.report.skipped_pairs[&Skip::StatusMessage].0, 1);
        assert_eq!(plan.report.skipped_pairs[&Skip::CallNote].0, 1);
    }

    #[test]
    fn two_topics_for_one_chat_keep_the_newest() {
        let bridge = BridgeRows {
            // The same person under both forms.
            topics: vec![topic("1555@s.whatsapp.net", 7), topic("77@lid", 8)],
            pairs: vec![
                pair("wa-1", "77@lid", "1555@s.whatsapp.net", 7, 90),
                pair("wa-2", "77@lid", "77@lid", 8, 80),
            ],
            ..Default::default()
        };
        let plan = translate(&bridge, &login(), &target());
        assert_eq!(plan.conversations.len(), 1);
        let telegram = plan
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == plan.conversations[0].endpoints[1])
            .unwrap();
        assert_eq!(telegram.thread_id.as_deref(), Some("7"));
        assert_eq!(
            plan.report.skipped_topics[&Skip::DuplicateTopic],
            (1, vec!["77@lid".to_owned()])
        );
        assert_eq!(plan.report.skipped_pairs[&Skip::NoTopic].0, 1);
        assert_eq!(plan.messages.len(), 1);
    }

    #[test]
    fn other_groups_pseudo_chats_and_reused_telegram_ids_are_skipped() {
        let bridge = BridgeRows {
            topics: vec![
                topic("1203@g.us", 7),
                TopicRow {
                    tg_chat_id: -1009999,
                    ..topic("1204@g.us", 7)
                },
                TopicRow {
                    tg_chat_id: -55,
                    ..topic("1205@g.us", 7)
                },
                topic("mentions", 9),
            ],
            pairs: vec![
                pair("wa-1", "1555@s.whatsapp.net", "1203@g.us", 7, 70),
                pair("wa-2", "1555@s.whatsapp.net", "1203@g.us", 7, 70),
                pair("wa-3", "1555@s.whatsapp.net", "1203@g.us", 7, 0),
            ],
            ..Default::default()
        };
        let plan = translate(&bridge, &login(), &target());
        let skipped = &plan.report.skipped_topics;
        assert_eq!(skipped[&Skip::OtherGroup].0, 1);
        assert_eq!(skipped[&Skip::NotAForum].0, 1);
        assert_eq!(
            skipped[&Skip::NoEquivalent],
            (1, vec!["mentions".to_owned()])
        );
        assert_eq!(plan.messages.len(), 1);
        assert_eq!(plan.report.skipped_pairs[&Skip::TelegramCopy].0, 2);
        assert_eq!(plan.report.topics(), 1);
    }
}
