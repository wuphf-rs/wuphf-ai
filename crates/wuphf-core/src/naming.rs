//! Naming mirror topics (plan 099): what a conversation's threads are called
//! and which icon they show, rendered from its source chat's name parts with
//! the owner's templates ([`crate::topic_name`]).
//!
//! `Conversation.title` and `icon` hold what the threads were last given. A
//! new render that differs renames them: at once when a chat's parts change,
//! paced when a template changes ([`Core::reconcile_topic_names`] queues them
//! and [`Core::next_resync`] hands them out). A conversation is only written
//! as its rename is saved, so a restart before a queued rename leaves it
//! differing, and the next reconcile queues it again.
//!
//! Chats mirrored before plan 099 have no parts: [`Core::queue_name_backfill`]
//! asks their connector for them (`DescribeChats`), one chat per
//! [`Core::next_describe`] call, which the runtime paces like the renames.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use wuphf_model::{
    CALLS_CHAT_ID, ChatName, ChatProfile, ConnectorId, Conversation, ConversationId, Dispatch,
    DispatchId, Endpoint, EndpointId,
};
use wuphf_storage::Storage;

use crate::topic_name::render_title;
use crate::{Core, CoreError, RoutingConfig};

/// How long an answer to a `DescribeChats` is waited for.
pub const DESCRIBE_TIMEOUT_MS: u64 = 20_000;

/// How often the runtime hands out a queued rename (and a queued
/// `DescribeChats`): platforms limit how fast topics may be renamed.
pub const RENAME_EVERY: Duration = Duration::from_secs(3);

/// At most this many renames are listed in a preview.
const PREVIEW_SAMPLES: usize = 3;

/// A thread's name and icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadName {
    pub title: String,
    /// An emoji; `None` for the platform's default icon.
    pub icon: Option<String>,
}

/// A rename a routing configuration would make (see
/// [`Core::topic_renames`]): what a conversation's threads are called now,
/// and what they would be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicRename {
    pub conversation: ConversationId,
    /// The threads' name now; `None` before they were first named.
    pub title: Option<String>,
    /// The threads' icon now.
    pub icon: Option<String>,
    pub to: ThreadName,
}

/// How a chat is named where no conversation names it (the pickers, the
/// observer): `name` rendered with its kind's template.
pub fn render_chat_name(
    routing: &RoutingConfig,
    connector: &ConnectorId,
    name: &ChatName,
) -> Option<String> {
    let platform = routing
        .connector(connector)
        .map(|info| info.platform.to_string())
        .unwrap_or_default();
    render_title(
        routing.topics().name(name.kind),
        name,
        &platform,
        &connector.0,
    )
}

/// Why a chat's name is asked of its connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// It never reported parts (mirrored before plan 099): its threads are
    /// renamed only if the render differs.
    Backfill,
    /// A `/resync`: the conversation's threads are renamed even when
    /// unchanged; `reply_at` is the topic the command was typed in.
    Resync {
        conversation: ConversationId,
        reply_at: Option<EndpointId>,
    },
}

#[derive(Clone, Debug)]
struct Describe {
    connector: ConnectorId,
    chat_id: String,
    purpose: Purpose,
}

/// A `DescribeChats` for the runtime to send to `connector_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DescribeRequest {
    pub connector_id: ConnectorId,
    pub request_id: String,
    pub chat_ids: Vec<String>,
}

/// A conversation waiting for its rename.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rename {
    pub conversation: ConversationId,
    /// Rename even when the render is what the threads already have.
    pub force: bool,
    pub reply_at: Option<EndpointId>,
}

/// The paced naming work, in memory: a restart forgets it, and the next
/// reconcile and backfill find what is still to do.
#[derive(Default)]
pub(crate) struct NamingQueue {
    renames: VecDeque<Rename>,
    describes: VecDeque<Describe>,
    /// Chats with a describe queued, so none is queued twice.
    describing: HashSet<(ConnectorId, String)>,
    /// Describes sent and not answered, by request id, with when.
    asked: HashMap<String, (Describe, u64)>,
    requests: u64,
    /// A `/resync`'s rename of the topic it was typed in, by dispatch, with
    /// the title it set: answered "Already named" when it changed nothing.
    pub(crate) awaiting: HashMap<DispatchId, String>,
}

impl NamingQueue {
    /// Queue a rename of `rename.conversation`, merged into one already
    /// queued. Whether it is new.
    pub(crate) fn push_rename(&mut self, rename: Rename) -> bool {
        if let Some(queued) = self
            .renames
            .iter_mut()
            .find(|queued| queued.conversation == rename.conversation)
        {
            queued.force |= rename.force;
            queued.reply_at = queued.reply_at.or(rename.reply_at);
            return false;
        }
        self.renames.push_back(rename);
        true
    }

    pub(crate) fn pop_rename(&mut self) -> Option<Rename> {
        self.renames.pop_front()
    }

    /// Queue asking for a chat's name; a `/resync`'s goes first. Whether it
    /// is new.
    fn push_describe(&mut self, describe: Describe) -> bool {
        let key = (describe.connector.clone(), describe.chat_id.clone());
        if !self.describing.insert(key) {
            if let Purpose::Resync { .. } = describe.purpose
                && let Some(queued) = self.describes.iter_mut().find(|queued| {
                    queued.connector == describe.connector && queued.chat_id == describe.chat_id
                })
            {
                queued.purpose = describe.purpose;
            }
            return false;
        }
        match describe.purpose {
            Purpose::Resync {
                reply_at: Some(_), ..
            } => self.describes.push_front(describe),
            _ => self.describes.push_back(describe),
        }
        true
    }

    fn pop_describe(&mut self, now_ms: u64) -> Option<DescribeRequest> {
        let describe = self.describes.pop_front()?;
        self.describing
            .remove(&(describe.connector.clone(), describe.chat_id.clone()));
        self.requests += 1;
        let request_id = format!("describe-{}", self.requests);
        let request = DescribeRequest {
            connector_id: describe.connector.clone(),
            request_id: request_id.clone(),
            chat_ids: vec![describe.chat_id.clone()],
        };
        self.asked.insert(request_id, (describe, now_ms));
        Some(request)
    }

    /// Stop waiting for `request_id`: a `/resync`'s rename goes ahead with
    /// what is known.
    fn give_up(&mut self, request_id: &str) {
        if let Some((describe, _)) = self.asked.remove(request_id) {
            self.resync_anyway(describe.purpose);
        }
    }

    /// Give up on every request older than [`DESCRIBE_TIMEOUT_MS`].
    fn expire(&mut self, now_ms: u64) {
        let late: Vec<String> = self
            .asked
            .iter()
            .filter(|(_, (_, at_ms))| now_ms.saturating_sub(*at_ms) >= DESCRIBE_TIMEOUT_MS)
            .map(|(request_id, _)| request_id.clone())
            .collect();
        for request_id in late {
            self.give_up(&request_id);
        }
    }

    fn resync_anyway(&mut self, purpose: Purpose) {
        if let Purpose::Resync {
            conversation,
            reply_at,
        } = purpose
        {
            self.push_rename(Rename {
                conversation,
                force: true,
                reply_at,
            });
        }
    }

    /// How many renames and describes wait.
    pub(crate) fn len(&self) -> usize {
        self.renames.len() + self.describes.len()
    }
}

impl<S> Core<S>
where
    S: Storage,
{
    /// `conversation`'s threads' name and icon as the templates render them
    /// now, from its source chat's parts and the `[chats]` blocks over it.
    /// `None` while the source chat has no parts (mirrored before plan 099
    /// and not described yet) or they name nothing.
    pub(crate) async fn render_conversation(
        &self,
        routing: &RoutingConfig,
        conversation: &Conversation,
    ) -> Result<Option<ThreadName>, CoreError> {
        let Some(name) = self
            .source_profile(conversation)
            .await?
            .and_then(|profile| profile.name)
        else {
            return Ok(None);
        };
        let settings = self.conversation_settings(routing, conversation).await?;
        let template = settings
            .topic_name
            .as_deref()
            .filter(|template| !template.trim().is_empty())
            .unwrap_or_else(|| routing.topics().name(name.kind));
        let connector = &conversation.source.connector_id;
        let platform = routing
            .connector(connector)
            .map(|info| info.platform.to_string())
            .unwrap_or_default();
        let Some(title) = render_title(template, &name, &platform, &connector.0) else {
            return Ok(None);
        };
        let icon = match settings.topic_icon.as_deref().map(str::trim) {
            Some(icon) => (!icon.is_empty()).then(|| icon.to_owned()),
            None => routing.topics().icon(name.kind).map(str::to_owned),
        };
        Ok(Some(ThreadName { title, icon }))
    }

    /// How the core names `connector`'s chat `chat_id` to the owner (a call
    /// note, a notice): the name of the threads of the conversation it is the
    /// source of, else its parts rendered with its kind's template, else the
    /// title its connector sent before plan 099. `None` when nothing is
    /// known.
    pub(crate) async fn chat_display_name(
        &self,
        routing: &RoutingConfig,
        connector: &ConnectorId,
        chat_id: &str,
    ) -> Result<Option<String>, CoreError> {
        for (conversation, endpoint) in self.conversations_of_chat(connector, chat_id).await? {
            if conversation.title.is_some()
                && self.is_source_endpoint(&conversation, endpoint).await?
            {
                return Ok(conversation.title);
            }
        }
        let Some(profile) = self.storage.chat_profile(connector, chat_id).await? else {
            return Ok(None);
        };
        Ok(profile
            .name
            .as_ref()
            .and_then(|name| render_chat_name(routing, connector, name))
            .or(profile.title)
            .filter(|title| !title.trim().is_empty()))
    }

    /// Store `name` as the parts of `connector`'s chat `chat_id`. Whether
    /// they changed.
    pub(crate) async fn remember_name(
        &self,
        connector: &ConnectorId,
        chat_id: &str,
        name: &ChatName,
    ) -> Result<bool, CoreError> {
        let mut profile = self
            .storage
            .chat_profile(connector, chat_id)
            .await?
            .unwrap_or_else(|| ChatProfile::new(connector.clone(), chat_id));
        if profile.name.as_ref() == Some(name) {
            return Ok(false);
        }
        profile.name = Some(name.clone());
        self.storage.put_chat_profile(&profile).await?;
        Ok(true)
    }

    /// Give `conversation`'s threads `name` when it differs from what they
    /// were last given; the saved renames.
    pub(crate) async fn retitle_conversation(
        &self,
        routing: &Arc<RoutingConfig>,
        conversation: Conversation,
        name: &ThreadName,
    ) -> Result<Vec<Dispatch>, CoreError> {
        if conversation.title.as_deref() == Some(name.title.as_str())
            && conversation.icon == name.icon
        {
            return Ok(Vec::new());
        }
        self.apply_name(routing, conversation, name).await
    }

    /// Store `name` on `conversation` and rename each of its provisioned
    /// mirror threads; the saved renames. A thread not provisioned yet takes
    /// the name when it is created.
    pub(crate) async fn apply_name(
        &self,
        routing: &Arc<RoutingConfig>,
        mut conversation: Conversation,
        name: &ThreadName,
    ) -> Result<Vec<Dispatch>, CoreError> {
        self.storage
            .set_conversation_name(conversation.id, &name.title, name.icon.as_deref())
            .await?;
        conversation.title = Some(name.title.clone());
        conversation.icon = name.icon.clone();
        let renames = self
            .with_routing(routing)
            .route_retitle(&conversation, name)
            .await?;
        let (pending, _) = self.save_dispatches(routing, renames).await?;
        Ok(pending)
    }

    /// The name a message from `origin` gives its conversation's threads.
    /// From the source chat, its parts are stored, and when they changed
    /// (or the conversation has no name yet) the conversation is renamed:
    /// the renames are returned with the title a new thread takes. Otherwise
    /// the title is the stored one, or the source chat id.
    pub(crate) async fn name_from_message(
        &self,
        routing: &Arc<RoutingConfig>,
        origin: &Endpoint,
        conversation_id: ConversationId,
        parts: Option<&ChatName>,
    ) -> Result<(String, Vec<Dispatch>), CoreError> {
        let Some(conversation) = self.storage.conversation(conversation_id).await? else {
            return Ok((origin.chat_id.clone(), Vec::new()));
        };
        let fallback = conversation.source.address.chat_id.clone();
        let from_source = conversation.source.connector_id == origin.connector_id
            && conversation.source.address.chat_id == origin.chat_id;
        if !from_source {
            return Ok((conversation.title.unwrap_or(fallback), Vec::new()));
        }
        let changed = match parts {
            Some(parts) => {
                self.remember_name(&origin.connector_id, &origin.chat_id, parts)
                    .await?
            }
            None => false,
        };
        if !changed && conversation.title.is_some() {
            return Ok((conversation.title.unwrap_or(fallback), Vec::new()));
        }
        match self.render_conversation(routing, &conversation).await? {
            Some(name) => {
                let title = name.title.clone();
                let renames = self
                    .retitle_conversation(routing, conversation, &name)
                    .await?;
                Ok((title, renames))
            }
            None => Ok((conversation.title.unwrap_or(fallback), Vec::new())),
        }
    }

    /// Queue a paced rename of every conversation whose threads' name or
    /// icon differs from what the templates render now: run at startup and
    /// after the settings change. How many were queued.
    pub async fn reconcile_topic_names(&self) -> Result<usize, CoreError> {
        let routing = self.routing.routing();
        let renames = self.topic_renames(&routing).await?;
        let mut naming = self.naming.lock().unwrap();
        let queued = renames
            .into_iter()
            .filter(|rename| {
                naming.push_rename(Rename {
                    conversation: rename.conversation,
                    force: false,
                    reply_at: None,
                })
            })
            .count();
        Ok(queued)
    }

    /// The renames `routing` would make: each conversation with mirror
    /// threads whose name or icon, rendered under `routing`, differs from
    /// what its threads have. A chat without parts renders nothing, so it
    /// is left out.
    pub async fn topic_renames(
        &self,
        routing: &RoutingConfig,
    ) -> Result<Vec<TopicRename>, CoreError> {
        let mut renames = Vec::new();
        for id in self.storage.threaded_conversations().await? {
            let Some(conversation) = self.storage.conversation(id).await? else {
                continue;
            };
            let Some(to) = self.render_conversation(routing, &conversation).await? else {
                continue;
            };
            if conversation.title.as_deref() == Some(to.title.as_str())
                && conversation.icon == to.icon
            {
                continue;
            }
            renames.push(TopicRename {
                conversation: id,
                title: conversation.title,
                icon: conversation.icon,
                to,
            });
        }
        Ok(renames)
    }

    /// What switching to `routing` would do to the topics, as a settings
    /// change previews it: how many would be renamed, with a few of them
    /// (the first by name; conversations record no activity time). `None`
    /// when none would be.
    pub async fn preview_topic_renames(
        &self,
        routing: &RoutingConfig,
    ) -> Result<Option<String>, CoreError> {
        Ok(describe_renames(self.topic_renames(routing).await?))
    }

    /// Queue asking `connector` for the parts of each source chat it has
    /// threads for but no parts of (mirrored before plan 099), each once:
    /// run when it connects. How many were queued.
    pub async fn queue_name_backfill(&self, connector: &ConnectorId) -> Result<usize, CoreError> {
        let mut queued = 0;
        for id in self.storage.threaded_conversations().await? {
            let Some(conversation) = self.storage.conversation(id).await? else {
                continue;
            };
            let source = &conversation.source;
            if source.connector_id != *connector
                || source.address.thread_id.is_some()
                || source.address.chat_id == CALLS_CHAT_ID
            {
                continue;
            }
            let named = self
                .source_profile(&conversation)
                .await?
                .is_some_and(|profile| profile.name.is_some());
            if named {
                continue;
            }
            let describe = Describe {
                connector: connector.clone(),
                chat_id: source.address.chat_id.clone(),
                purpose: Purpose::Backfill,
            };
            if self.naming.lock().unwrap().push_describe(describe) {
                queued += 1;
            }
        }
        Ok(queued)
    }

    /// Ask for `conversation`'s source chat's parts before a forced rename
    /// (a `/resync`). The Calls chat and a topic as source have no connector
    /// to ask: their rename is queued at once.
    pub(crate) fn queue_resync(&self, conversation: &Conversation, reply_at: Option<EndpointId>) {
        let source = &conversation.source;
        let purpose = Purpose::Resync {
            conversation: conversation.id,
            reply_at,
        };
        let mut naming = self.naming.lock().unwrap();
        if source.address.thread_id.is_some() || source.address.chat_id == CALLS_CHAT_ID {
            naming.resync_anyway(purpose);
            return;
        }
        naming.push_describe(Describe {
            connector: source.connector_id.clone(),
            chat_id: source.address.chat_id.clone(),
            purpose,
        });
    }

    /// The next `DescribeChats` to send, or `None`. A request unanswered
    /// for [`DESCRIBE_TIMEOUT_MS`] is given up first: a `/resync`'s rename
    /// goes ahead with what is known.
    pub fn next_describe(&self, now_ms: u64) -> Option<DescribeRequest> {
        let mut naming = self.naming.lock().unwrap();
        naming.expire(now_ms);
        naming.pop_describe(now_ms)
    }

    /// A `DescribeChats` that could not be sent (its connector is away): a
    /// `/resync`'s rename goes ahead with what is known; a backfill is asked
    /// again when the connector connects.
    pub fn describe_unsent(&self, request_id: &str) {
        self.naming.lock().unwrap().give_up(request_id);
    }

    /// The answer to a `DescribeChats` (or names a connector reports on its
    /// own): store each chat's parts, and rename the threads of the
    /// conversations they are the source of when the render changed. The
    /// conversation of a `/resync` is renamed regardless. The saved
    /// dispatches.
    pub async fn apply_chat_names(
        &self,
        connector: &ConnectorId,
        request_id: &str,
        names: &[(String, ChatName)],
    ) -> Result<Vec<Dispatch>, CoreError> {
        let routing = self.routing.routing();
        let asked = self.naming.lock().unwrap().asked.remove(request_id);
        let resync = match asked.map(|(describe, _)| describe.purpose) {
            Some(Purpose::Resync {
                conversation,
                reply_at,
            }) => Some((conversation, reply_at)),
            _ => None,
        };
        let mut dispatches = Vec::new();
        for (chat_id, name) in names {
            if !self.remember_name(connector, chat_id, name).await? {
                continue;
            }
            for (conversation, endpoint) in self.conversations_of_chat(connector, chat_id).await? {
                if resync.is_some_and(|(id, _)| id == conversation.id)
                    || !self.is_source_endpoint(&conversation, endpoint).await?
                {
                    continue;
                }
                if let Some(name) = self.render_conversation(&routing, &conversation).await? {
                    dispatches.extend(
                        self.retitle_conversation(&routing, conversation, &name)
                            .await?,
                    );
                }
            }
        }
        if let Some((conversation, reply_at)) = resync
            && let Some(conversation) = self.storage.conversation(conversation).await?
        {
            dispatches.extend(
                self.rename_conversation(&routing, conversation, true, reply_at)
                    .await?,
            );
        }
        Ok(dispatches)
    }
}

/// A preview's text for `renames` (see [`Core::preview_topic_renames`]):
/// `None` for none.
fn describe_renames(mut renames: Vec<TopicRename>) -> Option<String> {
    if renames.is_empty() {
        return None;
    }
    renames.sort_by_cached_key(|rename| rename.title.as_deref().unwrap_or_default().to_lowercase());
    let count = renames.len();
    let mut text = if count == 1 {
        "Renames 1 topic:".to_owned()
    } else {
        format!(
            "Renames {count} topics, one every {} seconds:",
            RENAME_EVERY.as_secs()
        )
    };
    for rename in renames.iter().take(PREVIEW_SAMPLES) {
        text.push_str(&format!(
            "\n• {} → {}",
            shown(rename.title.as_deref(), rename.icon.as_deref()),
            shown(Some(&rename.to.title), rename.to.icon.as_deref()),
        ));
    }
    if count > PREVIEW_SAMPLES {
        text.push_str(&format!("\n…and {} more.", count - PREVIEW_SAMPLES));
    }
    Some(text)
}

/// A topic's name as a preview lists it: its icon, then its title.
fn shown(title: Option<&str>, icon: Option<&str>) -> String {
    let title = title.unwrap_or("(unnamed)");
    match icon {
        Some(icon) => format!("{icon} {title}"),
        None => title.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename(title: &str, icon: Option<&str>, to: &str, to_icon: Option<&str>) -> TopicRename {
        TopicRename {
            conversation: ConversationId::new(),
            title: Some(title.into()),
            icon: icon.map(str::to_owned),
            to: ThreadName {
                title: to.into(),
                icon: to_icon.map(str::to_owned),
            },
        }
    }

    #[test]
    fn a_preview_lists_a_few_renames_by_name_and_counts_them() {
        assert_eq!(describe_renames(Vec::new()), None);
        assert_eq!(
            describe_renames(vec![rename("[G] Family", None, "Family", Some("👥"))]).as_deref(),
            Some("Renames 1 topic:\n• [G] Family → 👥 Family")
        );
        let renames = vec![
            rename("[G] Zoo", None, "Zoo", None),
            rename("[P] alice", Some("👤"), "Alice", None),
            rename("[G] Book club", None, "Book club", None),
            rename("[C] News", None, "News", None),
            rename("[G] Family", None, "Family", None),
        ];
        assert_eq!(
            describe_renames(renames).as_deref(),
            Some(
                "Renames 5 topics, one every 3 seconds:\n\
                 • [C] News → News\n\
                 • [G] Book club → Book club\n\
                 • [G] Family → Family\n\
                 …and 2 more."
            )
        );
    }

    fn describe(chat: &str, purpose: Purpose) -> Describe {
        Describe {
            connector: ConnectorId("wa".into()),
            chat_id: chat.into(),
            purpose,
        }
    }

    #[test]
    fn a_rename_is_queued_once_and_keeps_the_strongest_ask() {
        let mut queue = NamingQueue::default();
        let conversation = ConversationId::new();
        let topic = EndpointId::new();
        assert!(queue.push_rename(Rename {
            conversation,
            force: false,
            reply_at: None,
        }));
        assert!(!queue.push_rename(Rename {
            conversation,
            force: true,
            reply_at: Some(topic),
        }));
        assert_eq!(
            queue.pop_rename(),
            Some(Rename {
                conversation,
                force: true,
                reply_at: Some(topic),
            })
        );
        assert_eq!(queue.pop_rename(), None);
    }

    #[test]
    fn a_resync_is_asked_first_and_renamed_when_unanswered() {
        let mut queue = NamingQueue::default();
        let conversation = ConversationId::new();
        let topic = EndpointId::new();
        assert!(queue.push_describe(describe("1@s.whatsapp.net", Purpose::Backfill)));
        assert!(!queue.push_describe(describe("1@s.whatsapp.net", Purpose::Backfill)));
        assert!(queue.push_describe(describe(
            "2@s.whatsapp.net",
            Purpose::Resync {
                conversation,
                reply_at: Some(topic),
            },
        )));
        assert_eq!(queue.len(), 2);

        let first = queue.pop_describe(1_000).unwrap();
        assert_eq!(first.chat_ids, ["2@s.whatsapp.net"]);
        let second = queue.pop_describe(1_000).unwrap();
        assert_eq!(second.chat_ids, ["1@s.whatsapp.net"]);
        assert_ne!(first.request_id, second.request_id);

        queue.expire(1_000 + DESCRIBE_TIMEOUT_MS - 1);
        assert_eq!(queue.pop_rename(), None);
        queue.expire(1_000 + DESCRIBE_TIMEOUT_MS);
        assert_eq!(
            queue.pop_rename(),
            Some(Rename {
                conversation,
                force: true,
                reply_at: Some(topic),
            })
        );
        // The backfill gave up without a rename.
        assert_eq!(queue.pop_rename(), None);
        assert!(queue.asked.is_empty());
    }
}
