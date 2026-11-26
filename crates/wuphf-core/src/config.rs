//! The rule set, connector list and owner-notice targets the core routes by.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use thiserror::Error;
use wuphf_model::{
    AddressSet, ChatRef, ChatStateDirection, ChatStatePolicy, ChatStatePolicyOverride, Connector,
    ConnectorId, Conversation, KnownChat, Rule, RuleEnd, RuleId,
};

/// The rule set plus connector metadata that drives address resolution and
/// thread provisioning. Shared by the core and the router.
pub struct RoutingConfig {
    rules: Vec<Rule>,
    connectors: HashMap<ConnectorId, Connector>,
    /// Where owner notices are delivered: chats on connectors expected to still
    /// be working. Several may be configured, since the point is to reach the
    /// owner somewhere other than the connector in trouble.
    notice_targets: Vec<ChatRef>,
    /// Which way pin, mute and archive cross, globally and per conversation.
    chat_state: ChatStateSettings,
    /// The owner's platform user ids on each connector (`owner_ids`): whose
    /// reactions are the owner's own.
    owners: HashMap<ConnectorId, HashSet<String>>,
    /// Chats the owner marked receive-only (plan 083): a conversation's
    /// source chat or its mirror topic. Nothing is sent into the source.
    receive_only: Vec<ChatRef>,
    /// Source connectors whose chats keep a message when its mirror copy is
    /// deleted (plan 083).
    mirror_deletes_kept: HashSet<ConnectorId>,
    /// Which stories are mirrored, and whether their copies expire (plan 084).
    stories: StoriesSettings,
    /// How channel posts' reaction counts are polled (plan 085).
    channels: ChannelsSettings,
}

/// The `stories` settings (plan 084). A story is a message of a feed chat: one
/// whose connector reports `private_replies` (WhatsApp Status).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoriesSettings {
    /// Whether stories are mirrored at all.
    pub mirror: bool,
    /// People whose stories are not mirrored: their direct chat, under any of
    /// its address forms.
    pub muted: Vec<ChatRef>,
    /// Whether the mirror copies of a story are deleted 24 hours after it was
    /// posted.
    pub expire_copies: bool,
}

impl Default for StoriesSettings {
    fn default() -> Self {
        Self {
            mirror: true,
            muted: Vec::new(),
            expire_copies: false,
        }
    }
}

/// The `channels` settings (plan 085): how often the reaction counts of the
/// posts in chats that report them (a WhatsApp channel) are polled, and how
/// old a post may be and still have its counts updated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelsSettings {
    /// Minutes between two polls of one chat; 0 polls none.
    pub counts_poll_minutes: u32,
    /// Days after it was posted that a post's counts stop updating.
    pub counts_max_age_days: u32,
}

impl Default for ChannelsSettings {
    fn default() -> Self {
        Self {
            counts_poll_minutes: 15,
            counts_max_age_days: 30,
        }
    }
}

impl ChannelsSettings {
    const MINUTE_MS: i64 = 60 * 1000;
    const DAY_MS: i64 = 24 * 60 * Self::MINUTE_MS;

    /// The time between two polls of one chat; `None` when polls are off.
    pub fn poll_every_ms(&self) -> Option<i64> {
        (self.counts_poll_minutes > 0)
            .then(|| i64::from(self.counts_poll_minutes) * Self::MINUTE_MS)
    }

    /// How long after it was posted a post's counts are updated.
    pub fn max_age_ms(&self) -> i64 {
        i64::from(self.counts_max_age_days) * Self::DAY_MS
    }
}

/// The `chat_state` settings: a global policy, and overrides that each name a
/// chat (a conversation's source chat or its mirror topic).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatStateSettings {
    pub global: ChatStatePolicy,
    pub overrides: Vec<(ChatRef, ChatStatePolicyOverride)>,
}

/// Why a routing config is invalid. Serde checks the shape of each rule; these
/// are the checks that span rules and the connector list.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RoutingConfigError {
    #[error("rule {rule} names connector {connector}, which is not configured")]
    UnknownRuleConnector {
        rule: RuleId,
        connector: ConnectorId,
    },
    #[error("rule id {0} is used more than once")]
    DuplicateRule(RuleId),
    #[error("notice target names connector {0}, which is not configured")]
    UnknownNoticeConnector(ConnectorId),
    #[error("a chat_state override names connector {0}, which is not configured")]
    UnknownChatStateConnector(ConnectorId),
    #[error("receive_only or mirror_deletes_kept names connector {0}, which is not configured")]
    UnknownReceiveOnlyConnector(ConnectorId),
}

/// The end of a rule that an inbound address matched.
pub struct MatchedRule<'a> {
    pub rule: &'a Rule,
    pub origin: RuleEnd,
}

impl RoutingConfig {
    pub fn new(rules: Vec<Rule>, connectors: Vec<Connector>) -> Self {
        Self {
            rules,
            connectors: connectors
                .into_iter()
                .map(|connector| (connector.id.clone(), connector))
                .collect(),
            notice_targets: Vec::new(),
            chat_state: ChatStateSettings::default(),
            owners: HashMap::new(),
            receive_only: Vec::new(),
            mirror_deletes_kept: HashSet::new(),
            stories: StoriesSettings::default(),
            channels: ChannelsSettings::default(),
        }
    }

    /// Declare the owner's ids on each connector. Without them only a
    /// connector's own session account (`from_me`) counts as the owner.
    pub fn with_owners(mut self, owners: HashMap<ConnectorId, HashSet<String>>) -> Self {
        self.owners = owners;
        self
    }

    /// Whether `actor`, as `connector` reports it, is the owner: one of that
    /// connector's `owner_ids`, or its own session account (`from_me`), which
    /// connectors report only where that account is the owner's.
    pub fn is_owner(&self, connector: &ConnectorId, actor: &str, from_me: bool) -> bool {
        from_me
            || self
                .owners
                .get(connector)
                .is_some_and(|owners| owners.contains(actor))
    }

    /// Declare which way chat states cross. Without it, every state crosses
    /// both ways.
    pub fn with_chat_state(mut self, chat_state: ChatStateSettings) -> Self {
        self.chat_state = chat_state;
        self
    }

    /// The chat-state policy of one conversation, given its chats (the source
    /// and its endpoints) with every address form known for each: the first
    /// override naming any form of any of them, field by field over the global
    /// policy.
    pub fn chat_state_policy(&self, chats: &[KnownChat]) -> ChatStatePolicy {
        match self
            .chat_state
            .overrides
            .iter()
            .find(|(named, _)| chats.iter().any(|chat| chat.is_named_by(named)))
        {
            Some((_, override_)) => self.chat_state.global.with(override_),
            None => self.chat_state.global,
        }
    }

    /// Declare the chats the owner marked receive-only (plan 083).
    pub fn with_receive_only(mut self, chats: Vec<ChatRef>) -> Self {
        self.receive_only = chats;
        self
    }

    /// Declare the source connectors whose chats keep a message when its
    /// mirror copy is deleted (plan 083).
    pub fn with_mirror_deletes_kept(
        mut self,
        connectors: impl IntoIterator<Item = ConnectorId>,
    ) -> Self {
        self.mirror_deletes_kept = connectors.into_iter().collect();
        self
    }

    /// Declare which stories are mirrored and whether their copies expire.
    pub fn with_stories(mut self, stories: StoriesSettings) -> Self {
        self.stories = stories;
        self
    }

    /// The `stories` settings.
    pub fn stories(&self) -> &StoriesSettings {
        &self.stories
    }

    /// Declare how reaction counts are polled.
    pub fn with_channels(mut self, channels: ChannelsSettings) -> Self {
        self.channels = channels;
        self
    }

    /// The `channels` settings.
    pub fn channels(&self) -> &ChannelsSettings {
        &self.channels
    }

    /// Whether the owner marked this conversation receive-only, naming its
    /// source chat, one of its endpoints (as `chat_state` overrides do), or
    /// the source chat's `community` (plan 085).
    pub fn marked_receive_only(
        &self,
        conversation: &Conversation,
        endpoints: &[ChatRef],
        community: Option<&ChatRef>,
    ) -> bool {
        self.receive_only.iter().any(|chat| {
            *chat == conversation.source
                || endpoints.contains(chat)
                || community.is_some_and(|community| community == chat)
        })
    }

    /// Whether deleting a mirror copy leaves the message in place on this
    /// source connector's chats.
    pub fn keeps_mirror_deletes(&self, connector: &ConnectorId) -> bool {
        self.mirror_deletes_kept.contains(connector)
    }

    /// Declare where owner notices are delivered. Separate from [`Self::new`] so
    /// the common case — and every test that only cares about routing — stays a
    /// two-argument call.
    pub fn with_notice_targets(mut self, targets: Vec<ChatRef>) -> Self {
        self.notice_targets = targets;
        self
    }

    /// The chats an owner notice is delivered to.
    pub fn notice_targets(&self) -> impl Iterator<Item = &ChatRef> {
        self.notice_targets.iter()
    }

    /// The chats an owner notice is delivered to, excluding any served by
    /// `raising` — the connector reporting trouble is the one least likely to
    /// be able to deliver the news about it.
    pub fn notice_targets_excluding(
        &self,
        raising: &ConnectorId,
    ) -> impl Iterator<Item = &ChatRef> {
        self.notice_targets
            .iter()
            .filter(move |target| target.connector_id != *raising)
    }

    /// Checks what serde cannot: every rule and notice target names a
    /// configured connector, and rule ids are unique. Conversations remember
    /// their rule by id, so a duplicate id would make two rules share them.
    pub fn validate(&self) -> Result<(), RoutingConfigError> {
        let mut seen = HashSet::new();
        for rule in &self.rules {
            if !seen.insert(&rule.id) {
                return Err(RoutingConfigError::DuplicateRule(rule.id.clone()));
            }
            for end in [RuleEnd::Source, RuleEnd::Destination] {
                let connector = rule.flow.connector(end);
                if !self.connectors.contains_key(connector) {
                    return Err(RoutingConfigError::UnknownRuleConnector {
                        rule: rule.id.clone(),
                        connector: connector.clone(),
                    });
                }
            }
        }
        if let Some(target) = self
            .notice_targets
            .iter()
            .find(|target| !self.connectors.contains_key(&target.connector_id))
        {
            return Err(RoutingConfigError::UnknownNoticeConnector(
                target.connector_id.clone(),
            ));
        }
        if let Some((chat, _)) = self
            .chat_state
            .overrides
            .iter()
            .find(|(chat, _)| !self.connectors.contains_key(&chat.connector_id))
        {
            return Err(RoutingConfigError::UnknownChatStateConnector(
                chat.connector_id.clone(),
            ));
        }
        if let Some(connector) = self
            .receive_only
            .iter()
            .map(|chat| &chat.connector_id)
            .chain(&self.mirror_deletes_kept)
            .find(|connector| !self.connectors.contains_key(*connector))
        {
            return Err(RoutingConfigError::UnknownReceiveOnlyConnector(
                connector.clone(),
            ));
        }
        Ok(())
    }

    /// Every rule, in config order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Whether pins cross between chats anywhere: globally or in an override.
    pub fn pins_synced(&self) -> bool {
        self.chat_state.global.pin != ChatStateDirection::Off
            || self
                .chat_state
                .overrides
                .iter()
                .any(|(_, policy)| policy.pin.is_some_and(|pin| pin != ChatStateDirection::Off))
    }

    pub fn rule(&self, id: &RuleId) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.id == *id)
    }

    pub fn connector(&self, id: &ConnectorId) -> Option<&Connector> {
        self.connectors.get(id)
    }

    /// The first rule end whose connector and selector accept this chat. The
    /// chat is named by every address form known for it, so a rule written with
    /// one form selects it however the platform addressed the event.
    pub fn match_source(
        &self,
        connector: &ConnectorId,
        addresses: &AddressSet,
    ) -> Option<MatchedRule<'_>> {
        for rule in &self.rules {
            for end in [RuleEnd::Source, RuleEnd::Destination] {
                if rule.flow.end_accepts(end, connector, addresses) {
                    return Some(MatchedRule { rule, origin: end });
                }
            }
        }
        None
    }
}

/// Where the core gets its routing config. Read once at the start of each
/// operation, so one event is routed against one consistent config even if
/// the config changes meanwhile.
pub trait RoutingSource: Send + Sync + 'static {
    fn routing(&self) -> Arc<RoutingConfig>;
}

/// A fixed config, e.g. in tests.
impl RoutingSource for Arc<RoutingConfig> {
    fn routing(&self) -> Arc<RoutingConfig> {
        Arc::clone(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_model::{ChatAddress, ChatStateDirection};

    fn chat(connector: &str, chat_id: &str, thread: Option<&str>) -> ChatRef {
        ChatRef {
            connector_id: ConnectorId(connector.into()),
            address: ChatAddress::new(chat_id, thread.map(Into::into)),
        }
    }

    /// A conversation's chats, each with no alternate forms.
    fn chats(chats: impl IntoIterator<Item = ChatRef>) -> Vec<KnownChat> {
        chats.into_iter().map(KnownChat::from).collect()
    }

    /// Pins cross to the mirror only, unless an override says otherwise.
    fn with_overrides(overrides: Vec<(ChatRef, ChatStatePolicyOverride)>) -> RoutingConfig {
        RoutingConfig::new(Vec::new(), Vec::new()).with_chat_state(ChatStateSettings {
            global: ChatStatePolicy {
                pin: ChatStateDirection::ToMirror,
                ..ChatStatePolicy::default()
            },
            overrides,
        })
    }

    fn mute_off() -> ChatStatePolicyOverride {
        ChatStatePolicyOverride {
            mute: Some(ChatStateDirection::Off),
            ..ChatStatePolicyOverride::default()
        }
    }

    #[test]
    fn an_override_matches_the_source_or_the_mirror_topic() {
        let family = chat("whatsapp", "1@g.us", None);
        let family_topic = chat("telegram", "-100", Some("57"));
        let work_topic = chat("telegram", "-100", Some("58"));
        let config = with_overrides(vec![
            (family.clone(), mute_off()),
            (
                work_topic.clone(),
                ChatStatePolicyOverride {
                    archive: Some(ChatStateDirection::ToSource),
                    ..ChatStatePolicyOverride::default()
                },
            ),
        ]);

        // Named by its source: the override's field wins, the rest is global.
        let policy = config.chat_state_policy(&chats([family, family_topic]));
        assert_eq!(policy.mute, ChatStateDirection::Off);
        assert_eq!(policy.pin, ChatStateDirection::ToMirror);
        assert_eq!(policy.archive, ChatStateDirection::Both);

        // Named by its mirror topic.
        let work = chat("whatsapp", "2@g.us", None);
        let policy = config.chat_state_policy(&chats([work, work_topic]));
        assert_eq!(policy.archive, ChatStateDirection::ToSource);
        assert_eq!(policy.mute, ChatStateDirection::Both);

        // Not named: the global policy.
        let other = chat("whatsapp", "3@g.us", None);
        let topic = chat("telegram", "-100", Some("59"));
        assert_eq!(
            config.chat_state_policy(&chats([other, topic])),
            ChatStatePolicy {
                pin: ChatStateDirection::ToMirror,
                ..ChatStatePolicy::default()
            }
        );
    }

    #[test]
    fn an_override_matches_any_known_form_of_the_chat() {
        let phone = chat("whatsapp", "15550001111@s.whatsapp.net", None);
        let config = with_overrides(vec![(phone.clone(), mute_off())]);
        let source = KnownChat {
            connector_id: phone.connector_id.clone(),
            addresses: AddressSet::new(
                ChatAddress::new("88887777@lid", None),
                vec![phone.address.clone()],
            ),
        };
        let topic = chat("telegram", "-100", Some("57"));

        let policy = config.chat_state_policy(&[source, topic.into()]);
        assert_eq!(policy.mute, ChatStateDirection::Off);
    }

    #[test]
    fn an_override_needs_the_same_connector_and_thread() {
        let config = with_overrides(vec![
            // The same chat id on another connector.
            (chat("whatsapp-other", "1@g.us", None), mute_off()),
            // The forum itself, not any of its topics.
            (chat("telegram", "-100", None), mute_off()),
        ]);
        let policy = config.chat_state_policy(&chats([
            chat("whatsapp", "1@g.us", None),
            chat("telegram", "-100", Some("57")),
        ]));
        assert_eq!(policy.mute, ChatStateDirection::Both);
    }
}
