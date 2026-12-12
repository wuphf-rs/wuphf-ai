//! The configuration types, as the TOML file (and the environment) spell
//! them.

use botconf::Describe;
use botconf::describe::Description;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use wuphf_functions::FunctionsConfig;
pub use wuphf_model::ChatTarget;
use wuphf_model::{
    ChatAddress, ChatFilter, ChatKind, ChatSettings, ChatStateDirection, ConnectorId, RuleKind,
};
use wuphf_update::config::UpdatesConfig;

/// The core configuration file's description: every option, from the types
/// below. The checked-in example (`config/example.toml`) is its example.
pub fn description() -> Description {
    Description::of::<Configuration>("wuphf core", FILE_DESCRIPTION)
}

const FILE_DESCRIPTION: &str = "Every key can be overridden by an environment variable: \
     `WUPHF_CORE_` plus the key path in upper case, with `__` between levels \
     (`WUPHF_CORE_LISTEN`, `WUPHF_CORE_FUNCTIONS__MAX_DEADLINE_MS`).\n\n\
     A chat is written as one string, `connector:chat`, optionally `#thread` \
     (`telegram-main:telegram:channel:2060340733#12`). The connector is everything before \
     the first `:`, so chat ids may contain `:`. Inside the chat and the thread, write `#` \
     as `%23` and `%` as `%25`. Connector ids may not contain `:`, `#`, `%` or spaces.\n\n\
     Runtime settings (`notify`, `chats`, `rules`, `chat_state`, \
     `stories`, `channels`, `media_retention`, `topics`) can also be changed while the core \
     runs, from a settings panel or `wuphf-server settings`: stored overrides win over this \
     file, and unsetting one goes back to it.";

/// The core configuration.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct Configuration {
    /// The address the core's gRPC services listen on (connectors, providers,
    /// the observer, the settings service).
    #[botconf(example = "127.0.0.1:50051")]
    pub listen: SocketAddr,
    /// The SQLite database holding messages, media and the runtime settings'
    /// overrides.
    #[botconf(example = "sqlite://wuphf.sqlite")]
    pub database_url: String,
    /// The largest media file the core accepts, in bytes.
    #[serde(default = "default_max_media_bytes")]
    pub max_media_bytes: usize,
    /// How long media no message refers to is kept, in seconds.
    #[serde(default = "default_orphan_media_retention_seconds")]
    pub orphan_media_retention_seconds: u64,
    /// Token the observer service (the TUI and Neovim read surface) requires
    /// as `authorization: Bearer <token>`. It also opens media upload and
    /// download, so observer clients can open and send attachments.
    ///
    /// Leave it unset only when `listen` is bound to a local address: without
    /// it the observer, which can read every captured chat, is
    /// unauthenticated.
    #[serde(default)]
    pub observer_token: Option<Secret>,
    /// The connectors the core accepts.
    ///
    /// Connectors are thin pipes. The core only trusts a session that presents
    /// the connector's token (`authorization: Bearer <token>`, read from the
    /// environment variable named by `token_env`) and whose registration
    /// matches an entry here. The core refuses to start while a connector's
    /// variable is unset or empty: list a connector only when you run it. A
    /// second session for a connector whose session is still live is refused
    /// (ALREADY_EXISTS); the connector keeps retrying and gets in once the old
    /// session has ended. Media upload and download accept any connector's or
    /// function provider's token.
    ///
    /// How a connector renders replicated copies (attachments as files, text
    /// spillover, edit and delete rendering) is set in each connector's own
    /// config file under `[rendering]`; a `[chats]` block changes it for one
    /// chat or one connector.
    #[serde(default)]
    #[botconf(example = [
        {
            "id": "whatsapp-main",
            "platform": "whatsapp",
            "token_env": "WUPHF_CONNECTOR_WHATSAPP_MAIN_TOKEN",
            "supports_disappearing_timers": true,
            "supports_sticker_packs": true,
        },
        {
            "id": "instagram-main",
            "platform": "instagram",
            "token_env": "WUPHF_CONNECTOR_INSTAGRAM_MAIN_TOKEN",
        },
        {
            "id": "telegram-main",
            "platform": "telegram",
            "token_env": "WUPHF_CONNECTOR_TELEGRAM_MAIN_TOKEN",
            "supports_threads": true,
            "supports_topic_create": true,
        },
    ])]
    pub connectors: Vec<ConnectorConfiguration>,
    /// Routing rules by id: which chats mirror each other. Lower priority
    /// numbers match first.
    ///
    /// Each rule is its own runtime entry (`rules.<id>`). A rule's id is how
    /// its conversations remember it: renaming a rule (changing its key)
    /// starts new mirror threads.
    ///
    /// Rules declare a flow between a source and a destination. The source end
    /// owns conversation identity; replication itself is two-way. When several
    /// rules match the same chat, the one with the lowest `priority` (default
    /// 0) wins, then the lowest id. Set it only when rules overlap, e.g.
    /// `priority = -1` on a one-to-one exception to a many-to-one catch-all.
    ///
    /// Chat ids may be written in any address form the platform uses for the
    /// chat. WhatsApp reaches a contact as both a phone JID
    /// (`<number>@s.whatsapp.net`) and a hidden LID (`<number>@lid`), and
    /// delivers messages under either; a list entry written with one form
    /// selects (or, in a blocklist, excludes) the chat under all of them, as
    /// soon as the connector has reported that the forms belong together.
    /// Group ids (`<id>@g.us`) have a single form.
    #[serde(default)]
    #[botconf(
        per_entry,
        panel = crate::schema::RULE.clone(),
        example = {
            "wa-to-telegram-mirror": {
                "kind": "many-to-one",
                "source_connector": "whatsapp-main",
                "destination": "telegram-main:telegram:channel:2060340733",
            },
            "ig-to-telegram-mirror": {
                "kind": "many-to-one",
                "source_connector": "instagram-main",
                "destination": "telegram-main:telegram:channel:2060340733",
            },
        },
    )]
    pub rules: BTreeMap<String, RuleEntry>,
    /// Chats that receive notices about connector trouble.
    ///
    /// A connector that loses its session stops bridging silently (from the
    /// outside that looks exactly like nobody writing to you), so it tells the
    /// core, which relays a message here. A notice is never sent through the
    /// connector that raised it: a logged-out WhatsApp cannot deliver the news
    /// that it is logged out. List a target on each platform you want to stay
    /// reachable on, and leave this out to keep notices in the log only.
    #[serde(default)]
    #[botconf(
        runtime,
        title = "Notice targets",
        domain = "wuphf.chat",
        example = ["telegram-main:telegram:user:704338780"],
    )]
    pub notify: Vec<ChatTarget>,
    /// Per-chat settings by name (plan 087): each block names a `chat` (a
    /// source chat, its mirror topic, or a community covering its groups) or
    /// a `connector` (every chat of it), and changes some settings there.
    ///
    /// `pin`, `mute` and `archive` are as in `[chat_state]`.
    ///
    /// `receive_only = true`: nothing typed in the mirror is sent into the
    /// chat (a message or edit is refused with a note; reactions still go),
    /// on top of the chats the connectors report as receive-only (WhatsApp:
    /// Status, channels you don't own or admin, admin-only groups where you're
    /// not admin).
    ///
    /// `stories = false`, on a person's direct chat: their stories are not
    /// mirrored. A muted story is dropped, not stored: unmuting brings back
    /// none.
    ///
    /// `keep_mirror_deletes = true`: deleting your message's mirror copy
    /// leaves it on the source (by default it is deleted there too, a story
    /// included).
    ///
    /// `skip = ["sticker"]` leaves those kinds of message out, and
    /// `senders_only` / `senders_except` (people's direct chats) leave out
    /// some people's messages in a group: dropped from the source side, not
    /// stored. Your own messages always go. `edits`, `deletes`, `reactions`
    /// and `receipts` say which way each crosses, like `pin`.
    ///
    /// `typing = true` shows you typing in the chat for a moment before what
    /// you send from the mirror goes out (`typing_min_ms` to
    /// `typing_max_ms`), which needs the connector online: it stays online
    /// for `active_minutes` after your latest such send, and WhatsApp holds
    /// back your phone's notifications meanwhile.
    ///
    /// `show_typing = true` shows the contact's or members' "typing…" in
    /// the chat's mirror topic while the connector is online for you there
    /// (`active_minutes` after your latest send from the mirror): WhatsApp
    /// tells the bridge only then.
    ///
    /// `mark_read = ["on_send", "button"]` marks the chat read on WhatsApp as
    /// you send into it from the mirror, and with a "Mark read" button on the
    /// newest copy in its topic. With read receipts off in WhatsApp only your
    /// phone sees it read.
    ///
    /// `media_max_age_days` keeps the chat's media that many days instead of
    /// `media_retention.max_age_days` (0: at any age; the size cap still
    /// applies), and `keep_media = true` never purges it.
    ///
    /// `files`, `max_message_length`, `edit_mode` and `delete_mode` change
    /// how copies are rendered, over the target connector's own
    /// `[rendering]`: `files = ["image", "video"]` sends those as documents,
    /// so the platform does not recompress them. They are read from the side
    /// a copy goes to: a block on a chat covers its copies in the mirror and
    /// what you send into it, and a connector's block only that connector's
    /// copies.
    ///
    /// For each setting the most specific block wins: one naming the source
    /// chat, then its mirror topic, then its community, then the source's
    /// connector, then the mirror's connector, then the global value. A chat
    /// may be written in any of its address forms (a WhatsApp phone JID or
    /// LID). Two blocks naming the same chat may not set the same setting;
    /// when they meet only through two forms of one chat, neither applies
    /// there and the owner gets a notice.
    ///
    /// A block's name is free (`[chats.family]`); it cannot be the chat id,
    /// which may contain `.`.
    #[serde(default)]
    #[botconf(
        per_entry,
        title = "Chat settings",
        panel = crate::schema::CHAT_SETTINGS.clone(),
        example = {
            "family": {
                "chat": "whatsapp-main:120363000000000000@g.us",
                "mute": "off",
                "receive_only": true,
            },
            "aunt": {
                "chat": "whatsapp-main:15550001111@s.whatsapp.net",
                "stories": false,
            },
            "whatsapp": {
                "connector": "whatsapp-main",
                "keep_mirror_deletes": true,
            },
        },
    )]
    pub chats: BTreeMap<String, ChatSettingsEntry>,
    // Moved to `[chats.<name>]` (plan 087): refused with a pointer there.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) receive_only: Option<serde::de::IgnoredAny>,
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) mirror_deletes_kept: Option<serde::de::IgnoredAny>,
    /// Pin, mute and archive sync between a source chat and its mirror topic
    /// (Telegram: a pinned topic, the topic's notifications, a closed topic).
    /// Muting a topic needs a Telegram user session (a bot's notify settings
    /// mean nothing).
    #[serde(default)]
    pub chat_state: ChatStateConfig,
    /// Stories (WhatsApp Status): which are mirrored, and whether their mirror
    /// copies are deleted when they expire.
    #[serde(default)]
    pub stories: StoriesConfig,
    /// WhatsApp channels: how often their posts' reaction counts are read for
    /// the footer line under each mirrored post.
    #[serde(default)]
    pub channels: ChannelsConfig,
    /// How long the media of bridged messages is kept: by age, and by the
    /// total size of all stored media.
    ///
    /// The core keeps every media file it bridges, as an archive once each
    /// copy of its message is delivered. Purging a file drops its bytes:
    /// messages, replies and edits keep working, but a send retried after the
    /// purge cannot carry the file. Media still on its way (or held by a
    /// health pause) and chat pictures are never purged. A `[chats]` block
    /// sets `media_max_age_days` for one chat, or `keep_media = true` to keep
    /// its media forever. Purged space goes back to the OS: the first start
    /// after upgrading converts the database once (a full VACUUM, which needs
    /// free disk space the size of the database).
    #[serde(default)]
    pub media_retention: MediaRetentionConfig,
    /// What the owner is told through the notice targets (`notify`), besides
    /// trouble.
    #[serde(default)]
    pub notices: NoticesConfig,
    /// How mirror topics are named and iconed (plan 099): a template per
    /// kind of chat, and an icon per kind. A `[chats]` block's `topic_name`
    /// and `topic_icon` change them for one chat, a community or a
    /// connector. Changing one renames the topics it covers, one every 3
    /// seconds.
    #[serde(default)]
    pub topics: TopicsConfig,
    #[serde(default)]
    pub functions: FunctionsConfig,
    #[serde(default)]
    pub updates: UpdatesConfig,
    // Present only when the file holds a `[connector_settings]` table, which
    // `derive` refuses: a connector's settings take their base from the
    // connector's own file, so a second base here would make unsetting an
    // override ambiguous.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) connector_settings: Option<serde::de::IgnoredAny>,
    // `[plugin_settings]`, refused the same way: a plugin's base is its own
    // file.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) plugin_settings: Option<serde::de::IgnoredAny>,
}

fn default_max_media_bytes() -> usize {
    32 * 1024 * 1024
}

fn default_orphan_media_retention_seconds() -> u64 {
    24 * 60 * 60
}

/// `[stories]` (plan 084): a story is a message of a chat whose connector
/// reports that replies to it are private (WhatsApp Status).
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct StoriesConfig {
    /// Mirror stories at all. Off, nobody's story is mirrored (stories already
    /// mirrored stay).
    #[serde(default = "default_true")]
    #[botconf(runtime, title = "Mirror stories")]
    pub mirror: bool,
    // Moved to `[chats.<name>]` `stories = false` (plan 087): refused with a
    // pointer there.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) muted: Option<serde::de::IgnoredAny>,
    /// Delete the mirror copies of a story 24 hours after it was posted, as
    /// WhatsApp does. Off, the mirror keeps them.
    #[serde(default)]
    #[botconf(runtime, title = "Expire story copies")]
    pub expire_copies: bool,
}

impl Default for StoriesConfig {
    fn default() -> Self {
        Self {
            mirror: true,
            muted: None,
            expire_copies: false,
        }
    }
}

fn default_true() -> bool {
    true
}

/// `[topics]` (plan 099): how mirror topics are named and iconed.
#[derive(Debug, Clone, Default, Deserialize, Serialize, Describe)]
pub struct TopicsConfig {
    /// The name of each kind of chat's topics: a template (Jinja, as
    /// minijinja runs it). It may use `name` (the chat's best name: a
    /// person's saved name, else `Business (Business)`, else `Push
    /// (number)`, else the number; a group's or channel's own name),
    /// `saved`, `push`, `business`, `number`, `username`, `community`,
    /// `platform`, `connector` and `kind`, each empty when unknown, as in
    /// `{% if number %}{{ number }}{% endif %}`. Empty takes the default
    /// shown.
    #[serde(default)]
    pub names: TopicNamesConfig,
    /// The icon of each kind of chat's topics: one emoji from the icon set
    /// of the connector the topics are on (Telegram's topic icons). Empty
    /// for none.
    #[serde(default)]
    pub icons: TopicIconsConfig,
}

impl TopicsConfig {
    /// The templates per kind, for the core.
    pub fn names(&self) -> BTreeMap<ChatKind, String> {
        let names = &self.names;
        BTreeMap::from([
            (ChatKind::Direct, names.direct.clone()),
            (ChatKind::Group, names.group.clone()),
            (ChatKind::Channel, names.channel.clone()),
            (ChatKind::Community, names.community.clone()),
            (ChatKind::Status, names.status.clone()),
            (ChatKind::Calls, names.calls.clone()),
        ])
    }

    /// The icons per kind, for the core.
    pub fn icons(&self) -> BTreeMap<ChatKind, String> {
        let icons = &self.icons;
        BTreeMap::from([
            (ChatKind::Direct, icons.direct.clone()),
            (ChatKind::Group, icons.group.clone()),
            (ChatKind::Channel, icons.channel.clone()),
            (ChatKind::Community, icons.community.clone()),
            (ChatKind::Status, icons.status.clone()),
            (ChatKind::Calls, icons.calls.clone()),
        ])
    }
}

/// `[topics.names]`: a template per kind of chat.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct TopicNamesConfig {
    /// A person's direct chat.
    #[serde(default = "default_direct_name")]
    #[botconf(runtime, title = "Direct chat topics", panel = crate::schema::TOPIC_NAME)]
    pub direct: String,
    /// A group (`community` names the community it belongs to).
    #[serde(default = "default_group_name")]
    #[botconf(runtime, title = "Group topics", panel = crate::schema::TOPIC_NAME)]
    pub group: String,
    /// A channel (WhatsApp).
    #[serde(default = "default_channel_name")]
    #[botconf(runtime, title = "Channel topics", panel = crate::schema::TOPIC_NAME)]
    pub channel: String,
    /// A community's own chat (WhatsApp).
    #[serde(default = "default_community_name")]
    #[botconf(runtime, title = "Community topics", panel = crate::schema::TOPIC_NAME)]
    pub community: String,
    /// The Status topic, where stories are mirrored.
    #[serde(default = "default_status_name")]
    #[botconf(runtime, title = "Status topic", panel = crate::schema::TOPIC_NAME)]
    pub status: String,
    /// The Calls topic, where calls are noted.
    #[serde(default = "default_calls_name")]
    #[botconf(runtime, title = "Calls topic", panel = crate::schema::TOPIC_NAME)]
    pub calls: String,
}

impl Default for TopicNamesConfig {
    fn default() -> Self {
        Self {
            direct: default_direct_name(),
            group: default_group_name(),
            channel: default_channel_name(),
            community: default_community_name(),
            status: default_status_name(),
            calls: default_calls_name(),
        }
    }
}

fn default_direct_name() -> String {
    wuphf_core::default_name(ChatKind::Direct).to_owned()
}

fn default_group_name() -> String {
    wuphf_core::default_name(ChatKind::Group).to_owned()
}

fn default_channel_name() -> String {
    wuphf_core::default_name(ChatKind::Channel).to_owned()
}

fn default_community_name() -> String {
    wuphf_core::default_name(ChatKind::Community).to_owned()
}

fn default_status_name() -> String {
    wuphf_core::default_name(ChatKind::Status).to_owned()
}

fn default_calls_name() -> String {
    wuphf_core::default_name(ChatKind::Calls).to_owned()
}

/// `[topics.icons]`: an icon per kind of chat, none by default.
#[derive(Debug, Clone, Default, Deserialize, Serialize, Describe)]
pub struct TopicIconsConfig {
    /// A person's direct chat.
    #[serde(default)]
    #[botconf(runtime, title = "Direct chat icon", panel = crate::schema::TOPIC_ICON)]
    pub direct: String,
    /// A group.
    #[serde(default)]
    #[botconf(runtime, title = "Group icon", panel = crate::schema::TOPIC_ICON)]
    pub group: String,
    /// A channel.
    #[serde(default)]
    #[botconf(runtime, title = "Channel icon", panel = crate::schema::TOPIC_ICON)]
    pub channel: String,
    /// A community's own chat.
    #[serde(default)]
    #[botconf(runtime, title = "Community icon", panel = crate::schema::TOPIC_ICON)]
    pub community: String,
    /// The Status topic.
    #[serde(default)]
    #[botconf(runtime, title = "Status icon", panel = crate::schema::TOPIC_ICON)]
    pub status: String,
    /// The Calls topic.
    #[serde(default)]
    #[botconf(runtime, title = "Calls icon", panel = crate::schema::TOPIC_ICON)]
    pub calls: String,
}

/// `[notices]`: the owner's notices that are not about trouble.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct NoticesConfig {
    /// Tell the owner each time the core starts, and each time a connector or
    /// function provider connects to it (every reconnect included), so a
    /// restart or a deploy is seen to have come up.
    #[serde(default = "default_true")]
    #[botconf(runtime, title = "Startup notices")]
    pub startups: bool,
    /// After an update, tell the owner what changed: the release notes of
    /// every version since the one the core last ran, built into
    /// `wuphf-server`. Off, they are skipped for good.
    #[serde(default = "default_true")]
    #[botconf(runtime, title = "Release notes")]
    pub release_notes: bool,
    /// Relay notices from wuphf's developer (a breaking change on a
    /// platform, an urgent update), each once. The core reads them every 6
    /// hours from `feed_url` and sends only those signed with wuphf's release
    /// key (`updates.wuphf.public_key`). Off, nothing is fetched.
    #[serde(default = "default_true")]
    #[botconf(runtime, title = "Developer notices")]
    pub developer: bool,
    /// Where the developer's notices are read from; their signature is the
    /// same address plus `.minisig`.
    #[serde(default = "default_feed_url")]
    pub feed_url: String,
}

impl Default for NoticesConfig {
    fn default() -> Self {
        Self {
            startups: true,
            release_notes: true,
            developer: true,
            feed_url: default_feed_url(),
        }
    }
}

fn default_feed_url() -> String {
    wuphf_update::news::NOTICES_FEED_URL.to_owned()
}

/// `[channels]` (plan 085): the reaction counts of a WhatsApp channel's posts
/// show as a footer line under each mirrored post (`❤️ 120 · 👍 34`), read
/// every few minutes and edited in only when they change.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct ChannelsConfig {
    /// Minutes between two readings of a channel's reaction counts. 0 reads
    /// none, and footers stay as they are.
    #[serde(default = "default_counts_poll_minutes")]
    #[botconf(runtime, title = "Read reaction counts every", panel = crate::schema::MINUTES)]
    pub counts_poll_minutes: u32,
    /// Days after a post was posted that its counts stop updating.
    #[serde(default = "default_counts_max_age_days")]
    #[botconf(runtime, title = "Update counts for", panel = crate::schema::DAYS)]
    pub counts_max_age_days: u32,
}

impl Default for ChannelsConfig {
    fn default() -> Self {
        Self {
            counts_poll_minutes: default_counts_poll_minutes(),
            counts_max_age_days: default_counts_max_age_days(),
        }
    }
}

/// `[media_retention]` (plan 096): when stored media loses its bytes, by age
/// and by the total size of all stored media (oldest first).
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct MediaRetentionConfig {
    /// Days a media file is kept. 0 keeps it at any age.
    #[serde(default)]
    #[botconf(runtime, title = "Keep media for", panel = crate::schema::RETENTION_DAYS)]
    pub max_age_days: u32,
    /// The most media kept, in MiB (all stored files together, not the
    /// database file): over it, the oldest files are purged until the rest
    /// fit. 0 means no cap.
    #[serde(default = "default_max_total_mb")]
    #[botconf(runtime, title = "Media size cap", panel = crate::schema::MEBIBYTES)]
    pub max_total_mb: u32,
}

impl Default for MediaRetentionConfig {
    fn default() -> Self {
        Self {
            max_age_days: 0,
            max_total_mb: default_max_total_mb(),
        }
    }
}

fn default_max_total_mb() -> u32 {
    5 * 1024
}

fn default_counts_poll_minutes() -> u32 {
    15
}

fn default_counts_max_age_days() -> u32 {
    30
}

/// `[chat_state]`: each state's direction, named from the source chat
/// (`to_mirror`: source → mirror, `to_source`: mirror → source). A `[chats]`
/// block changes them for one chat.
#[derive(Debug, Clone, Default, Deserialize, Serialize, Describe)]
pub struct ChatStateConfig {
    /// Which way pinning crosses between a chat and its mirror topic.
    #[serde(default)]
    #[botconf(runtime, title = "Pin", panel = crate::schema::DIRECTION)]
    pub pin: ChatStateDirection,
    /// Which way muting crosses between a chat and its mirror topic.
    #[serde(default)]
    #[botconf(runtime, title = "Mute", panel = crate::schema::DIRECTION)]
    pub mute: ChatStateDirection,
    /// Which way archiving (closing the topic) crosses between a chat and its
    /// mirror topic.
    #[serde(default)]
    #[botconf(runtime, title = "Archive", panel = crate::schema::DIRECTION)]
    pub archive: ChatStateDirection,
    // Moved to `[chats.<name>]` (plan 087): refused with a pointer there.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) chats: Option<serde::de::IgnoredAny>,
}

/// One `[chats.<name>]` block (plan 087): the chat (or connector) it is for,
/// and the settings it changes there. A setting left out takes the next block
/// down, then the global value.
#[derive(Debug, Clone, Default, Deserialize, Serialize, Describe)]
pub struct ChatSettingsEntry {
    /// The chat, in any of its address forms: a source chat, its mirror topic
    /// (with its `#thread`; a forum without one names none of its topics),
    /// or a WhatsApp community, which covers its groups below their own
    /// blocks. Set this or `connector`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[botconf(domain = "wuphf.chat")]
    pub chat: Option<ChatTarget>,
    /// Every chat of this connector, below the blocks that name a chat. Set
    /// this or `chat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[botconf(domain = "wuphf.connector")]
    pub connector: Option<String>,
    #[serde(flatten)]
    pub settings: ChatSettings,
}

/// One routing rule, as written under `[rules.<id>]`. The id is the key.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct RuleEntry {
    /// Lower numbers are tried first when several rules match the same chat;
    /// ties go by id. Only needed when rules overlap.
    #[serde(default)]
    pub priority: i32,
    #[serde(flatten)]
    pub flow: RuleEntryKind,
    // Present only when an old list-style rule (with its `id` field) was
    // pasted unchanged. Serde cannot reject unknown fields next to a
    // flattened one, so `derive` rejects this one by name.
    #[serde(default, skip_serializing)]
    #[botconf(skip)]
    pub(crate) id: Option<serde::de::IgnoredAny>,
}

/// The shape of a rule as the config writes it: [`RuleKind`] with every chat
/// as a `connector:chat#thread` string, and the filter as two optional lists.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum RuleEntryKind {
    /// One fixed source chat mirrored into one fixed destination chat
    /// (optionally a thread within it).
    #[botconf(title = "One chat to one chat")]
    OneToOne {
        #[botconf(domain = "wuphf.chat")]
        source: ChatTarget,
        #[botconf(domain = "wuphf.chat")]
        destination: ChatTarget,
    },
    /// Every chat on the source connector, each mirrored into its own topic
    /// auto-created inside the destination container chat. It may limit its
    /// source chats with `only_chats` (an allowlist) or `except_chats` (a
    /// blocklist), not both; the chats must be on `source_connector`.
    #[botconf(title = "Every chat into one, a thread each")]
    ManyToOne {
        /// The connector whose chats are mirrored.
        #[botconf(domain = "wuphf.connector")]
        source_connector: ConnectorId,
        #[botconf(domain = "wuphf.chat")]
        destination: ChatTarget,
        /// Only these source chats are mirrored. Excludes `except_chats`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[botconf(domain = "wuphf.chat")]
        only_chats: Option<Vec<ChatTarget>>,
        /// Every source chat except these is mirrored. Excludes `only_chats`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[botconf(domain = "wuphf.chat")]
        except_chats: Option<Vec<ChatTarget>>,
    },
}

impl RuleEntryKind {
    /// The model's form of this rule: each chat split back into its connector
    /// and address, and the filter lists turned into a [`ChatFilter`].
    pub fn into_rule_kind(self, rule_id: &str) -> Result<RuleKind, String> {
        match self {
            RuleEntryKind::OneToOne {
                source,
                destination,
            } => Ok(RuleKind::OneToOne {
                source_connector: source.0.connector_id,
                source_chat: source.0.address,
                destination_connector: destination.0.connector_id,
                destination_chat: destination.0.address,
            }),
            RuleEntryKind::ManyToOne {
                source_connector,
                destination,
                only_chats,
                except_chats,
            } => {
                let filter_chats = |chats: Vec<ChatTarget>| -> Result<Vec<ChatAddress>, String> {
                    chats
                        .into_iter()
                        .map(|chat| {
                            if chat.0.connector_id == source_connector {
                                Ok(chat.0.address)
                            } else {
                                Err(format!(
                                    "rule {rule_id:?}: filter chat {} is not on source connector {}",
                                    chat.0, source_connector.0
                                ))
                            }
                        })
                        .collect()
                };
                let source_chats_filter = match (only_chats, except_chats) {
                    (None, None) => ChatFilter::All,
                    (Some(chats), None) => ChatFilter::Only {
                        chats: filter_chats(chats)?,
                    },
                    (None, Some(chats)) => ChatFilter::Not {
                        chats: filter_chats(chats)?,
                    },
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "rule {rule_id:?}: use only_chats or except_chats, not both"
                        ));
                    }
                };
                Ok(RuleKind::ManyToOne {
                    source_connector,
                    source_chats_filter,
                    destination_connector: destination.0.connector_id,
                    destination_chat: destination.0.address,
                })
            }
        }
    }
}

/// One connector the core accepts.
#[derive(Debug, Clone, Deserialize, Serialize, Describe)]
pub struct ConnectorConfiguration {
    /// The connector's id, as its own config names it (`connector_id`).
    pub id: String,
    /// `whatsapp`, `telegram`, `instagram`, `x`, `discord`, `signal`,
    /// `slack`, `matrix`, or `other:<name>`.
    pub platform: String,
    /// Environment variable holding this connector's token. The connector
    /// presents it as `authorization: Bearer <token>`; its own config names
    /// the same variable (`core_token_env`).
    #[botconf(env = token)]
    pub token_env: String,
    /// The connector can post into threads (topics). A many-to-one
    /// destination needs it and `supports_topic_create`.
    #[serde(default)]
    pub supports_threads: bool,
    /// The connector can create threads (topics).
    #[serde(default)]
    pub supports_topic_create: bool,
    /// The core stamps a chat's disappearing-messages timer on sends to this
    /// connector and the connector reports the timers it observes. Part of
    /// the registration, so it must match the connector's own config.
    #[serde(default)]
    pub supports_disappearing_timers: bool,
    /// The connector sends a whole sticker pack as the platform's installable
    /// pack (plan 090: WhatsApp); the core sends packs only to such
    /// connectors and the rest get the pack's link. Part of the registration,
    /// so it must match the connector's own config.
    #[serde(default)]
    pub supports_sticker_packs: bool,
    /// Platform user ids of the owner on this connector, as the connector
    /// reports actors (e.g. "704338780" for a Telegram user). Settings
    /// requests a connector makes on behalf of anyone else are refused.
    /// File-only: never a runtime setting, since it decides who may change
    /// the others.
    #[serde(default)]
    pub owner_ids: Vec<String>,
}

/// A secret configuration value. It reads like a plain string, but never
/// comes back out: the settings store answers reads by serializing the
/// configuration, so serializing writes `"<redacted>"`, and `Debug` hides it
/// from logs. [`Secret::expose`] is the only way to the value.
#[derive(Clone, Deserialize, Describe)]
#[serde(transparent)]
#[botconf(secret)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("<redacted>")
    }
}
