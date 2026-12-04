//! The schema: how botconf validates the configuration and what it derives
//! from it.

use crate::config::Configuration;
use crate::domains;
use botconf::{Choices, Field, FixedChoice, Form, Kind, RuntimeSetting};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wuphf_core::{
    ChannelsSettings, ChatSettingsTable, MediaRetentionSettings, RoutingConfig, StoriesSettings,
    ThreadFactsBook, TopicTemplates,
};
use wuphf_functions::Functions;
use wuphf_model::{
    ChatSelector, ChatSettingsBlock, ChatStatePolicy, Connector, ConnectorCapabilities,
    ConnectorId, Platform, Rule, RuleId, is_valid_connector_id,
};

/// What the core runs from, computed from a validated configuration.
pub struct Derived {
    pub routing: Arc<RoutingConfig>,
    pub connectors: Vec<Connector>,
    pub functions: Arc<Functions>,
    /// Each connector's token, read from its `token_env`. A plain map so this
    /// crate stays independent of the runtime; the server wraps it in
    /// `wuphf_runtime::auth::ConnectorTokens`.
    pub connector_tokens: HashMap<ConnectorId, String>,
    /// The owner's platform user ids on each connector (`owner_ids`): who
    /// may change settings through that connector.
    pub owners: HashMap<ConnectorId, HashSet<String>>,
}

/// Reads an environment variable by name.
type EnvReader = dyn Fn(&str) -> Option<String> + Send + Sync;

/// Describes the core configuration to botconf.
pub struct WuphfSchema {
    /// Reads environment variables (tokens); injectable for tests.
    env: Arc<EnvReader>,
    /// What the live connectors reported about their threads (plan 099):
    /// a topic icon none of them may use is refused.
    thread_facts: Arc<ThreadFactsBook>,
}

/// Where connectors' own runtime settings live: `connector_settings.<id>`.
/// Not `connectors.<id>`, because `[[connectors]]` is an array of file-only
/// entries, and a path into an array element is not a settings key.
pub const CONNECTOR_SETTINGS: &str = "connector_settings";

/// Where plugins' own runtime settings live: `plugin_settings.<id>` (plan
/// 078). Plugins (wuphf-misc) are not in the core's configuration.
pub const PLUGIN_SETTINGS: &str = "plugin_settings";

pub type SettingsStore = botconf::SettingsStore<WuphfSchema>;
pub type Snapshot = botconf::Snapshot<WuphfSchema>;

impl WuphfSchema {
    /// Reads tokens from the process environment.
    pub fn new() -> Self {
        Self::with_env(|name| std::env::var(name).ok())
    }

    /// Reads tokens through `env` instead of the process environment.
    pub fn with_env(env: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Self {
            env: Arc::new(env),
            thread_facts: Arc::default(),
        }
    }

    /// Checks topic icons against what the live connectors report (plan
    /// 099), shared with the runtime that records it.
    pub fn with_thread_facts(mut self, thread_facts: Arc<ThreadFactsBook>) -> Self {
        self.thread_facts = thread_facts;
        self
    }

    /// What the live connectors reported about their threads: the icon
    /// picker offers their icons.
    pub fn thread_facts(&self) -> &Arc<ThreadFactsBook> {
        &self.thread_facts
    }
}

impl Default for WuphfSchema {
    fn default() -> Self {
        Self::new()
    }
}

impl botconf::Schema for WuphfSchema {
    type Config = Configuration;
    type Derived = Derived;

    fn derive(&self, config: &Configuration) -> Result<Derived, String> {
        if config.connector_settings.is_some() {
            return Err(format!(
                "remove [{CONNECTOR_SETTINGS}] from the core configuration: each connector \
                 declares its own settings, based on its own config file"
            ));
        }
        if config.plugin_settings.is_some() {
            return Err(format!(
                "remove [{PLUGIN_SETTINGS}] from the core configuration: each plugin \
                 (wuphf-misc) declares its own settings, based on its own config file"
            ));
        }
        let mut connectors = Vec::new();
        for connector in &config.connectors {
            if !is_valid_connector_id(&connector.id) {
                return Err(format!(
                    "connector id {:?} must not be empty or contain ':', '#', '%' or spaces",
                    connector.id
                ));
            }
            connectors.push(Connector {
                id: ConnectorId(connector.id.clone()),
                platform: connector
                    .platform
                    .parse::<Platform>()
                    .map_err(|error| error.to_string())?,
                capabilities: ConnectorCapabilities {
                    supports_sticker_packs: connector.supports_sticker_packs,
                    supports_threads: connector.supports_threads,
                    supports_topic_create: connector.supports_topic_create,
                    supports_disappearing_timers: connector.supports_disappearing_timers,
                },
            });
        }
        let connector_tokens = self.connector_tokens(config)?;
        let owners = owners(config)?;
        let notice_targets = config
            .notify
            .iter()
            .map(|target| target.0.clone())
            .collect();
        moved_options(config)?;
        let routing = RoutingConfig::new(rules(config)?, connectors.clone())
            .with_notice_targets(notice_targets)
            .with_chat_state(chat_state(config))
            .with_chat_settings(chat_settings(config)?)
            .with_stories(StoriesSettings {
                mirror: config.stories.mirror,
                expire_copies: config.stories.expire_copies,
            })
            .with_channels(ChannelsSettings {
                counts_poll_minutes: config.channels.counts_poll_minutes,
                counts_max_age_days: config.channels.counts_max_age_days,
            })
            .with_media_retention(MediaRetentionSettings {
                max_age_days: config.media_retention.max_age_days,
                max_total_mb: config.media_retention.max_total_mb,
            })
            .with_topics(topics(config, &self.thread_facts)?)
            .with_owners(owners.clone());
        routing.validate().map_err(|error| error.to_string())?;
        chat_topic_icons(config, &self.thread_facts)?;
        let routing = Arc::new(routing);
        let functions = config
            .functions
            .clone()
            .resolve(|name| (self.env)(name))
            .map_err(|error| format!("invalid [functions] configuration: {error}"))?;
        Ok(Derived {
            routing,
            connectors,
            functions: Arc::new(functions),
            connector_tokens,
            owners,
        })
    }

    /// Connectors register their own sections below the first when they
    /// connect (see `wuphf_runtime::connector_settings`), plugins below the
    /// second (`wuphf_runtime::plugin_settings`).
    fn dynamic_namespaces(&self) -> Vec<&'static str> {
        vec![CONNECTOR_SETTINGS, PLUGIN_SETTINGS]
    }

    /// The keys that may change while the core runs: the options marked
    /// `runtime` in [`Configuration`]. Everything else (the connectors,
    /// `listen`, `database_url`, the tokens, `functions`) is read once at
    /// startup, so it stays file and environment only.
    fn settings(&self) -> Vec<RuntimeSetting> {
        crate::config::description().runtime_settings()
    }
}

/// The directions a chat state can cross in, named from the source chat
/// (which need not be WhatsApp).
const DIRECTIONS: &[FixedChoice] = &[
    FixedChoice::new("off", "Off"),
    FixedChoice::new("to_mirror", "Source → mirror"),
    FixedChoice::new("to_source", "Mirror → source"),
    FixedChoice::new("both", "Both ways"),
];
/// A number of minutes (`channels.counts_poll_minutes`), 0 for never.
pub(crate) const MINUTES: Kind = Kind::number(0, 24 * 60, "min", &[0, 5, 15, 60], false);
/// A number of days (`channels.counts_max_age_days`).
pub(crate) const DAYS: Kind = Kind::number(1, 365, "days", &[7, 30, 90], false);
/// How long media is kept (`media_retention.max_age_days`), 0 for any age.
pub(crate) const RETENTION_DAYS: Kind = Kind::number(0, 3650, " days", &[0, 30, 90, 365], false);
/// The media size cap (`media_retention.max_total_mb`), 0 for none.
pub(crate) const MEBIBYTES: Kind = Kind::number(
    0,
    1024 * 1024,
    " MiB",
    &[0, 1024, 5 * 1024, 20 * 1024],
    false,
);
pub(crate) const DIRECTION: Kind = Kind::one_of(Choices::fixed(DIRECTIONS), false, false);
const OPTIONAL_DIRECTION: Kind = Kind::one_of(Choices::fixed(DIRECTIONS), false, true);
/// On, off, or (cleared) the next block down.
const SWITCH: &[FixedChoice] = &[
    FixedChoice::new("true", "✅ Yes"),
    FixedChoice::new("false", "❌ No"),
];
const OPTIONAL_SWITCH: Kind = Kind::one_of(Choices::fixed(SWITCH), false, true);
/// A `[chats]` block (plan 087): its chat or its connector (setting one
/// clears the other), then the settings it changes; a cleared one takes the
/// next block down.
pub(crate) const CHAT_SETTINGS: &Kind = &Kind::form(CHAT_SETTINGS_FORM);
const CHAT_SETTINGS_FORM: &Form = &Form::new(CHAT_SETTINGS_FIELDS, "{}");
const CHAT_SETTINGS_FIELDS: &[Field] = &[
    Field::new(
        "chat",
        "Chat (source chat, mirror topic or community)",
        Kind::reference(domains::CHAT, false),
    )
    .group("selector"),
    Field::new(
        "connector",
        "Connector (every chat of it)",
        Kind::reference(domains::CONNECTOR, false),
    )
    .group("selector"),
    Field::new("pin", "Pin", OPTIONAL_DIRECTION),
    Field::new("mute", "Mute", OPTIONAL_DIRECTION),
    Field::new("archive", "Archive", OPTIONAL_DIRECTION),
    Field::new("receive_only", "Receive only", OPTIONAL_SWITCH),
    Field::new("stories", "Mirror their stories", OPTIONAL_SWITCH),
    Field::new(
        "keep_mirror_deletes",
        "Keep the source message when its copy is deleted",
        OPTIONAL_SWITCH,
    ),
    Field::new(
        "files",
        "Send as files (no compression)",
        Kind::set_of(Choices::fixed(MEDIA_KINDS), false),
    ),
    Field::new(
        "max_message_length",
        "Longest inline message",
        Kind::number(0, 100_000, " chars", &[0, 1024, 4096], true),
    ),
    Field::new(
        "edit_mode",
        "Edits",
        Kind::one_of(Choices::fixed(EDIT_MODES), false, true),
    ),
    Field::new(
        "delete_mode",
        "Deletes",
        Kind::one_of(Choices::fixed(DELETE_MODES), false, true),
    ),
    Field::new(
        "skip",
        "Don't mirror",
        Kind::set_of(Choices::fixed(MESSAGE_KINDS), false),
    ),
    Field::new(
        "senders_only",
        "Only these senders",
        Kind::reference(domains::CHAT, true),
    ),
    Field::new(
        "senders_except",
        "Not these senders",
        Kind::reference(domains::CHAT, true),
    ),
    Field::new("edits", "Edits cross", OPTIONAL_DIRECTION),
    Field::new("deletes", "Deletes cross", OPTIONAL_DIRECTION),
    Field::new("reactions", "Reactions cross", OPTIONAL_DIRECTION),
    Field::new("receipts", "Receipts (👍 👀) cross", OPTIONAL_DIRECTION),
    Field::new("typing", "Show typing before my sends", OPTIONAL_SWITCH),
    Field::new(
        "typing_min_ms",
        "Typing at least",
        Kind::number(0, 10_000, " ms", &[500, 1_000, 2_000], true),
    ),
    Field::new(
        "typing_max_ms",
        "Typing at most",
        Kind::number(0, 10_000, " ms", &[2_000, 3_000, 5_000], true),
    ),
    Field::new(
        "show_typing",
        "Show their typing in the topic",
        OPTIONAL_SWITCH,
    ),
    Field::new(
        "active_minutes",
        "Stay online after my sends",
        Kind::number(1, 60, " min", &[2, 5, 10], true),
    ),
    Field::new(
        "mark_read",
        "Mark read",
        Kind::set_of(Choices::fixed(MARK_READ_TRIGGERS), false),
    ),
    Field::new(
        "media_max_age_days",
        "Keep media for (0 = no age limit)",
        Kind::number(0, 3650, " days", &[0, 30, 90, 365], true),
    ),
    Field::new("keep_media", "Never delete its media", OPTIONAL_SWITCH),
    Field::new("topic_name", "Topic name (a template)", Kind::text(true)),
    Field::new("topic_icon", "Topic icon", TOPIC_ICON),
];
/// A topic-name template (`[topics.names]`, plan 099).
pub(crate) const TOPIC_NAME: Kind = Kind::text(false);
/// A topic icon: one emoji from a connector's icon set (plan 099).
pub(crate) const TOPIC_ICON: Kind = Kind::reference(domains::TOPIC_ICON, false);
/// What marks a chat read.
const MARK_READ_TRIGGERS: &[FixedChoice] = &[
    FixedChoice::new("on_send", "When I send into it"),
    FixedChoice::new("button", "With a button on the newest copy"),
];
/// The kinds of message a block can leave out.
const MESSAGE_KINDS: &[FixedChoice] = &[
    FixedChoice::new("text", "Text"),
    FixedChoice::new("image", "Photos"),
    FixedChoice::new("video", "Videos"),
    FixedChoice::new("gif", "GIFs"),
    FixedChoice::new("audio", "Audio"),
    FixedChoice::new("file", "Files"),
    FixedChoice::new("sticker", "Stickers"),
    FixedChoice::new("animated_sticker", "Animated stickers"),
];
/// The media a block can send as files.
const MEDIA_KINDS: &[FixedChoice] = &[
    FixedChoice::new("image", "Photos"),
    FixedChoice::new("video", "Videos"),
    FixedChoice::new("gif", "GIFs"),
    FixedChoice::new("audio", "Audio"),
];
const EDIT_MODES: &[FixedChoice] = &[
    FixedChoice::new("in_place", "Revise the copy"),
    FixedChoice::new("repost", "Reply with the new text"),
];
const DELETE_MODES: &[FixedChoice] = &[
    FixedChoice::new("revoke", "Delete the copy"),
    FixedChoice::new("tombstone", "Reply with a notice"),
];

/// The global chat-state directions.
fn chat_state(config: &Configuration) -> ChatStatePolicy {
    let state = &config.chat_state;
    ChatStatePolicy {
        pin: state.pin,
        mute: state.mute,
        archive: state.archive,
    }
}

/// The `[chats]` blocks: each names a chat or a connector (exactly one),
/// under a map-entry name.
fn chat_settings(config: &Configuration) -> Result<ChatSettingsTable, String> {
    let mut blocks = Vec::new();
    for (name, entry) in &config.chats {
        if !botconf::keys::is_entry_name(name) {
            return Err(format!(
                "[chats.{name}]: a block's name must be non-empty and must not contain '.'"
            ));
        }
        let selector = match (&entry.chat, &entry.connector) {
            (Some(chat), None) => ChatSelector::Chat(chat.0.clone()),
            (None, Some(connector)) => ChatSelector::Connector(ConnectorId(connector.clone())),
            _ => {
                return Err(format!(
                    "[chats.{name}] must name either a chat or a connector"
                ));
            }
        };
        blocks.push(ChatSettingsBlock {
            name: name.clone(),
            selector,
            settings: entry.settings.clone(),
        });
    }
    ChatSettingsTable::new(blocks).map_err(|error| error.to_string())
}

/// The `[topics]` templates and icons (plan 099), checked; an icon none of
/// the live connectors may use is refused.
fn topics(config: &Configuration, facts: &ThreadFactsBook) -> Result<TopicTemplates, String> {
    let topics = TopicTemplates::new(config.topics.names(), config.topics.icons())
        .map_err(|error| error.to_string())?;
    for (kind, icon) in topics.icons() {
        usable_icon(&format!("topics.icons.{kind}"), icon, facts)?;
    }
    Ok(topics)
}

/// The `[chats]` blocks' topic icons, against the live connectors' sets.
fn chat_topic_icons(config: &Configuration, facts: &ThreadFactsBook) -> Result<(), String> {
    for (name, entry) in &config.chats {
        if let Some(icon) = entry
            .settings
            .topic_icon
            .as_deref()
            .map(str::trim)
            .filter(|icon| !icon.is_empty())
        {
            usable_icon(&format!("chats.{name}.topic_icon"), icon, facts)?;
        }
    }
    Ok(())
}

fn usable_icon(key: &str, icon: &str, facts: &ThreadFactsBook) -> Result<(), String> {
    if facts.allows(icon) {
        return Ok(());
    }
    Err(format!(
        "{key}: {icon} is not a topic icon the connected topic connectors may use; \
         pick one of: {}",
        facts.icons().into_iter().collect::<Vec<_>>().join(" ")
    ))
}

/// Options that moved (plan 087), each refused with where it went.
fn moved_options(config: &Configuration) -> Result<(), String> {
    let moved = [
        (
            config.receive_only.is_some(),
            "receive_only",
            "receive_only = true in a [chats.<name>] block naming the chat",
        ),
        (
            config.mirror_deletes_kept.is_some(),
            "mirror_deletes_kept",
            "keep_mirror_deletes = true in a [chats.<name>] block naming the connector",
        ),
        (
            config.stories.muted.is_some(),
            "stories.muted",
            "stories = false in a [chats.<name>] block naming the person's direct chat",
        ),
        (
            config.chat_state.chats.is_some(),
            "chat_state.chats",
            "[chats.<name>] blocks, with the same chat, pin, mute and archive",
        ),
    ];
    match moved.into_iter().find(|(present, _, _)| *present) {
        Some((_, option, to)) => Err(format!("{option} has moved: use {to}")),
        None => Ok(()),
    }
}

// A rule entry, edited field by field. Nested descriptors are not promoted
// to `'static`, so the kind, the form and its pieces each get a `const`.
pub(crate) const RULE: &Kind = &Kind::form(RULE_FORM);
const RULE_FORM: &Form = &Form::new(RULE_FIELDS, r#"{"kind": "many-to-one"}"#);
const RULE_KINDS: &[FixedChoice] = &[
    FixedChoice::new("one-to-one", "One chat to one chat"),
    FixedChoice::new("many-to-one", "Every chat into one, a thread each"),
];
/// Fields that do not apply to the chosen `kind` carry a `when` and stay
/// hidden (and are dropped when the kind changes). A new rule, or a rule whose
/// kind changes, needs several fields at once, so the panel builds it in a
/// draft, asks for the required fields, and stores it on Save; `derive` still
/// validates the whole entry. `only_chats` and `except_chats` share a group:
/// setting one clears the other, as a rule may not have both.
const RULE_FIELDS: &[Field] = &[
    Field::new(
        "kind",
        "Kind",
        Kind::one_of(Choices::fixed(RULE_KINDS), false, true),
    )
    .required(),
    Field::new(
        "priority",
        "Priority (lower first)",
        Kind::number(-1000, 1000, "", &[-1, 0, 1], true),
    ),
    Field::new(
        "source",
        "Source chat (one-to-one)",
        Kind::reference(domains::CHAT, false),
    )
    .when("kind", "one-to-one")
    .required(),
    Field::new(
        "source_connector",
        "Source connector (many-to-one)",
        Kind::reference(domains::CONNECTOR, false),
    )
    .when("kind", "many-to-one")
    .required(),
    Field::new(
        "destination",
        "Destination chat",
        Kind::reference(domains::CHAT, false),
    )
    .required(),
    Field::new(
        "only_chats",
        "Only these chats",
        Kind::reference(domains::CHAT, true),
    )
    .group("filter")
    .when("kind", "many-to-one"),
    Field::new(
        "except_chats",
        "Every chat except these",
        Kind::reference(domains::CHAT, true),
    )
    .group("filter")
    .when("kind", "many-to-one"),
];

/// Each connector's `owner_ids`, checked: no blank id and no id twice on one
/// connector.
fn owners(config: &Configuration) -> Result<HashMap<ConnectorId, HashSet<String>>, String> {
    let mut owners = HashMap::new();
    for connector in &config.connectors {
        let mut ids = HashSet::new();
        for id in &connector.owner_ids {
            if id.trim().is_empty() {
                return Err(format!(
                    "connector {}: owner_ids must not contain a blank id",
                    connector.id
                ));
            }
            if !ids.insert(id.clone()) {
                return Err(format!(
                    "connector {}: owner id {id:?} is listed twice",
                    connector.id
                ));
            }
        }
        owners.insert(ConnectorId(connector.id.clone()), ids);
    }
    Ok(owners)
}

/// The rules in match order: by `priority`, then by id. A map has no order of
/// its own, and the first matching rule wins.
fn rules(config: &Configuration) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for (id, entry) in &config.rules {
        if !botconf::keys::is_entry_name(id) {
            return Err(format!(
                "rule id {id:?} must be non-empty and must not contain '.'"
            ));
        }
        if entry.id.is_some() {
            return Err(format!(
                "rule {id:?}: remove the id field; a rule's id is its key"
            ));
        }
        let flow = entry.flow.clone().into_rule_kind(id)?;
        rules.push((
            entry.priority,
            Rule {
                id: RuleId(id.clone()),
                flow,
            },
        ));
    }
    rules.sort_by(|(a_priority, a), (b_priority, b)| {
        a_priority.cmp(b_priority).then_with(|| a.id.0.cmp(&b.id.0))
    });
    Ok(rules.into_iter().map(|(_, rule)| rule).collect())
}

impl WuphfSchema {
    /// Every connector's token, failing when one is unset or empty, as
    /// provider tokens do.
    fn connector_tokens(
        &self,
        config: &Configuration,
    ) -> Result<HashMap<ConnectorId, String>, String> {
        let mut tokens = HashMap::new();
        for connector in &config.connectors {
            let Some(token) = (self.env)(&connector.token_env).filter(|token| !token.is_empty())
            else {
                return Err(format!(
                    "connector {} reads its token from {}, which is unset or empty",
                    connector.id, connector.token_env
                ));
            };
            tokens.insert(ConnectorId(connector.id.clone()), token);
        }
        Ok(tokens)
    }
}
