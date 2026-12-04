//! The rule set, connector list and owner-notice targets the core routes by.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use thiserror::Error;
use wuphf_model::{
    AddressSet, ChatRef, ChatSelector, ChatSettings, ChatStateDirection, ChatStatePolicy,
    Connector, ConnectorId, Rule, RuleEnd, RuleId,
};

use crate::chat_settings::ChatSettingsTable;
use crate::topic_name::{TopicTemplateError, TopicTemplates, check_icon, check_template};

/// The rule set plus connector metadata that drives address resolution and
/// thread provisioning. Shared by the core and the router.
pub struct RoutingConfig {
    rules: Vec<Rule>,
    connectors: HashMap<ConnectorId, Connector>,
    /// Where owner notices are delivered: chats on connectors expected to still
    /// be working. Several may be configured, since the point is to reach the
    /// owner somewhere other than the connector in trouble.
    notice_targets: Vec<ChatRef>,
    /// Which way pin, mute and archive cross, unless a `[chats]` block says
    /// otherwise.
    chat_state: ChatStatePolicy,
    /// The `[chats]` blocks (plan 087).
    chat_settings: ChatSettingsTable,
    /// The owner's platform user ids on each connector (`owner_ids`): whose
    /// reactions are the owner's own.
    owners: HashMap<ConnectorId, HashSet<String>>,
    /// Which stories are mirrored, and whether their copies expire (plan 084).
    stories: StoriesSettings,
    /// How channel posts' reaction counts are polled (plan 085).
    channels: ChannelsSettings,
    /// When stored media loses its bytes (plan 096).
    media_retention: MediaRetentionSettings,
    /// How mirror topics are named and iconed (plan 099).
    topics: TopicTemplates,
}

/// The `stories` settings (plan 084). A story is a message of a feed chat: one
/// whose connector reports `private_replies` (WhatsApp Status).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoriesSettings {
    /// Whether stories are mirrored at all. One person's are muted by a
    /// `[chats]` block on their direct chat (`stories = false`).
    pub mirror: bool,
    /// Whether the mirror copies of a story are deleted 24 hours after it was
    /// posted.
    pub expire_copies: bool,
}

impl Default for StoriesSettings {
    fn default() -> Self {
        Self {
            mirror: true,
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

/// The `media_retention` settings (plan 096): when stored media loses its
/// bytes. A `[chats]` block's `media_max_age_days` and `keep_media` change
/// them for one chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaRetentionSettings {
    /// Days media is kept; 0 keeps it at any age.
    pub max_age_days: u32,
    /// The most media kept, in MiB; 0 means no cap.
    pub max_total_mb: u32,
}

impl Default for MediaRetentionSettings {
    /// What a core without the section runs with: a 5 GiB cap, no age limit.
    fn default() -> Self {
        Self {
            max_age_days: 0,
            max_total_mb: 5 * 1024,
        }
    }
}

impl MediaRetentionSettings {
    /// How long media `max_age_days` old is, in milliseconds; `None` for 0
    /// (no age limit).
    pub fn age_limit_ms(days: u32) -> Option<i64> {
        (days > 0).then(|| i64::from(days) * ChannelsSettings::DAY_MS)
    }

    /// The global age limit, in milliseconds; `None` for no limit.
    pub fn max_age_ms(&self) -> Option<i64> {
        Self::age_limit_ms(self.max_age_days)
    }

    /// The size cap in bytes; `None` for no cap.
    pub fn max_total_bytes(&self) -> Option<u64> {
        (self.max_total_mb > 0).then(|| u64::from(self.max_total_mb) * 1024 * 1024)
    }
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
    #[error("[chats.{block}] names connector {connector}, which is not configured")]
    UnknownChatSettingsConnector {
        block: String,
        connector: ConnectorId,
    },
    #[error(transparent)]
    TopicTemplate(#[from] TopicTemplateError),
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
            chat_state: ChatStatePolicy::default(),
            chat_settings: ChatSettingsTable::default(),
            owners: HashMap::new(),
            stories: StoriesSettings::default(),
            channels: ChannelsSettings::default(),
            media_retention: MediaRetentionSettings::default(),
            topics: TopicTemplates::default(),
        }
    }

    /// Declare how mirror topics are named and iconed (`[topics]`, plan 099).
    pub fn with_topics(mut self, topics: TopicTemplates) -> Self {
        self.topics = topics;
        self
    }

    /// The `[topics]` templates and icons.
    pub fn topics(&self) -> &TopicTemplates {
        &self.topics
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
    pub fn with_chat_state(mut self, chat_state: ChatStatePolicy) -> Self {
        self.chat_state = chat_state;
        self
    }

    /// The chat-state directions of a conversation with these settings.
    pub fn chat_state_policy(&self, settings: &ChatSettings) -> ChatStatePolicy {
        settings.chat_state(self.chat_state)
    }

    /// Declare the `[chats]` blocks (plan 087).
    pub fn with_chat_settings(mut self, chat_settings: ChatSettingsTable) -> Self {
        self.chat_settings = chat_settings;
        self
    }

    /// The `[chats]` blocks.
    pub fn chat_settings(&self) -> &ChatSettingsTable {
        &self.chat_settings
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

    /// Declare when stored media loses its bytes.
    pub fn with_media_retention(mut self, media_retention: MediaRetentionSettings) -> Self {
        self.media_retention = media_retention;
        self
    }

    /// The `media_retention` settings.
    pub fn media_retention(&self) -> &MediaRetentionSettings {
        &self.media_retention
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
        for block in self.chat_settings.blocks() {
            let connector = match &block.selector {
                ChatSelector::Chat(chat) => &chat.connector_id,
                ChatSelector::Connector(connector) => connector,
            };
            if !self.connectors.contains_key(connector) {
                return Err(RoutingConfigError::UnknownChatSettingsConnector {
                    block: block.name.clone(),
                    connector: connector.clone(),
                });
            }
            if let Some(template) = &block.settings.topic_name {
                check_template(&format!("chats.{}.topic_name", block.name), template)?;
            }
            if let Some(icon) = block
                .settings
                .topic_icon
                .as_deref()
                .map(str::trim)
                .filter(|icon| !icon.is_empty())
            {
                check_icon(&format!("chats.{}.topic_icon", block.name), icon)?;
            }
        }
        Ok(())
    }

    /// Every rule, in config order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Whether pins cross between chats anywhere: globally or in a `[chats]`
    /// block.
    pub fn pins_synced(&self) -> bool {
        self.chat_state.pin != ChatStateDirection::Off
            || self.chat_settings.any(|settings| {
                settings
                    .pin
                    .is_some_and(|pin| pin != ChatStateDirection::Off)
            })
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
