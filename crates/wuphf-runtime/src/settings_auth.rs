//! Who may use the core's settings service, and the names its panel shows.
//!
//! The settings store lives in the core, and the core decides who may change
//! it: connectors never decide, they pass along who acted (the `actor` of a
//! request) and the core checks it.
//!
//! - A connector authenticates with its own connector token (plan 034). Its
//!   request is allowed only when the actor's platform user id is one of
//!   **that** connector's `owner_ids`, so a connector cannot act for another
//!   connector's owner, and a request with no actor is refused, except that
//!   a connector may read and watch its own settings section
//!   (`connector_settings.<id>`) for itself, to apply them.
//! - The observer token (held by the TUI, which can already send messages as
//!   the owner) acts as the owner and needs no actor. With no observer token
//!   configured, nothing is accepted as the observer.
//!
//! [`WuphfNames`] names the references the settings hold: chats (from the
//! titles the core has stored), connectors and rules.

use crate::auth::{ConnectorTokens, bearer_token};
use crate::connector_settings::section_connector;
use crate::live_sessions::{COMMAND_TIMEOUT, LiveSessions};
use botconf_grpc::proto::Actor;
use botconf_grpc::proto::settings_server::SettingsServer;
use botconf_grpc::{Authorizer, Operation, Principal, SettingsService};
use botconf_panel::{
    ActOutcome, Context, DataInput, DataPage, DataSource, DataViewer, Name, Names, Panel,
    Previewer, SectionAction,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;
use tonic::Status;
use tonic::metadata::MetadataMap;
use tracing::warn;
use wuphf_core::render_chat_name;
use wuphf_model::{
    ChatAddress, ChatKind, ChatName, ChatRef, ConnectorId, ListedChat, ObservedChat,
};
use wuphf_settings::{PanelTokenStore, SettingsStore, WuphfSchema, domains};
use wuphf_storage::{
    ChatProfileStore, ObservationStore, PanelTokens, StorageResult, TopologyStore,
};

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The principal recorded for changes made with the observer token.
const OBSERVER: &str = "observer";

/// The command a platform's settings panel is opened with, for the panel's
/// texts (`/wuphf` on Telegram).
pub const PANEL_COMMAND: &str = "wuphf";

/// The core's `botconf.v1.Settings` service: the settings store and its
/// panel, whose long buttons' handles are kept in `storage` so they survive a
/// restart, behind [`WuphfAuthorizer`], with [`WuphfNames`] naming the
/// references. A connector's section also offers the commands its live
/// session declared (`commands`, plan 058). `preview` describes a change
/// before the panel stores it (plan 099: the topics it renames).
pub fn settings_server<S>(
    settings: Arc<SettingsStore>,
    storage: Arc<S>,
    connectors: Arc<ConnectorTokens>,
    observer_token: Option<String>,
    commands: Arc<LiveSessions>,
    pages: Option<(&str, Arc<dyn DataSource>)>,
    preview: Option<Previewer>,
) -> SettingsServer<SettingsService<WuphfSchema>>
where
    S: ObservationStore + TopologyStore + ChatProfileStore + PanelTokens,
{
    let panel = domains::all().into_iter().fold(
        Panel::new(Arc::clone(&settings))
            .token_store(PanelTokenStore::new(Arc::clone(&storage)))
            .command(PANEL_COMMAND),
        Panel::domain,
    );
    let panel = with_commands(panel, commands);
    // The host's data pages (the Health page, plan 079), behind a home-screen
    // button.
    let panel = match pages {
        Some((title, source)) => panel.data(title, SharedPages(source)),
        None => panel,
    };
    let panel = match preview {
        Some(preview) => panel.preview(move |call| preview(call)),
        None => panel,
    };
    SettingsService::new(
        Arc::new(panel),
        WuphfAuthorizer::new(Arc::clone(&settings), connectors, observer_token),
    )
    .names(WuphfNames::new(storage, settings))
    // Export writes the backup from the config file's description.
    .description(wuphf_settings::description())
    .into_server()
}

/// Buttons on each connector's section for the commands its live session
/// declared, run on that session.
pub(crate) fn with_commands(
    panel: Panel<WuphfSchema>,
    commands: Arc<LiveSessions>,
) -> Panel<WuphfSchema> {
    let offered = Arc::clone(&commands);
    panel
        .section_actions(move |_, section| {
            section_connector(section)
                .map(|connector| offered.offered(connector))
                .unwrap_or_default()
                .into_iter()
                .map(|command| SectionAction {
                    id: command.id,
                    title: command.title,
                })
                .collect()
        })
        .on_action(move |call| {
            let commands = Arc::clone(&commands);
            Box::pin(async move {
                let connector = section_connector(&call.section)
                    .ok_or_else(|| format!("{} is not a connector's section", call.section))?;
                commands.run(connector, &call.action, COMMAND_TIMEOUT).await
            })
        })
}

/// Decides every settings request (see the module docs).
pub struct WuphfAuthorizer {
    store: Arc<SettingsStore>,
    connectors: Arc<ConnectorTokens>,
    /// `None` refuses the observer credential.
    observer_token: Option<String>,
}

impl WuphfAuthorizer {
    /// `observer_token` is the observer service's token; an empty one counts
    /// as none.
    pub fn new(
        store: Arc<SettingsStore>,
        connectors: Arc<ConnectorTokens>,
        observer_token: Option<String>,
    ) -> Self {
        Self {
            store,
            connectors,
            observer_token: observer_token.filter(|token| !token.is_empty()),
        }
    }
}

impl Authorizer for WuphfAuthorizer {
    fn authorize(
        &self,
        metadata: &MetadataMap,
        actor: Option<&Actor>,
        operation: Operation<'_>,
    ) -> Result<Principal, Status> {
        let Some(token) = bearer_token(metadata).filter(|token| !token.is_empty()) else {
            return Err(Status::unauthenticated("valid bearer token required"));
        };
        if self
            .observer_token
            .as_deref()
            .is_some_and(|expected| wuphf_model::tokens_match(token, expected))
        {
            return Ok(Principal {
                actor: Some(OBSERVER.to_owned()),
            });
        }
        let Some(connector) = self.connectors.connector_for(token) else {
            return Err(Status::unauthenticated("valid bearer token required"));
        };
        // A connector may read and follow its own settings section for
        // itself, with no one acting: that is how it applies them (plan 040).
        if actor.is_none_or(|actor| actor.id.is_empty())
            && reads_only_own_section(connector, &operation)
        {
            return Ok(Principal {
                actor: Some(connector.0.clone()),
            });
        }
        let Some(actor) = actor.filter(|actor| !actor.id.is_empty()) else {
            return Err(Status::permission_denied(
                "a connector must say who is acting",
            ));
        };
        let snapshot = self.store.current();
        let is_owner = snapshot
            .derived
            .owners
            .get(connector)
            .is_some_and(|owners| owners.contains(&actor.id));
        if !is_owner {
            return Err(Status::permission_denied("not allowed"));
        }
        Ok(Principal {
            actor: Some(format!("{}:{}", connector.0, actor.id)),
        })
    }
}

/// Whether `operation` only reads `connector`'s own settings section: a
/// `Watch` or `Get` at or below `connector_settings.<id>`. An empty `Watch`
/// (every key) or a `List` reads more than that.
fn reads_only_own_section(connector: &ConnectorId, operation: &Operation<'_>) -> bool {
    let own = crate::connector_settings::section_path(connector);
    let is_own = |key: &str| {
        key == own
            || key
                .strip_prefix(own.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    };
    match operation {
        Operation::Watch { prefixes } => {
            !prefixes.is_empty() && prefixes.iter().all(|prefix| is_own(prefix))
        }
        Operation::Read { key: Some(key) } => is_own(key),
        _ => false,
    }
}

/// Names for the references the core's settings hold.
pub struct WuphfNames<S> {
    storage: Arc<S>,
    store: Arc<SettingsStore>,
}

impl<S> WuphfNames<S>
where
    S: ObservationStore + TopologyStore + ChatProfileStore,
{
    pub fn new(storage: Arc<S>, store: Arc<SettingsStore>) -> Self {
        Self { storage, store }
    }

    /// The name of a chat reference: its chat's title, and for a thread, the
    /// title of the conversation the thread belongs to.
    async fn chat_name(&self, chat: &ChatRef) -> StorageResult<Option<String>> {
        let whole = ChatAddress::new(chat.address.chat_id.clone(), None);
        let chat_name = self.chat_title(&chat.connector_id, &whole).await?;
        if chat.address.thread_id.is_none() {
            return Ok(chat_name);
        }
        let thread_name = self
            .conversation_title(&chat.connector_id, &chat.address)
            .await?;
        Ok(match (chat_name, thread_name) {
            (Some(chat_name), Some(thread_name)) => Some(format!("{chat_name} › {thread_name}")),
            (Some(name), None) | (None, Some(name)) => Some(name),
            (None, None) => None,
        })
    }

    /// A chat's title: the connector's chat list's or the observation log's,
    /// under this address or one of its linked forms, else the title of the
    /// conversation it is the source of.
    async fn chat_title(
        &self,
        connector: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<String>> {
        if let Some(title) = self.listed_title(connector, address).await? {
            return Ok(Some(title));
        }
        for linked in self.storage.linked_addresses(connector, address).await? {
            if let Some(title) = self.listed_title(connector, &linked).await? {
                return Ok(Some(title));
            }
        }
        self.conversation_title(connector, address).await
    }

    /// The title the connector listed the chat with (plan 088), else the
    /// observation log's.
    async fn listed_title(
        &self,
        connector: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<String>> {
        let routing = Arc::clone(&self.store.current().derived.routing);
        let listed = self
            .storage
            .known_chat(connector, &address.chat_id)
            .await?
            .and_then(|chat| render_chat_name(&routing, connector, &chat.name));
        match listed {
            Some(title) => Ok(Some(title)),
            None => self.observed_title(connector, address).await,
        }
    }

    async fn observed_title(
        &self,
        connector: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<String>> {
        Ok(self
            .storage
            .observed_chat(connector, &address.chat_id)
            .await?
            .and_then(|chat| chat.title))
    }

    /// The title of the conversation the endpoint at `address` belongs to.
    async fn conversation_title(
        &self,
        connector: &ConnectorId,
        address: &ChatAddress,
    ) -> StorageResult<Option<String>> {
        let Some(endpoint) = self.storage.resolve_endpoint(connector, address).await? else {
            return Ok(None);
        };
        Ok(self
            .storage
            .conversation_for_endpoint(endpoint)
            .await?
            .and_then(|conversation| conversation.title))
    }

    /// `<id> (<platform>)`, as the configuration names the platform.
    fn connector_name(&self, id: &str) -> Option<String> {
        let snapshot = self.store.current();
        let connector = snapshot
            .config
            .connectors
            .iter()
            .find(|connector| connector.id == id)?;
        Some(format!("{id} ({})", connector.platform))
    }

    /// Every chat a picker offers (plan 088), before any query: the chats
    /// with messages, most recent first, then the chats the connectors listed
    /// that have none. A listed direct chat whose linked form (a WhatsApp
    /// phone JID or LID) is already offered is left out.
    async fn picker_chats(&self) -> StorageResult<Vec<PickerChat>> {
        let observed = self.storage.list_observed_chats().await?;
        let listed = self.storage.list_known_chats().await?;
        let routing = Arc::clone(&self.store.current().derived.routing);
        let mut chats = merge_picker_chats(observed, listed, |connector, name| {
            render_chat_name(&routing, connector, name)
        });
        let offered: HashSet<(ConnectorId, String)> = chats
            .iter()
            .map(|chat| (chat.connector_id.clone(), chat.chat_id.clone()))
            .collect();
        let mut kept = Vec::with_capacity(chats.len());
        for chat in chats.drain(..) {
            if chat.direct_listed_only {
                let address = ChatAddress::new(chat.chat_id.clone(), None);
                let linked = self
                    .storage
                    .linked_addresses(&chat.connector_id, &address)
                    .await?;
                if linked.iter().any(|form| {
                    offered.contains(&(chat.connector_id.clone(), form.chat_id.clone()))
                }) {
                    continue;
                }
            }
            kept.push(chat);
        }
        Ok(kept)
    }

    /// Whether a rule mirrors this chat: it is the source (or a mirror) of a
    /// conversation a rule created.
    async fn is_mirrored(&self, connector: &ConnectorId, chat_id: &str) -> StorageResult<bool> {
        let address = ChatAddress::new(chat_id, None);
        let Some(endpoint) = self.storage.resolve_endpoint(connector, &address).await? else {
            return Ok(false);
        };
        Ok(self
            .storage
            .conversation_for_endpoint(endpoint)
            .await?
            .is_some_and(|conversation| conversation.rule_id.is_some()))
    }

    /// The chats matching `query` (in their id or title) on configured
    /// connectors, in [`Self::picker_chats`] order, from the `offset`th: at
    /// most `limit`.
    async fn chat_candidates(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Vec<(Value, Name)> {
        let chats = match self.picker_chats().await {
            Ok(chats) => chats,
            Err(error) => {
                warn!(%error, "settings panel: failed to list chats");
                return Vec::new();
            }
        };
        let snapshot = self.store.current();
        let configured = |id: &ConnectorId| {
            snapshot
                .derived
                .connectors
                .iter()
                .any(|connector| &connector.id == id)
        };
        let query = query.to_lowercase();
        let page: Vec<PickerChat> = chats
            .into_iter()
            .filter(|chat| configured(&chat.connector_id) && chat.matches(&query))
            .skip(offset)
            .take(limit)
            .collect();
        let mut candidates = Vec::with_capacity(page.len());
        for chat in page {
            let mirrored = self
                .is_mirrored(&chat.connector_id, &chat.chat_id)
                .await
                .unwrap_or_else(|error| {
                    warn!(%error, "settings panel: failed to look up a chat's mirror");
                    false
                });
            let id = chat.id();
            // The id names its connector already.
            let label = match &chat.title {
                Some(title) => chat_label(title, &chat.connector_id, mirrored),
                None => name(id.clone()),
            };
            candidates.push((Value::String(id), label));
        }
        candidates
    }

    /// One page of the references of `domain` matching `query`.
    async fn candidates_from(
        &self,
        domain: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Vec<(Value, Name)> {
        let snapshot = self.store.current();
        let query_lower = query.to_lowercase();
        let keep = |id: &str| query.is_empty() || id.to_lowercase().contains(&query_lower);
        match domain {
            domains::CHAT => self.chat_candidates(query, offset, limit).await,
            // In configuration order.
            domains::CONNECTOR => snapshot
                .config
                .connectors
                .iter()
                .filter(|connector| keep(&connector.id))
                .skip(offset)
                .take(limit)
                .map(|connector| {
                    let label = format!("{} ({})", connector.id, connector.platform);
                    (Value::String(connector.id.clone()), name(label))
                })
                .collect(),
            domains::RULE => {
                let mut ids: Vec<&String> = snapshot.config.rules.keys().collect();
                ids.sort();
                ids.into_iter()
                    .filter(|id| keep(id))
                    .skip(offset)
                    .take(limit)
                    .map(|id| (Value::String(id.clone()), name(id.clone())))
                    .collect()
            }
            // The icons the connected topic connectors may use (plan 099).
            domains::TOPIC_ICON => self
                .store
                .schema()
                .thread_facts()
                .icons()
                .into_iter()
                .filter(|icon| keep(icon))
                .skip(offset)
                .take(limit)
                .map(|icon| (Value::String(icon.clone()), name(icon)))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// How much of a chat's title a button shows: cut there, so that the
/// connector after it still shows.
const BUTTON_TITLE_CHARS: usize = 28;

fn name(label: String) -> Name {
    Name {
        short: label.clone(),
        full: label,
    }
}

/// A chat's name with its connector, since one chat can be on two accounts
/// of a platform: `Family · whatsapp-main`. On buttons a long title is cut.
/// A chat a rule mirrors says so (`🔁 Family · whatsapp-main` on a button,
/// `Family · whatsapp-main · mirrored` in full), so a picker tells the chats
/// that have a topic from those that do not.
fn chat_label(title: &str, connector: &ConnectorId, mirrored: bool) -> Name {
    let short = if title.chars().count() > BUTTON_TITLE_CHARS {
        let cut: String = title.chars().take(BUTTON_TITLE_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        title.to_owned()
    };
    let (mark, suffix) = if mirrored {
        ("🔁 ", " · mirrored")
    } else {
        ("", "")
    };
    Name {
        full: format!("{title} · {connector}{suffix}"),
        short: format!("{mark}{short} · {connector}"),
    }
}

/// One chat a picker offers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PickerChat {
    connector_id: ConnectorId,
    chat_id: String,
    title: Option<String>,
    /// Only a connector listed it, as a direct chat: it may be another form
    /// of a chat already offered.
    direct_listed_only: bool,
}

impl PickerChat {
    /// `connector:chat`.
    fn id(&self) -> String {
        ChatRef {
            connector_id: self.connector_id.clone(),
            address: ChatAddress::new(self.chat_id.clone(), None),
        }
        .to_string()
    }

    /// Whether `query` (lowercased) is part of the id or the title. An empty
    /// query matches every chat.
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.id().to_lowercase().contains(query)
            || self
                .title
                .as_ref()
                .is_some_and(|title| title.to_lowercase().contains(query))
    }
}

/// The chats with messages (most recent first, titled by the connector's
/// list when it names them), then the listed chats without messages (by
/// connector, then title). Each chat once. A listed chat is titled as its
/// topic would be (`render`, plan 099).
fn merge_picker_chats(
    observed: Vec<ObservedChat>,
    listed: Vec<(ConnectorId, ListedChat)>,
    render: impl Fn(&ConnectorId, &ChatName) -> Option<String>,
) -> Vec<PickerChat> {
    let mut titles: HashMap<(ConnectorId, String), String> = HashMap::new();
    let mut listed_only = Vec::new();
    let observed_ids: HashSet<(ConnectorId, String)> = observed
        .iter()
        .map(|chat| (chat.connector_id.clone(), chat.chat_id.clone()))
        .collect();
    for (connector_id, chat) in listed {
        let key = (connector_id.clone(), chat.chat_id.clone());
        let title = render(&connector_id, &chat.name);
        if observed_ids.contains(&key) {
            if let Some(title) = title {
                titles.insert(key, title);
            }
            continue;
        }
        listed_only.push(PickerChat {
            direct_listed_only: chat.name.kind == ChatKind::Direct,
            title,
            chat_id: chat.chat_id,
            connector_id,
        });
    }
    observed
        .into_iter()
        .map(|chat| {
            let key = (chat.connector_id.clone(), chat.chat_id.clone());
            PickerChat {
                title: titles.remove(&key).or(chat.title),
                connector_id: chat.connector_id,
                chat_id: chat.chat_id,
                direct_listed_only: false,
            }
        })
        .chain(listed_only)
        .collect()
}

impl<S> Names for WuphfNames<S>
where
    S: ObservationStore + TopologyStore + ChatProfileStore,
{
    fn name<'a>(&'a self, domain: &'a str, id: &'a Value) -> BoxFuture<'a, Option<Name>> {
        Box::pin(async move {
            let id = id.as_str()?;
            match domain {
                domains::CONNECTOR => self.connector_name(id).map(name),
                // Rules are keyed by id; nothing nicer exists.
                domains::RULE => Some(name(id.to_owned())),
                // An icon is its own name.
                domains::TOPIC_ICON => Some(name(id.to_owned())),
                domains::CHAT => {
                    let chat = ChatRef::from_str(id).ok()?;
                    match self.chat_name(&chat).await {
                        Ok(found) => {
                            found.map(|title| chat_label(&title, &chat.connector_id, false))
                        }
                        Err(error) => {
                            warn!(%error, chat = id, "settings panel: failed to name a chat");
                            None
                        }
                    }
                }
                _ => None,
            }
        })
    }

    fn candidates<'a>(
        &'a self,
        domain: &'a str,
        query: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Vec<(Value, Name)>> {
        Box::pin(self.candidates_from(domain, query, 0, limit))
    }

    fn candidates_page<'a>(
        &'a self,
        domain: &'a str,
        query: &'a str,
        offset: usize,
        limit: usize,
    ) -> BoxFuture<'a, Vec<(Value, Name)>> {
        Box::pin(self.candidates_from(domain, query, offset, limit))
    }
}

#[cfg(test)]
mod tests;

/// A shared data source, as the panel takes one.
struct SharedPages(Arc<dyn DataSource>);

impl DataSource for SharedPages {
    fn page<'a>(
        &'a self,
        viewer: &'a DataViewer,
        route: &'a str,
    ) -> BoxFuture<'a, Result<DataPage, String>> {
        self.0.page(viewer, route)
    }

    fn act<'a>(
        &'a self,
        viewer: &'a DataViewer,
        route: &'a str,
        action: &'a str,
        input: Option<DataInput>,
    ) -> BoxFuture<'a, Result<ActOutcome, String>> {
        self.0.act(viewer, route, action, input)
    }

    fn open<'a>(
        &'a self,
        viewer: &'a DataViewer,
        context: &'a Context,
    ) -> BoxFuture<'a, Option<String>> {
        self.0.open(viewer, context)
    }
}
