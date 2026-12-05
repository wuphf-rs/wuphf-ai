use crate::auth::{ConnectorTokens, bearer_token};
use crate::connector::{ConnectorConnection, ConnectorHubHandle, RegistrationError};
use crate::connector_settings::{ConnectorSettings, declaration_from_wire};
use crate::live_sessions::LiveSessions;
use crate::owner_send::now_ms;
use std::pin::Pin;
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tonic::{Request, Response, Status};
use uuid::Uuid;
use wuphf_core::ThreadFactsBook;
use wuphf_model::{
    Action, Attachment, AttachmentKind, CallPhase, CallReport, ChatActivity, ChatAddress,
    ChatCommunity, ChatKind, ChatListPage, ChatName, ChatPosting, ChatUpdate, Connector,
    ConnectorCapabilities, ConnectorId, ConnectorInput, ConnectorOutput, DeleteMode,
    DisappearingTimer, DispatchAck, DispatchFailed, EditMode, Event, EventKind, InboundWork,
    ListedChat, MediaId, MediaKind, MuteState, NewMessage, NoticeKind, NumberChange,
    ParticipantChange, ParticipantChangeKind, Platform, PresenceHint, ReactionCount,
    ReactorReaction, ReceiptKind, Rendering, ReplyContext, ReportedAvatar, SourceAddress,
    SpanTarget, StickerPack, TextSpan, ThreadFacts,
};
use wuphf_proto::connector as pb;
use wuphf_proto::connector::connector_transport_server::ConnectorTransport;

pub struct GrpcConnectorService {
    hub: ConnectorHubHandle,
    tokens: Arc<ConnectorTokens>,
    /// Where connectors' settings declarations go; `None` refuses them.
    settings: Option<Arc<ConnectorSettings>>,
    /// Where live sessions' commands are offered and run; `None` ignores the
    /// commands connectors declare.
    commands: Option<Arc<LiveSessions>>,
    /// Where what each connector reports about its threads is recorded
    /// (plan 099); `None` records nothing.
    thread_facts: Option<Arc<ThreadFactsBook>>,
}

impl GrpcConnectorService {
    /// A session is accepted only when it presents the token configured for
    /// the connector id in its registration frame.
    pub fn new(hub: ConnectorHubHandle, tokens: Arc<ConnectorTokens>) -> Self {
        Self {
            hub,
            tokens,
            settings: None,
            commands: None,
            thread_facts: None,
        }
    }

    /// Record what each connector reports about its threads at registration
    /// (plan 099): the longest title and the icons it may use.
    pub fn with_thread_facts(mut self, thread_facts: Arc<ThreadFactsBook>) -> Self {
        self.thread_facts = Some(thread_facts);
        self
    }

    /// Offer the commands live sessions declare, and run them on their
    /// sessions.
    pub fn with_commands(mut self, commands: Arc<LiveSessions>) -> Self {
        self.commands = Some(commands);
        self
    }

    /// Accept connectors' settings declarations, each registered as a section
    /// of the core's settings.
    pub fn with_settings(mut self, settings: Arc<ConnectorSettings>) -> Self {
        self.settings = Some(settings);
        self
    }
}

#[tonic::async_trait]
impl ConnectorTransport for GrpcConnectorService {
    type OpenSessionStream =
        Pin<Box<dyn Stream<Item = Result<pb::ServerFrame, Status>> + Send + 'static>>;

    async fn open_session(
        &self,
        request: Request<tonic::Streaming<pb::ClientFrame>>,
    ) -> Result<Response<Self::OpenSessionStream>, Status> {
        let token = bearer_token(request.metadata()).map(str::to_owned);
        let mut incoming = request.into_inner();
        let first = incoming
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("registration frame required"))?;
        let (registration, declaration, commands, tools, thread_facts) = match first.body {
            Some(pb::client_frame::Body::Registration(mut registration)) => {
                // The declaration is not part of the connector's identity: the
                // hub matches the rest against the configured entry.
                let declaration = registration.settings.take();
                let commands = std::mem::take(&mut registration.commands);
                let tools = std::mem::take(&mut registration.tools);
                // Neither are its thread facts: the platform decides them.
                let thread_facts = registration
                    .capabilities
                    .as_mut()
                    .map(|capabilities| ThreadFacts {
                        max_title: capabilities.max_thread_title,
                        icons: std::mem::take(&mut capabilities.topic_icons),
                    })
                    .unwrap_or_default();
                let registration = registration_from_proto(registration)
                    .map_err(|error| Status::invalid_argument(error.to_string()))?;
                (registration, declaration, commands, tools, thread_facts)
            }
            _ => return Err(Status::invalid_argument("first frame must be registration")),
        };
        if !self
            .tokens
            .authenticates(&registration.id, token.as_deref())
        {
            tracing::warn!(
                connector = %registration.id.0,
                "rejecting connector session: unknown connector or wrong token",
            );
            return Err(Status::unauthenticated("unknown connector or wrong token"));
        }
        // A declaration is checked before the session is accepted, so a
        // connector with bad settings never goes live; it is stored and
        // registered once the session is. A connector that declares nothing
        // keeps the section it declared before.
        let declaration = match declaration {
            None => None,
            Some(declaration) => {
                let Some(settings) = &self.settings else {
                    return Err(Status::invalid_argument(
                        "this core does not accept connector settings declarations",
                    ));
                };
                let declaration = declaration_from_wire(&registration.id, declaration);
                settings.section(&declaration).map_err(|error| {
                    Status::invalid_argument(format!("invalid settings declaration: {error}"))
                })?;
                Some((Arc::clone(settings), declaration))
            }
        };
        let connector_id = registration.id.clone();
        let connection = self
            .hub
            .connect(registration)
            .await
            .map_err(|error| match error {
                RegistrationError::Mismatch => Status::failed_precondition(error.to_string()),
                RegistrationError::AlreadyLive => Status::already_exists(error.to_string()),
                RegistrationError::HubStopped => Status::unavailable(error.to_string()),
            })?;
        if let Some((settings, declaration)) = declaration
            && let Err(error) = settings.declare(declaration).await
        {
            tracing::warn!(
                connector = %connector_id.0,
                %error,
                "could not register the connector's settings",
            );
        }
        if let Some(book) = &self.thread_facts {
            book.record(connector_id.clone(), thread_facts);
        }
        let ConnectorConnection { input, mut output } = connection;
        // Lives as long as the outgoing task, so the session's commands are
        // offered exactly while it is live.
        let mut command_session = self
            .commands
            .as_ref()
            .map(|registry| registry.attach(&connector_id.0, commands, tools));
        let registry = self.commands.clone();
        // Fired when the reader returns for any reason, so the outgoing task
        // drops `output` at once and the hub sees the session as no longer live.
        let (ended_tx, mut ended_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ended = ended_tx;
            while let Ok(Some(frame)) = incoming.message().await {
                match &frame.body {
                    Some(pb::client_frame::Body::CommandResult(result)) => {
                        if let Some(registry) = &registry {
                            registry.settle(&connector_id.0, result.clone());
                        }
                        continue;
                    }
                    Some(pb::client_frame::Body::ProbeResult(result)) => {
                        if let Some(registry) = &registry {
                            registry.settle_probe(&connector_id.0, result.clone());
                        }
                        continue;
                    }
                    _ => {}
                }
                let message = match input_from_proto(frame, &connector_id) {
                    Ok(message) => message,
                    Err(error) => {
                        tracing::warn!(
                            connector = %connector_id.0,
                            %error,
                            "closing connector stream after malformed frame",
                        );
                        return;
                    }
                };
                if input.try_send(message).is_err() {
                    tracing::warn!(
                        connector = %connector_id.0,
                        "closing connector stream: input channel is full or closed",
                    );
                    return;
                }
            }
            tracing::info!(connector = %connector_id.0, "connector stream ended");
        });
        let (outgoing_tx, outgoing_rx) = mpsc::channel(32);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    next = output.recv() => {
                        let Some(next) = next else { return };
                        if outgoing_tx.send(Ok(output_to_proto(next))).await.is_err() {
                            return;
                        }
                    }
                    Some(press) = next_press(&mut command_session) => {
                        if outgoing_tx.send(Ok(press)).await.is_err() {
                            return;
                        }
                    }
                    _ = &mut ended_rx => return,
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(outgoing_rx))))
    }
}

/// The next press to write to the session; never, for a service without
/// commands.
async fn next_press(
    session: &mut Option<crate::live_sessions::LiveSession>,
) -> Option<pb::ServerFrame> {
    match session {
        Some(session) => session.frames.recv().await,
        None => std::future::pending().await,
    }
}

#[derive(Debug, Error)]
#[error("{0}")]
struct WireError(String);

fn registration_from_proto(registration: pb::Registration) -> Result<Connector, WireError> {
    Ok(Connector {
        id: ConnectorId(required_string(registration.connector_id, "connector_id")?),
        platform: platform_from_proto(registration.platform)?,
        capabilities: registration
            .capabilities
            .map(|capabilities| ConnectorCapabilities {
                supports_threads: capabilities.supports_threads,
                supports_sticker_packs: capabilities.supports_sticker_packs,
                supports_topic_create: capabilities.supports_topic_create,
                supports_disappearing_timers: capabilities.supports_disappearing_timers,
            })
            .unwrap_or_default(),
    })
}

fn input_from_proto(
    frame: pb::ClientFrame,
    connector_id: &ConnectorId,
) -> Result<ConnectorInput, WireError> {
    match frame.body {
        Some(pb::client_frame::Body::MessageCreate(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: event.chat_name.map(chat_name_from_proto).transpose()?,
            },
            payload: EventKind::NewMessage(NewMessage {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
                author_id: required_string(event.sender, "sender")?,
                participant: event.participant,
                author_name: event.sender_name,
                text: event.text,
                spans: spans_from_proto(event.spans),
                attachments: event
                    .attachments
                    .into_iter()
                    .map(attachment_from_proto)
                    .collect::<Result<_, _>>()?,
                reply_to_native_id: event.reply_to_platform_message_id,
                timestamp_ms: event.timestamp_ms,
                disappearing: event.disappearing.map(timer_from_proto),
                author_account: event.sender_account,
                reply_to_chat_id: event.reply_to_chat_id.filter(|chat| !chat.is_empty()),
                sticker_pack: event
                    .sticker_pack
                    .map(|pack| sticker_pack_from_proto(*pack)),
            }),
        })),
        Some(pb::client_frame::Body::MessageEdit(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: None,
            },
            payload: EventKind::Edit {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
                text: event.text,
                spans: spans_from_proto(event.spans),
            },
        })),
        Some(pb::client_frame::Body::MessageDelete(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: None,
            },
            payload: EventKind::Delete {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
            },
        })),
        Some(pb::client_frame::Body::Acknowledgement(acknowledgement)) => {
            Ok(ConnectorInput::Acknowledgement(DispatchAck {
                dispatch_id: wuphf_model::DispatchId(parse_uuid(
                    &acknowledgement.dispatch_id,
                    "dispatch_id",
                )?),
                native_id: required_string(
                    acknowledgement.platform_message_id,
                    "platform_message_id",
                )?,
                thread_id: acknowledgement.thread_id,
                unchanged: acknowledgement.unchanged,
                parts: acknowledgement.part_message_ids,
            }))
        }
        Some(pb::client_frame::Body::IdentityMigrated(migration)) => {
            Ok(ConnectorInput::Work(Box::new(InboundWork::Migration {
                connector_id: connector_id.clone(),
                old: ChatAddress::new(
                    required_string(migration.old_chat_id, "old_chat_id")?,
                    migration.old_thread_id,
                ),
                new: ChatAddress::new(
                    required_string(migration.new_chat_id, "new_chat_id")?,
                    migration.new_thread_id,
                ),
            })))
        }
        Some(pb::client_frame::Body::OwnerNotice(notice)) => {
            let kind = match pb::NoticeKind::try_from(notice.kind) {
                Ok(pb::NoticeKind::LoggedOut) => NoticeKind::LoggedOut,
                Ok(pb::NoticeKind::AuthRequired) => NoticeKind::AuthRequired,
                Ok(pb::NoticeKind::Degraded) => NoticeKind::Degraded,
                Ok(pb::NoticeKind::Recovered) => NoticeKind::Recovered,
                Ok(pb::NoticeKind::DisappearingTimerUnknown) => {
                    NoticeKind::DisappearingTimerUnknown
                }
                Ok(pb::NoticeKind::MediaUnavailable) => NoticeKind::MediaUnavailable,
                Ok(pb::NoticeKind::LinkRequired) => NoticeKind::LinkRequired,
                // An unset or unknown kind still means the connector is trying
                // to say something is wrong, so it is reported as a degradation
                // rather than dropped.
                Ok(pb::NoticeKind::Unspecified) | Err(_) => NoticeKind::Degraded,
            };
            Ok(ConnectorInput::Work(Box::new(InboundWork::Notice {
                connector_id: connector_id.clone(),
                kind,
                detail: notice.detail,
                media_ids: notice
                    .media_ids
                    .iter()
                    .map(|id| parse_uuid(id, "owner_notice.media_ids").map(MediaId))
                    .collect::<Result<_, _>>()?,
            })))
        }
        Some(pb::client_frame::Body::DispatchFailed(failure)) => {
            Ok(ConnectorInput::DispatchFailed(DispatchFailed {
                dispatch_id: wuphf_model::DispatchId(parse_uuid(
                    &failure.dispatch_id,
                    "dispatch_id",
                )?),
                reason: failure.reason,
            }))
        }
        Some(pb::client_frame::Body::Registration(_)) => {
            Err(WireError("registration already completed".into()))
        }
        // Settled by the session before frames reach here.
        Some(pb::client_frame::Body::CommandResult(_)) => {
            Err(WireError("a command result outside a session".into()))
        }
        Some(pb::client_frame::Body::ProbeResult(_)) => {
            Err(WireError("a probe result outside a session".into()))
        }
        Some(pb::client_frame::Body::ChatUpdate(event)) => {
            Ok(ConnectorInput::Work(Box::new(InboundWork::ChatUpdate {
                connector_id: connector_id.clone(),
                snapshot: event.snapshot,
                updates: event
                    .updates
                    .into_iter()
                    .map(chat_update_from_proto)
                    .collect::<Result<_, WireError>>()?,
            })))
        }
        Some(pb::client_frame::Body::ChatNames(answer)) => {
            Ok(ConnectorInput::Work(Box::new(InboundWork::ChatNames {
                connector_id: connector_id.clone(),
                request_id: answer.request_id,
                names: answer
                    .chats
                    .into_iter()
                    .filter_map(|entry| {
                        let name = entry.name.map(chat_name_from_proto)?;
                        Some(name.map(|name| (entry.chat_id, name)))
                    })
                    .collect::<Result<_, WireError>>()?,
            })))
        }
        Some(pb::client_frame::Body::ReadRequest(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: None,
            },
            payload: EventKind::ReadRequest {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
                actor: required_string(event.actor, "actor")?,
            },
        })),
        Some(pb::client_frame::Body::ChatPresence(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: None,
            },
            payload: EventKind::ChatPresence {
                actor: required_string(event.actor, "actor")?,
                activity: activity_from_proto(event.activity)?,
                from_me: event.from_me,
            },
        })),
        Some(pb::client_frame::Body::ChatList(event)) => {
            Ok(ConnectorInput::Work(Box::new(InboundWork::ChatList {
                connector_id: connector_id.clone(),
                chats: event
                    .chats
                    .into_iter()
                    .map(listed_chat_from_proto)
                    .collect::<Result<_, WireError>>()?,
                page: (!event.list_id.is_empty()).then_some(ChatListPage {
                    list_id: event.list_id,
                    last: event.last,
                }),
            })))
        }
        Some(pb::client_frame::Body::Reaction(event)) => {
            Ok(ConnectorInput::event(Event {
                source: SourceAddress {
                    connector_id: connector_id.clone(),
                    address: ChatAddress::new(
                        required_string(event.chat_id, "chat_id")?,
                        event.thread_id,
                    ),
                    chat_name: None,
                },
                payload: EventKind::Reaction {
                    native_id: required_string(event.platform_message_id, "platform_message_id")?,
                    reactor: required_string(event.sender, "sender")?,
                    reactor_name: event.sender_name,
                    // An empty emoji is the toggle's "cleared" state.
                    emoji: (!event.emoji.is_empty()).then_some(event.emoji),
                    from_me: event.from_me,
                },
            }))
        }
        Some(pb::client_frame::Body::ReactionsSet(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(
                    required_string(event.chat_id, "chat_id")?,
                    event.thread_id,
                ),
                chat_name: None,
            },
            payload: EventKind::ReactionSet {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
                reactions: event
                    .reactions
                    .into_iter()
                    .map(|reaction| {
                        Ok(ReactorReaction {
                            reactor: required_string(reaction.sender, "sender")?,
                            reactor_name: reaction.sender_name,
                            emoji: required_string(reaction.emoji, "emoji")?,
                        })
                    })
                    .collect::<Result<_, WireError>>()?,
            },
        })),
        Some(pb::client_frame::Body::ReactionSummary(event)) => Ok(ConnectorInput::event(Event {
            source: SourceAddress {
                connector_id: connector_id.clone(),
                address: ChatAddress::new(required_string(event.chat_id, "chat_id")?, None),
                chat_name: None,
            },
            payload: EventKind::ReactionSummary {
                native_id: required_string(event.platform_message_id, "platform_message_id")?,
                counts: event
                    .counts
                    .into_iter()
                    .map(|count| ReactionCount {
                        emoji: count.emoji,
                        count: count.count,
                    })
                    .collect(),
                // The core is clock-free: the summary carries when it arrived.
                received_at_ms: now_ms(),
            },
        })),
        Some(pb::client_frame::Body::Receipt(event)) => {
            let kind = match pb::ReceiptKind::try_from(event.kind)
                .map_err(|_| WireError("invalid receipt kind".into()))?
            {
                pb::ReceiptKind::Delivered => ReceiptKind::Delivered,
                pb::ReceiptKind::Read => ReceiptKind::Read,
                pb::ReceiptKind::Unspecified => {
                    return Err(WireError("receipt kind required".into()));
                }
            };
            Ok(ConnectorInput::event(Event {
                source: SourceAddress {
                    connector_id: connector_id.clone(),
                    address: ChatAddress::new(
                        required_string(event.chat_id, "chat_id")?,
                        event.thread_id,
                    ),
                    chat_name: None,
                },
                payload: EventKind::Receipt {
                    native_id: required_string(event.platform_message_id, "platform_message_id")?,
                    observer: required_string(event.observer, "observer")?,
                    from_me: event.from_me,
                    kind,
                },
            }))
        }
        Some(pb::client_frame::Body::Call(event)) => {
            Ok(ConnectorInput::Work(Box::new(InboundWork::Call {
                connector_id: connector_id.clone(),
                call: CallReport {
                    call_id: required_string(event.call_id, "call_id")?,
                    caller_id: required_string(event.caller_id, "caller_id")?,
                    caller_name: event.caller_name.filter(|name| !name.is_empty()),
                    caller_phone: event.caller_phone.filter(|phone| !phone.is_empty()),
                    group_chat_id: event.group_chat_id.filter(|group| !group.is_empty()),
                    video: event.video,
                    phase: call_phase_from_proto(event.phase)?,
                    timestamp_ms: event.timestamp_ms,
                },
            })))
        }
        None => Err(WireError("client frame body required".into())),
    }
}

fn output_to_proto(output: ConnectorOutput) -> pb::ServerFrame {
    let body = match output {
        ConnectorOutput::Dispatch(dispatch) => {
            let dispatch_id = dispatch.id.to_string();
            let target = dispatch.to;
            let rendering = dispatch.rendering.map(rendering_to_proto);
            let presence = dispatch.presence.map(presence_to_proto);
            match dispatch.action {
                Action::Send {
                    message,
                    reply: reply_context,
                    disappearing,
                } => {
                    let container = target.address.chat_id.clone();
                    let reply_to_native_id = reply_context
                        .as_ref()
                        .map(|context| context.native_id.clone());
                    pb::server_frame::Body::MessageCreate(Box::new(pb::MessageCreateDispatch {
                        sticker_pack: message
                            .sticker_pack
                            .map(|pack| sticker_pack_to_proto(*pack)),
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id,
                        // A thread is always created inside the target chat.
                        provision_thread: target.create_thread.map(|title| pb::ProvisionThread {
                            container,
                            title,
                            icon: target.create_thread_icon,
                        }),
                        sender: message.author_id,
                        participant: message.participant,
                        text: message.text,
                        attachments: message
                            .attachments
                            .into_iter()
                            .map(attachment_to_proto)
                            .collect(),
                        reply_to_platform_message_id: reply_to_native_id,
                        timestamp_ms: message.timestamp_ms,
                        reply_context: reply_context.map(reply_context_to_proto),
                        sender_name: message.author_name,
                        disappearing: disappearing.map(timer_to_proto),
                        system_note: false,
                        by_owner: message.by_owner,
                        post: false,
                        rendering,
                        presence,
                        spans: spans_to_proto(message.spans),
                    }))
                }
                // A note is a plain create with no author, reply or timer; the
                // connector renders it without a sender label.
                // A post is a plain create flagged `post`: no quote, no timer
                // (a story keeps its own 24 hours).
                Action::Post { message } => {
                    pb::server_frame::Body::MessageCreate(Box::new(pb::MessageCreateDispatch {
                        sticker_pack: message
                            .sticker_pack
                            .map(|pack| sticker_pack_to_proto(*pack)),
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id,
                        provision_thread: None,
                        sender: message.author_id,
                        participant: message.participant,
                        text: message.text,
                        attachments: message
                            .attachments
                            .into_iter()
                            .map(attachment_to_proto)
                            .collect(),
                        reply_to_platform_message_id: None,
                        timestamp_ms: message.timestamp_ms,
                        reply_context: None,
                        sender_name: message.author_name,
                        disappearing: None,
                        system_note: false,
                        by_owner: message.by_owner,
                        post: true,
                        rendering,
                        presence: None,
                        spans: spans_to_proto(message.spans),
                    }))
                }
                Action::OpenPanel { actor } => {
                    pb::server_frame::Body::OpenPanel(pb::OpenPanelDispatch {
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id,
                        actor,
                    })
                }
                Action::Note { text, attachments } => {
                    let container = target.address.chat_id.clone();
                    pb::server_frame::Body::MessageCreate(Box::new(pb::MessageCreateDispatch {
                        sticker_pack: None,
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id,
                        provision_thread: target.create_thread.map(|title| pb::ProvisionThread {
                            container,
                            title,
                            icon: target.create_thread_icon,
                        }),
                        sender: String::new(),
                        participant: None,
                        text: Some(text),
                        attachments: attachments.into_iter().map(attachment_to_proto).collect(),
                        reply_to_platform_message_id: None,
                        timestamp_ms: 0,
                        reply_context: None,
                        sender_name: None,
                        disappearing: None,
                        system_note: true,
                        by_owner: false,
                        post: false,
                        rendering: None,
                        presence: None,
                        spans: Vec::new(),
                    }))
                }
                Action::Edit { message, native_id } => {
                    pb::server_frame::Body::MessageEdit(pb::MessageEditDispatch {
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id,
                        target_platform_message_id: native_id,
                        text: message.text,
                        sender_name: message.author_name,
                        participant: message.participant,
                        rendering,
                        spans: spans_to_proto(message.spans),
                        by_owner: message.by_owner,
                    })
                }
                Action::Delete {
                    native_id, parts, ..
                } => pb::server_frame::Body::MessageDelete(pb::MessageDeleteDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    target_platform_message_id: native_id,
                    rendering,
                    target_part_message_ids: parts,
                }),
                Action::SetChatState {
                    pinned,
                    mute,
                    archived,
                } => pb::server_frame::Body::ChatState(pb::ChatStateDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    pinned,
                    mute: mute.map(|mute| pb::MuteState {
                        muted_until: mute.muted_until,
                    }),
                    archived,
                }),
                Action::MarkRead => pb::server_frame::Body::MarkRead(pb::MarkReadDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                }),
                Action::Typing { activity } => pb::server_frame::Body::Typing(pb::TypingSignal {
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    activity: activity_to_proto(activity) as i32,
                }),
                Action::RenameThread { title, icon } => {
                    pb::server_frame::Body::MessageRetitle(pb::MessageRetitleDispatch {
                        dispatch_id,
                        target_chat_id: target.address.chat_id,
                        target_thread_id: target.address.thread_id.unwrap_or_default(),
                        title,
                        icon,
                    })
                }
                Action::React {
                    native_id,
                    reactor,
                    reactor_name,
                    emoji,
                    by_owner,
                    target_author,
                    ..
                } => pb::server_frame::Body::Reaction(pb::ReactionDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    target_platform_message_id: native_id,
                    reactor,
                    reactor_name,
                    emoji: emoji.unwrap_or_default(),
                    by_owner,
                    target_sender: target_author.author_id,
                    target_participant: target_author.participant,
                    target_authored_by_bridge: target_author.authored_by_bridge,
                }),
                Action::Refuse {
                    native_id,
                    reason,
                    note_ttl_secs,
                    ..
                } => pb::server_frame::Body::Refused(pb::MessageRefusedDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    target_platform_message_id: native_id,
                    reason,
                    note_ttl_secs,
                }),
                Action::Receipt {
                    native_id,
                    kind: ReceiptKind::Delivered,
                    ..
                } => pb::server_frame::Body::DeliveryAck(pb::DeliveryAckDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    target_platform_message_id: native_id,
                }),
                Action::Receipt {
                    native_id,
                    kind: ReceiptKind::Read,
                    ..
                } => pb::server_frame::Body::SeenReceipt(pb::SeenReceiptDispatch {
                    dispatch_id,
                    target_chat_id: target.address.chat_id,
                    target_thread_id: target.address.thread_id,
                    target_platform_message_id: native_id,
                }),
            }
        }
        ConnectorOutput::Rejected { reason } => {
            pb::server_frame::Body::Rejected(pb::Rejected { reason })
        }
    };
    pb::ServerFrame { body: Some(body) }
}

fn reply_context_to_proto(context: ReplyContext) -> pb::ReplyContext {
    pb::ReplyContext {
        logical_message_id: context.message_id.to_string(),
        platform_message_id: context.native_id,
        sender: context.author_id,
        participant: context.participant,
        text: context.text,
        attachments: context
            .attachments
            .into_iter()
            .map(attachment_to_proto)
            .collect(),
        authored_by_bridge: context.authored_by_bridge,
        chat_id: context.chat_id,
    }
}

fn chat_update_from_proto(update: pb::ChatUpdate) -> Result<ChatUpdate, WireError> {
    Ok(ChatUpdate {
        chat_id: required_string(update.chat_id, "chat_id")?,
        disappearing: update.disappearing.map(timer_from_proto),
        name: update.name.map(chat_name_from_proto).transpose()?,
        description: update.description,
        avatar: update
            .avatar
            .map(|avatar| {
                Ok::<_, WireError>(ReportedAvatar {
                    id: avatar.id,
                    media_id: avatar
                        .media_id
                        .map(|id| parse_uuid(&id, "avatar media_id").map(MediaId))
                        .transpose()?,
                })
            })
            .transpose()?,
        participant_count: update.participant_count,
        participant_changes: update
            .participant_changes
            .into_iter()
            .map(participant_change_from_proto)
            .collect::<Result<_, _>>()?,
        thread_id: update.thread_id.filter(|thread| !thread.is_empty()),
        pinned: update.pinned,
        mute: update.mute.map(|mute| MuteState {
            muted_until: mute.muted_until,
        }),
        archived: update.archived,
        posting: update.posting.map(|posting| ChatPosting {
            messages: posting.messages,
            reactions: posting.reactions,
            private_replies: posting.private_replies,
            posts: posting.posts,
            audience: posting.audience,
            post_edits: posting.post_edits,
            summaries: posting.summaries,
        }),
        community: update.community.map(|community| ChatCommunity {
            chat_id: community.chat_id,
            title: community.title,
        }),
        about: update.about,
        number_change: update.number_change.map(|change| NumberChange {
            old_number: change.old_number,
            new_number: change.new_number,
        }),
    })
}

fn participant_change_from_proto(
    change: pb::ParticipantChange,
) -> Result<ParticipantChange, WireError> {
    use pb::participant_change::Kind;
    let kind = match Kind::try_from(change.kind)
        .map_err(|_| WireError("invalid participant change kind".into()))?
    {
        Kind::Joined => ParticipantChangeKind::Joined,
        Kind::Left => ParticipantChangeKind::Left,
        Kind::Promoted => ParticipantChangeKind::Promoted,
        Kind::Demoted => ParticipantChangeKind::Demoted,
        Kind::Unspecified => return Err(WireError("participant change kind required".into())),
    };
    Ok(ParticipantChange {
        kind,
        participant: required_string(change.participant, "participant")?,
        name: change.name,
        actor: change.actor,
        actor_name: change.actor_name,
    })
}

fn timer_from_proto(timer: pb::DisappearingTimer) -> DisappearingTimer {
    DisappearingTimer {
        seconds: timer.seconds,
        setting_timestamp: timer.setting_timestamp,
    }
}

/// A send's presence hint (plan 087 phase 4), as the connector reads it.
fn presence_to_proto(presence: PresenceHint) -> pb::PresenceHint {
    pb::PresenceHint {
        typing_ms: presence.typing_ms,
        recording: presence.recording,
        active_ms: presence.active_ms,
        watch_ms: presence.watch_ms,
    }
}

/// What someone in a chat is doing (plan 087 phase 4c), from the wire.
fn call_phase_from_proto(phase: i32) -> Result<CallPhase, WireError> {
    match pb::CallPhase::try_from(phase) {
        Ok(pb::CallPhase::Ringing) => Ok(CallPhase::Ringing),
        Ok(pb::CallPhase::Ended) => Ok(CallPhase::Ended),
        Ok(pb::CallPhase::Missed) => Ok(CallPhase::Missed),
        Ok(pb::CallPhase::AnsweredElsewhere) => Ok(CallPhase::AnsweredElsewhere),
        Ok(pb::CallPhase::DeclinedElsewhere) => Ok(CallPhase::DeclinedElsewhere),
        Ok(pb::CallPhase::Unspecified) | Err(_) => {
            Err(WireError(format!("unknown call phase {phase}")))
        }
    }
}

fn activity_from_proto(activity: i32) -> Result<ChatActivity, WireError> {
    match pb::ChatActivity::try_from(activity) {
        Ok(pb::ChatActivity::Typing) => Ok(ChatActivity::Typing),
        Ok(pb::ChatActivity::Recording) => Ok(ChatActivity::Recording),
        Ok(pb::ChatActivity::Stopped) => Ok(ChatActivity::Stopped),
        Ok(pb::ChatActivity::Unspecified) | Err(_) => {
            Err(WireError(format!("unknown chat activity {activity}")))
        }
    }
}

fn activity_to_proto(activity: ChatActivity) -> pb::ChatActivity {
    match activity {
        ChatActivity::Typing => pb::ChatActivity::Typing,
        ChatActivity::Recording => pb::ChatActivity::Recording,
        ChatActivity::Stopped => pb::ChatActivity::Stopped,
    }
}

/// A dispatch's rendering hint (plan 087), as the connector reads it.
fn rendering_to_proto(rendering: Rendering) -> pb::Rendering {
    let kind = |kind: MediaKind| match kind {
        MediaKind::Image => pb::MediaKind::Image,
        MediaKind::Video => pb::MediaKind::Video,
        MediaKind::Gif => pb::MediaKind::Gif,
        MediaKind::Audio => pb::MediaKind::Audio,
    };
    pb::Rendering {
        files: rendering.files.map(|kinds| pb::MediaKinds {
            kinds: kinds.into_iter().map(|k| kind(k).into()).collect(),
        }),
        max_message_length: rendering.max_message_length,
        edit_mode: rendering.edit_mode.map(|mode| {
            match mode {
                EditMode::InPlace => pb::EditMode::InPlace,
                EditMode::Repost => pb::EditMode::Repost,
            }
            .into()
        }),
        delete_mode: rendering.delete_mode.map(|mode| {
            match mode {
                DeleteMode::Revoke => pb::DeleteMode::Revoke,
                DeleteMode::Tombstone => pb::DeleteMode::Tombstone,
            }
            .into()
        }),
        read_button: rendering.read_button,
    }
}

fn timer_to_proto(timer: DisappearingTimer) -> pb::DisappearingTimer {
    pb::DisappearingTimer {
        seconds: timer.seconds,
        setting_timestamp: timer.setting_timestamp,
    }
}

/// A connector's links and mentions (plan 089). A span with no target is
/// dropped: it says nothing a target could show. The core checks the rest
/// against the text (`sound_spans`).
/// A sticker pack as the wire carries it (plan 090).
fn sticker_pack_from_proto(pack: pb::StickerPack) -> Box<StickerPack> {
    Box::new(StickerPack {
        pack_id: pack.pack_id,
        title: pack.title,
        url: pack.url.filter(|url| !url.is_empty()),
    })
}

fn sticker_pack_to_proto(pack: StickerPack) -> Box<pb::StickerPack> {
    Box::new(pb::StickerPack {
        pack_id: pack.pack_id,
        title: pack.title,
        url: pack.url,
    })
}

fn spans_from_proto(spans: Vec<pb::TextSpan>) -> Vec<TextSpan> {
    spans
        .into_iter()
        .filter_map(|span| {
            let target = match span.target? {
                pb::text_span::Target::Link(link) => SpanTarget::Link {
                    url: link.url,
                    label: link.label.filter(|label| !label.is_empty()),
                },
                pb::text_span::Target::Mention(mention) => SpanTarget::Mention {
                    user_chat_id: mention.user_chat_id,
                    phone: mention.phone.filter(|phone| !phone.is_empty()),
                    // Only the core sets the thread.
                    thread_id: None,
                },
            };
            Some(TextSpan {
                start: span.start,
                length: span.length,
                target,
            })
        })
        .collect()
}

fn spans_to_proto(spans: Vec<TextSpan>) -> Vec<pb::TextSpan> {
    spans
        .into_iter()
        .map(|span| pb::TextSpan {
            start: span.start,
            length: span.length,
            target: Some(match span.target {
                SpanTarget::Link { url, label } => {
                    pb::text_span::Target::Link(pb::SpanLink { url, label })
                }
                SpanTarget::Mention {
                    user_chat_id,
                    phone,
                    thread_id,
                } => pb::text_span::Target::Mention(pb::SpanMention {
                    user_chat_id,
                    phone,
                    thread_id,
                }),
            }),
        })
        .collect()
}

fn attachment_from_proto(attachment: pb::Attachment) -> Result<Attachment, WireError> {
    let kind = match pb::attachment::Kind::try_from(attachment.kind)
        .map_err(|_| WireError("invalid attachment kind".into()))?
    {
        pb::attachment::Kind::Image => AttachmentKind::Image,
        pb::attachment::Kind::Video => AttachmentKind::Video,
        pb::attachment::Kind::Audio => AttachmentKind::Audio,
        pb::attachment::Kind::File => AttachmentKind::File,
        pb::attachment::Kind::Sticker => AttachmentKind::Sticker,
        pb::attachment::Kind::Unspecified => {
            return Err(WireError("attachment kind required".into()));
        }
    };
    Ok(Attachment {
        media_id: MediaId(parse_uuid(&attachment.media_id, "attachment.media_id")?),
        kind,
        file_name: attachment.file_name,
        mime_type: attachment.mime_type,
        size_bytes: attachment.size_bytes,
        animated: attachment.animated,
        emojis: attachment.emojis,
    })
}

pub(crate) fn attachment_to_proto(attachment: Attachment) -> pb::Attachment {
    let kind = match attachment.kind {
        AttachmentKind::Image => pb::attachment::Kind::Image,
        AttachmentKind::Video => pb::attachment::Kind::Video,
        AttachmentKind::Audio => pb::attachment::Kind::Audio,
        AttachmentKind::File => pb::attachment::Kind::File,
        AttachmentKind::Sticker => pb::attachment::Kind::Sticker,
    };
    pb::Attachment {
        emojis: attachment.emojis,
        media_id: attachment.media_id.to_string(),
        kind: kind.into(),
        file_name: attachment.file_name,
        mime_type: attachment.mime_type,
        size_bytes: attachment.size_bytes,
        animated: attachment.animated,
    }
}

fn platform_from_proto(value: i32) -> Result<Platform, WireError> {
    match pb::Platform::try_from(value).map_err(|_| WireError("invalid platform".into()))? {
        pb::Platform::Whatsapp => Ok(Platform::WhatsApp),
        pb::Platform::Telegram => Ok(Platform::Telegram),
        pb::Platform::Discord => Ok(Platform::Discord),
        pb::Platform::Signal => Ok(Platform::Signal),
        pb::Platform::Slack => Ok(Platform::Slack),
        pb::Platform::Matrix => Ok(Platform::Matrix),
        pb::Platform::Instagram => Ok(Platform::Instagram),
        pb::Platform::X => Ok(Platform::X),
        pb::Platform::Unspecified => Err(WireError("platform required".into())),
    }
}

fn parse_uuid(value: &str, name: &str) -> Result<Uuid, WireError> {
    Uuid::parse_str(value).map_err(|_| WireError(format!("{name} must be valid UUID")))
}

fn listed_chat_from_proto(chat: pb::ListedChat) -> Result<ListedChat, WireError> {
    Ok(ListedChat {
        chat_id: required_string(chat.chat_id, "chat_id")?,
        name: chat_name_from_proto(
            chat.name
                .ok_or_else(|| WireError("listed chat name required".into()))?,
        )?,
    })
}

/// A chat's name as parts (plan 099). Its kind is required: it picks the
/// template.
fn chat_name_from_proto(name: pb::ChatName) -> Result<ChatName, WireError> {
    let kind = match pb::ChatKind::try_from(name.kind) {
        Ok(pb::ChatKind::Direct) => ChatKind::Direct,
        Ok(pb::ChatKind::Group) => ChatKind::Group,
        Ok(pb::ChatKind::Channel) => ChatKind::Channel,
        Ok(pb::ChatKind::Community) => ChatKind::Community,
        Ok(pb::ChatKind::Status) => ChatKind::Status,
        Ok(pb::ChatKind::Unspecified) | Err(_) => {
            return Err(WireError(format!("chat name kind {} unknown", name.kind)));
        }
    };
    Ok(ChatName {
        kind,
        title: name.title,
        saved: name.saved,
        push: name.push,
        business: name.business,
        number: name.number,
        username: name.username,
        community: name.community,
    })
}

fn required_string(value: String, name: &str) -> Result<String, WireError> {
    if value.is_empty() {
        Err(WireError(format!("{name} required")))
    } else {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_model::{ConversationId, Dispatch, EndpointId, Message, MessageId, Target};

    fn dispatch(action: Action, create_thread: Option<String>) -> Dispatch {
        Dispatch::new(
            Target {
                endpoint_id: EndpointId::new(),
                connector_id: ConnectorId("telegram".into()),
                address: ChatAddress::new("tg-chat", None),
                create_thread_icon: create_thread.as_ref().map(|_| "👥".to_owned()),
                create_thread,
            },
            ConversationId::new(),
            action,
            None,
        )
    }

    fn body(dispatch: Dispatch) -> pb::server_frame::Body {
        output_to_proto(ConnectorOutput::Dispatch(Box::new(dispatch)))
            .body
            .unwrap()
    }

    fn receipt(kind: ReceiptKind) -> Action {
        Action::Receipt {
            message_id: MessageId::new(),
            native_id: "wa-1".into(),
            kind,
        }
    }

    /// Plan 087: a dispatch's rendering hint reaches the connector; one
    /// without a hint carries none.
    #[test]
    fn a_rendering_hint_crosses_the_wire() {
        let mut delete = dispatch(
            Action::Delete {
                message_id: MessageId::new(),
                native_id: "tg-1".into(),
                parts: Vec::new(),
            },
            None,
        );
        delete.rendering = Some(Rendering {
            files: Some(vec![MediaKind::Image, MediaKind::Gif]),
            max_message_length: Some(0),
            delete_mode: Some(DeleteMode::Tombstone),
            ..Rendering::default()
        });
        let pb::server_frame::Body::MessageDelete(frame) = body(delete) else {
            panic!("a delete is a MessageDelete frame");
        };
        assert_eq!(
            frame.rendering,
            Some(pb::Rendering {
                files: Some(pb::MediaKinds {
                    kinds: vec![pb::MediaKind::Image.into(), pb::MediaKind::Gif.into()],
                }),
                max_message_length: Some(0),
                edit_mode: None,
                delete_mode: Some(pb::DeleteMode::Tombstone.into()),
                read_button: false,
            })
        );
        let pb::server_frame::Body::MessageDelete(plain) = body(dispatch(
            Action::Delete {
                message_id: MessageId::new(),
                native_id: "tg-2".into(),
                parts: Vec::new(),
            },
            None,
        )) else {
            panic!("a delete is a MessageDelete frame");
        };
        assert_eq!(plain.rendering, None);
    }

    /// The model folds delivery acks and seen receipts into one action; the
    /// wire keeps a frame for each, chosen by the receipt kind.
    #[test]
    fn receipts_map_to_their_own_frames() {
        let pb::server_frame::Body::DeliveryAck(ack) =
            body(dispatch(receipt(ReceiptKind::Delivered), None))
        else {
            panic!("a delivered receipt is a DeliveryAck frame");
        };
        assert_eq!(ack.target_platform_message_id, "wa-1");
        assert!(matches!(
            body(dispatch(receipt(ReceiptKind::Read), None)),
            pb::server_frame::Body::SeenReceipt(_)
        ));
    }

    /// A thread to create travels as a title in the model; the wire frame names
    /// its container too, which is always the target chat.
    #[test]
    fn a_thread_to_create_is_provisioned_inside_the_target_chat() {
        let message = Message {
            sticker_pack: None,
            spans: Default::default(),
            id: MessageId::new(),
            conversation_id: ConversationId::new(),
            author_id: "priya".into(),
            participant: None,
            author_name: None,
            text: Some("hi".into()),
            attachments: Vec::new(),
            reply_to: None,
            timestamp_ms: 0,
            deleted: false,
            call: None,
            by_owner: false,
        };
        let send = Action::Send {
            message,
            reply: None,
            disappearing: None,
        };
        let pb::server_frame::Body::MessageCreate(create) =
            body(dispatch(send, Some("Priya".into())))
        else {
            panic!("a send is a MessageCreate frame");
        };
        assert_eq!(create.target_chat_id, "tg-chat");
        assert_eq!(
            create.provision_thread,
            Some(pb::ProvisionThread {
                container: "tg-chat".into(),
                title: "Priya".into(),
                icon: Some("👥".into()),
            })
        );
    }

    /// Plan 098: whether the owner wrote a message reaches its create and its
    /// edit, the parts of a copy come in on its acknowledgement and go out on
    /// its delete.
    #[test]
    fn who_wrote_it_and_a_copys_parts_cross_the_wire() {
        let message = Message {
            sticker_pack: None,
            spans: Default::default(),
            id: MessageId::new(),
            conversation_id: ConversationId::new(),
            author_id: "telegram:user:1".into(),
            participant: Some("telegram:user:1".into()),
            author_name: Some("Owner".into()),
            text: Some("hi".into()),
            attachments: Vec::new(),
            reply_to: None,
            timestamp_ms: 0,
            deleted: false,
            call: None,
            by_owner: true,
        };
        let send = Action::Send {
            message: message.clone(),
            reply: None,
            disappearing: None,
        };
        let pb::server_frame::Body::MessageCreate(create) = body(dispatch(send, None)) else {
            panic!("a send is a MessageCreate frame");
        };
        assert!(create.by_owner);
        let edit = Action::Edit {
            message,
            native_id: "wa-1".into(),
        };
        let pb::server_frame::Body::MessageEdit(edit) = body(dispatch(edit, None)) else {
            panic!("an edit is a MessageEdit frame");
        };
        assert!(edit.by_owner);
        let delete = Action::Delete {
            message_id: MessageId::new(),
            native_id: "wa-sticker".into(),
            parts: vec!["wa-label".into()],
        };
        let pb::server_frame::Body::MessageDelete(delete) = body(dispatch(delete, None)) else {
            panic!("a delete is a MessageDelete frame");
        };
        assert_eq!(delete.target_part_message_ids, ["wa-label"]);

        let dispatch_id = wuphf_model::DispatchId::new();
        let ack = pb::ClientFrame {
            body: Some(pb::client_frame::Body::Acknowledgement(
                pb::Acknowledgement {
                    dispatch_id: dispatch_id.to_string(),
                    platform_message_id: "wa-sticker".into(),
                    thread_id: None,
                    unchanged: false,
                    part_message_ids: vec!["wa-label".into()],
                },
            )),
        };
        let Ok(ConnectorInput::Acknowledgement(ack)) = input_from_proto(ack, &whatsapp()) else {
            panic!("an acknowledgement is an acknowledgement");
        };
        assert_eq!(ack.parts, ["wa-label"]);
    }

    /// Plan 099: a rename carries the topic's icon; one stored before plan
    /// 099 carries none, so the connector leaves the icon alone.
    #[test]
    fn a_rename_carries_its_icon() {
        let rename = |icon: Option<&str>| Action::RenameThread {
            title: "👥 Family".into(),
            icon: icon.map(str::to_owned),
        };
        for (icon, wire) in [(Some("👥"), Some("👥")), (Some(""), Some("")), (None, None)] {
            let pb::server_frame::Body::MessageRetitle(retitle) =
                body(dispatch(rename(icon), None))
            else {
                panic!("a rename is a MessageRetitle frame");
            };
            assert_eq!(retitle.title, "👥 Family");
            assert_eq!(retitle.icon.as_deref(), wire);
        }
    }

    /// Plan 099: a `DescribeChats` answer reaches the core in connector
    /// order, as inbound work; an entry without a name is left out.
    #[test]
    fn chat_names_cross_the_wire() {
        let named = pb::ChatNameEntry {
            chat_id: "1@s.whatsapp.net".into(),
            name: Some(pb::ChatName {
                kind: pb::ChatKind::Direct as i32,
                push: "Al".into(),
                number: "1555".into(),
                ..pb::ChatName::default()
            }),
        };
        let unnamed = pb::ChatNameEntry {
            chat_id: "2@g.us".into(),
            name: None,
        };
        let names = work(pb::client_frame::Body::ChatNames(pb::ChatNames {
            request_id: "describe-1".into(),
            chats: vec![named, unnamed],
        }));
        assert_eq!(
            names,
            InboundWork::ChatNames {
                connector_id: whatsapp(),
                request_id: "describe-1".into(),
                names: vec![(
                    "1@s.whatsapp.net".into(),
                    ChatName {
                        push: "Al".into(),
                        number: "1555".into(),
                        ..ChatName::new(ChatKind::Direct)
                    },
                )],
            }
        );
        // A name of no kind cannot be templated.
        let kindless = pb::client_frame::Body::ChatNames(pb::ChatNames {
            request_id: "describe-2".into(),
            chats: vec![pb::ChatNameEntry {
                chat_id: "3@g.us".into(),
                name: Some(pb::ChatName::default()),
            }],
        });
        assert!(
            input_from_proto(
                pb::ClientFrame {
                    body: Some(kindless)
                },
                &whatsapp()
            )
            .is_err()
        );
    }

    /// A reaction carries whether it is the owner's and who wrote the reacted
    /// copy, which WhatsApp needs to address it.
    #[test]
    fn an_owners_reaction_carries_the_target_author() {
        let react = Action::React {
            message_id: MessageId::new(),
            native_id: "wa-1".into(),
            reactor: "owner".into(),
            reactor_name: None,
            emoji: Some("❤️".into()),
            by_owner: true,
            target_author: wuphf_model::MessageAuthor {
                author_id: "alice@s.whatsapp.net".into(),
                participant: Some("alice@lid".into()),
                authored_by_bridge: false,
            },
            confirm: None,
        };
        let pb::server_frame::Body::Reaction(reaction) = body(dispatch(react, None)) else {
            panic!("a reaction is a Reaction frame");
        };
        assert!(reaction.by_owner);
        assert_eq!(reaction.target_sender, "alice@s.whatsapp.net");
        assert_eq!(reaction.target_participant.as_deref(), Some("alice@lid"));
        assert!(!reaction.target_authored_by_bridge);
    }

    /// A message's whole reaction set decodes reactor by reactor; a reactor
    /// with no emoji is a wire error, since an absent reactor means none.
    #[test]
    fn a_reaction_set_decodes_each_reactor() {
        let set = |emoji: &str| pb::ReactionsEvent {
            chat_id: "-100".into(),
            thread_id: Some("7".into()),
            platform_message_id: "tg-1".into(),
            reactions: vec![pb::ReactorReaction {
                sender: "42".into(),
                sender_name: Some("Owner".into()),
                emoji: emoji.into(),
            }],
        };
        let frame = |body| pb::ClientFrame { body: Some(body) };
        let input = input_from_proto(
            frame(pb::client_frame::Body::ReactionsSet(set("❤️"))),
            &whatsapp(),
        )
        .unwrap();
        let ConnectorInput::Work(work) = input else {
            panic!("expected an event, got {input:?}");
        };
        let InboundWork::Event(event) = *work else {
            panic!("expected an event");
        };
        assert_eq!(event.source.address.thread_id.as_deref(), Some("7"));
        assert_eq!(
            event.payload,
            EventKind::ReactionSet {
                native_id: "tg-1".into(),
                reactions: vec![ReactorReaction {
                    reactor: "42".into(),
                    reactor_name: Some("Owner".into()),
                    emoji: "❤️".into(),
                }],
            }
        );
        assert!(
            input_from_proto(
                frame(pb::client_frame::Body::ReactionsSet(set(""))),
                &whatsapp()
            )
            .is_err()
        );
    }

    fn whatsapp() -> ConnectorId {
        ConnectorId("whatsapp".into())
    }

    fn work(frame: pb::client_frame::Body) -> InboundWork {
        let input = input_from_proto(pb::ClientFrame { body: Some(frame) }, &whatsapp()).unwrap();
        let ConnectorInput::Work(work) = input else {
            panic!("expected inbound work, got {input:?}");
        };
        *work
    }

    fn send_with(disappearing: Option<DisappearingTimer>) -> pb::MessageCreateDispatch {
        let message = Message {
            sticker_pack: None,
            spans: Default::default(),
            id: MessageId::new(),
            conversation_id: ConversationId::new(),
            author_id: "priya".into(),
            participant: None,
            author_name: None,
            text: Some("hi".into()),
            attachments: Vec::new(),
            reply_to: None,
            timestamp_ms: 0,
            deleted: false,
            call: None,
            by_owner: false,
        };
        let send = Action::Send {
            message,
            reply: None,
            disappearing,
        };
        let pb::server_frame::Body::MessageCreate(create) = body(dispatch(send, None)) else {
            panic!("a send is a MessageCreate frame");
        };
        *create
    }

    #[test]
    fn a_chat_list_page_crosses_the_wire() {
        let chat = |chat_id: &str, kind: pb::ChatKind| pb::ListedChat {
            chat_id: chat_id.into(),
            name: Some(pb::ChatName {
                kind: kind as i32,
                title: "Family".into(),
                ..pb::ChatName::default()
            }),
        };
        let page = work(pb::client_frame::Body::ChatList(pb::ChatListEvent {
            chats: vec![chat("1@g.us", pb::ChatKind::Group)],
            list_id: "l1".into(),
            last: true,
        }));
        assert_eq!(
            page,
            InboundWork::ChatList {
                connector_id: whatsapp(),
                chats: vec![ListedChat {
                    chat_id: "1@g.us".into(),
                    name: ChatName::titled(ChatKind::Group, "Family"),
                }],
                page: Some(ChatListPage {
                    list_id: "l1".into(),
                    last: true,
                }),
            }
        );

        // No list id: chats added since, not a page.
        let added = work(pb::client_frame::Body::ChatList(pb::ChatListEvent {
            chats: vec![chat("2@s.whatsapp.net", pb::ChatKind::Direct)],
            ..Default::default()
        }));
        assert!(matches!(added, InboundWork::ChatList { page: None, .. }));

        // A chat without a kind is a connector bug.
        let frame = pb::ClientFrame {
            body: Some(pb::client_frame::Body::ChatList(pb::ChatListEvent {
                chats: vec![chat("3@g.us", pb::ChatKind::Unspecified)],
                ..Default::default()
            })),
        };
        assert!(input_from_proto(frame, &whatsapp()).is_err());
    }

    /// Plan 094: a call comes in as its own work, empty names dropped, and a
    /// call without a phase is refused.
    #[test]
    fn a_call_frame_becomes_call_work() {
        let frame = |phase: pb::CallPhase| pb::ClientFrame {
            body: Some(pb::client_frame::Body::Call(pb::CallEvent {
                call_id: "c1".into(),
                caller_id: "77@lid".into(),
                caller_name: Some(String::new()),
                caller_phone: Some("1555".into()),
                group_chat_id: None,
                video: true,
                phase: phase as i32,
                timestamp_ms: 5,
            })),
        };
        let Ok(ConnectorInput::Work(work)) =
            input_from_proto(frame(pb::CallPhase::AnsweredElsewhere), &whatsapp())
        else {
            panic!("a call is work");
        };
        let InboundWork::Call { connector_id, call } = *work else {
            panic!("a call is call work");
        };
        assert_eq!(connector_id, whatsapp());
        assert_eq!(
            call,
            CallReport {
                call_id: "c1".into(),
                caller_id: "77@lid".into(),
                caller_name: None,
                caller_phone: Some("1555".into()),
                group_chat_id: None,
                video: true,
                phase: CallPhase::AnsweredElsewhere,
                timestamp_ms: 5,
            }
        );
        assert!(input_from_proto(frame(pb::CallPhase::Unspecified), &whatsapp()).is_err());
    }

    /// Plan 087 phase 4c: a chat's typing comes in as an event and goes out
    /// as a signal without a dispatch id.
    #[test]
    fn typing_crosses_the_wire_both_ways() {
        let frame = pb::ClientFrame {
            body: Some(pb::client_frame::Body::ChatPresence(
                pb::ChatPresenceEvent {
                    chat_id: "1@g.us".into(),
                    thread_id: None,
                    actor: "alice@s.whatsapp.net".into(),
                    activity: pb::ChatActivity::Recording as i32,
                    from_me: false,
                },
            )),
        };
        let Ok(ConnectorInput::Work(work)) = input_from_proto(frame, &whatsapp()) else {
            panic!("a chat presence is an event");
        };
        let InboundWork::Event(event) = *work else {
            panic!("a chat presence is an event");
        };
        assert_eq!(
            event.payload,
            EventKind::ChatPresence {
                actor: "alice@s.whatsapp.net".into(),
                activity: ChatActivity::Recording,
                from_me: false,
            }
        );
        let unknown = pb::ClientFrame {
            body: Some(pb::client_frame::Body::ChatPresence(
                pb::ChatPresenceEvent {
                    chat_id: "1@g.us".into(),
                    actor: "alice@s.whatsapp.net".into(),
                    ..Default::default()
                },
            )),
        };
        assert!(input_from_proto(unknown, &whatsapp()).is_err());

        let mut typing = dispatch(
            Action::Typing {
                activity: ChatActivity::Stopped,
            },
            None,
        );
        typing.to.address.thread_id = Some("777".into());
        let pb::server_frame::Body::Typing(signal) = body(typing) else {
            panic!("typing maps to a signal");
        };
        assert_eq!(signal.target_chat_id, "tg-chat");
        assert_eq!(signal.target_thread_id.as_deref(), Some("777"));
        assert_eq!(signal.activity, pb::ChatActivity::Stopped as i32);
    }

    #[test]
    fn every_chat_update_field_crosses_the_wire() {
        let media = MediaId::new();
        let frame = pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
            updates: vec![pb::ChatUpdate {
                chat_id: "1@g.us".into(),
                name: Some(pb::ChatName {
                    kind: pb::ChatKind::Group as i32,
                    title: "Family".into(),
                    ..pb::ChatName::default()
                }),
                description: Some(String::new()),
                avatar: Some(pb::ChatAvatar {
                    id: "pic-1".into(),
                    media_id: Some(media.to_string()),
                }),
                about: Some("Out hiking".into()),
                number_change: Some(pb::NumberChange {
                    old_number: "15550001".into(),
                    new_number: "15550002".into(),
                }),
                participant_count: Some(12),
                participant_changes: vec![
                    pb::ParticipantChange {
                        kind: pb::participant_change::Kind::Joined as i32,
                        participant: "2@s.whatsapp.net".into(),
                        name: Some("Bob".into()),
                        actor: Some("3@s.whatsapp.net".into()),
                        actor_name: Some("Alice".into()),
                    },
                    pb::ParticipantChange {
                        kind: pb::participant_change::Kind::Demoted as i32,
                        participant: "4@s.whatsapp.net".into(),
                        name: None,
                        actor: None,
                        actor_name: None,
                    },
                ],
                ..Default::default()
            }],
            snapshot: true,
        });
        assert_eq!(
            work(frame),
            InboundWork::ChatUpdate {
                connector_id: whatsapp(),
                snapshot: true,
                updates: vec![ChatUpdate {
                    name: Some(ChatName::titled(ChatKind::Group, "Family")),
                    description: Some(String::new()),
                    avatar: Some(ReportedAvatar {
                        id: "pic-1".into(),
                        media_id: Some(media),
                    }),
                    about: Some("Out hiking".into()),
                    number_change: Some(NumberChange {
                        old_number: "15550001".into(),
                        new_number: "15550002".into(),
                    }),
                    participant_count: Some(12),
                    participant_changes: vec![
                        ParticipantChange {
                            kind: ParticipantChangeKind::Joined,
                            participant: "2@s.whatsapp.net".into(),
                            name: Some("Bob".into()),
                            actor: Some("3@s.whatsapp.net".into()),
                            actor_name: Some("Alice".into()),
                        },
                        ParticipantChange {
                            kind: ParticipantChangeKind::Demoted,
                            participant: "4@s.whatsapp.net".into(),
                            name: None,
                            actor: None,
                            actor_name: None,
                        },
                    ],
                    ..ChatUpdate::new("1@g.us")
                }],
            }
        );
    }

    #[test]
    fn malformed_profile_reports_are_wire_errors() {
        let rejected = |update: pb::ChatUpdate| {
            input_from_proto(
                pb::ClientFrame {
                    body: Some(pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
                        updates: vec![update],
                        snapshot: false,
                    })),
                },
                &whatsapp(),
            )
            .is_err()
        };
        let change = |kind: pb::participant_change::Kind, participant: &str| pb::ChatUpdate {
            chat_id: "1@g.us".into(),
            participant_changes: vec![pb::ParticipantChange {
                kind: kind as i32,
                participant: participant.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(rejected(change(
            pb::participant_change::Kind::Unspecified,
            "2@s.whatsapp.net"
        )));
        assert!(rejected(change(pb::participant_change::Kind::Left, "")));
        assert!(rejected(pb::ChatUpdate {
            chat_id: "1@g.us".into(),
            avatar: Some(pb::ChatAvatar {
                id: "pic-1".into(),
                media_id: Some("not-a-uuid".into()),
            }),
            ..Default::default()
        }));
    }

    #[test]
    fn a_note_is_a_plain_unlabelled_create() {
        let photo = Attachment {
            emojis: Vec::new(),
            media_id: MediaId::new(),
            kind: AttachmentKind::Image,
            file_name: Some("avatar.jpg".into()),
            mime_type: Some("image/jpeg".into()),
            size_bytes: Some(3),
            animated: false,
        };
        let note = Action::Note {
            text: "🖼️ Photo changed".into(),
            attachments: vec![photo],
        };
        let pb::server_frame::Body::MessageCreate(create) =
            body(dispatch(note, Some("[G] Family".into())))
        else {
            panic!("a note is a MessageCreate frame");
        };
        assert!(create.system_note);
        assert_eq!(create.text.as_deref(), Some("🖼️ Photo changed"));
        assert_eq!(create.attachments.len(), 1);
        assert_eq!(create.sender, "");
        assert_eq!(create.participant, None);
        assert_eq!(create.sender_name, None);
        assert_eq!(create.reply_to_platform_message_id, None);
        assert_eq!(create.reply_context, None);
        assert_eq!(create.disappearing, None);
        assert_eq!(
            create.provision_thread,
            Some(pb::ProvisionThread {
                container: "tg-chat".into(),
                title: "[G] Family".into(),
                icon: Some("👥".into()),
            })
        );
        // An ordinary send is never a note.
        assert!(!send_with(None).system_note);
    }

    #[test]
    fn chat_state_reports_cross_the_wire() {
        let frame = pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
            updates: vec![
                pb::ChatUpdate {
                    chat_id: "telegram:channel:1".into(),
                    thread_id: Some("57".into()),
                    pinned: Some(true),
                    mute: Some(pb::MuteState { muted_until: -1 }),
                    archived: Some(false),
                    ..Default::default()
                },
                // An empty thread id is no thread.
                pb::ChatUpdate {
                    chat_id: "1@g.us".into(),
                    thread_id: Some(String::new()),
                    pinned: Some(false),
                    ..Default::default()
                },
            ],
            snapshot: false,
        });
        let InboundWork::ChatUpdate { updates, .. } = work(frame) else {
            panic!("a chat update");
        };
        assert_eq!(
            updates[0],
            ChatUpdate {
                thread_id: Some("57".into()),
                pinned: Some(true),
                mute: Some(MuteState { muted_until: -1 }),
                archived: Some(false),
                ..ChatUpdate::new("telegram:channel:1")
            }
        );
        assert_eq!(updates[1].thread_id, None);
    }

    #[test]
    fn a_chat_state_change_is_a_chat_state_frame() {
        let mut topic = dispatch(
            Action::SetChatState {
                pinned: None,
                mute: Some(MuteState {
                    muted_until: 1_900_000_000,
                }),
                archived: Some(true),
            },
            None,
        );
        topic.to.address = ChatAddress::new("tg-chat", Some("57".into()));
        let pb::server_frame::Body::ChatState(state) = body(topic.clone()) else {
            panic!("a chat-state change is a ChatState frame");
        };
        assert_eq!(
            state,
            pb::ChatStateDispatch {
                dispatch_id: topic.id.to_string(),
                target_chat_id: "tg-chat".into(),
                target_thread_id: Some("57".into()),
                pinned: None,
                mute: Some(pb::MuteState {
                    muted_until: 1_900_000_000
                }),
                archived: Some(true),
            }
        );
    }

    #[test]
    fn chat_update_frames_become_inbound_work() {
        let frame = pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
            updates: vec![
                pb::ChatUpdate {
                    chat_id: "1@g.us".into(),
                    disappearing: Some(pb::DisappearingTimer {
                        seconds: 604_800,
                        setting_timestamp: Some(1_700_000_000),
                    }),
                    ..Default::default()
                },
                pb::ChatUpdate {
                    chat_id: "2@s.whatsapp.net".into(),
                    disappearing: None,
                    ..Default::default()
                },
            ],
            snapshot: false,
        });
        assert_eq!(
            work(frame),
            InboundWork::ChatUpdate {
                connector_id: whatsapp(),
                snapshot: false,
                updates: vec![
                    ChatUpdate {
                        chat_id: "1@g.us".into(),
                        disappearing: Some(DisappearingTimer {
                            seconds: 604_800,
                            setting_timestamp: Some(1_700_000_000),
                        }),
                        ..ChatUpdate::default()
                    },
                    ChatUpdate {
                        chat_id: "2@s.whatsapp.net".into(),
                        disappearing: None,
                        ..ChatUpdate::default()
                    },
                ],
            }
        );

        let empty_chat = pb::client_frame::Body::ChatUpdate(pb::ChatUpdateEvent {
            updates: vec![pb::ChatUpdate {
                chat_id: String::new(),
                disappearing: None,
                ..Default::default()
            }],
            snapshot: false,
        });
        assert!(
            input_from_proto(
                pb::ClientFrame {
                    body: Some(empty_chat)
                },
                &whatsapp()
            )
            .is_err()
        );
    }

    #[test]
    fn a_create_event_carries_its_timer() {
        let frame = pb::client_frame::Body::MessageCreate(Box::new(pb::MessageCreateEvent {
            sticker_pack: None,
            spans: Default::default(),
            chat_id: "1@s.whatsapp.net".into(),
            thread_id: None,
            chat_name: None,
            platform_message_id: "wa-1".into(),
            sender: "1@s.whatsapp.net".into(),
            participant: None,
            text: Some("hi".into()),
            attachments: vec![],
            reply_to_platform_message_id: None,
            timestamp_ms: 1,
            sender_name: None,
            disappearing: Some(pb::DisappearingTimer {
                seconds: 86_400,
                setting_timestamp: None,
            }),
            sender_account: None,
            reply_to_chat_id: None,
        }));
        let InboundWork::Event(event) = work(frame) else {
            panic!("a create is an event");
        };
        let EventKind::NewMessage(message) = event.payload else {
            panic!("a create is a new message");
        };
        assert_eq!(
            message.disappearing,
            Some(DisappearingTimer {
                seconds: 86_400,
                setting_timestamp: None,
            })
        );
    }

    #[test]
    fn a_send_carries_the_target_timer_to_the_wire() {
        let timer = DisappearingTimer {
            seconds: 604_800,
            setting_timestamp: Some(1_700_000_000),
        };
        assert_eq!(
            send_with(Some(timer)).disappearing,
            Some(pb::DisappearingTimer {
                seconds: 604_800,
                setting_timestamp: Some(1_700_000_000),
            })
        );
        assert_eq!(send_with(None).disappearing, None);
    }

    #[test]
    fn the_timer_notice_kind_maps_to_its_own_kind() {
        let frame = pb::client_frame::Body::OwnerNotice(pb::OwnerNotice {
            kind: pb::NoticeKind::DisappearingTimerUnknown.into(),
            detail: "chat 1@s.whatsapp.net".into(),
            media_ids: vec![],
        });
        assert_eq!(
            work(frame),
            InboundWork::Notice {
                connector_id: whatsapp(),
                kind: NoticeKind::DisappearingTimerUnknown,
                detail: "chat 1@s.whatsapp.net".into(),
                media_ids: vec![],
            }
        );
    }

    #[test]
    fn the_media_notice_kind_maps_to_its_own_kind() {
        let frame = pb::client_frame::Body::OwnerNotice(pb::OwnerNotice {
            kind: pb::NoticeKind::MediaUnavailable.into(),
            detail: "image from Alice".into(),
            media_ids: vec![],
        });
        assert_eq!(
            work(frame),
            InboundWork::Notice {
                connector_id: whatsapp(),
                kind: NoticeKind::MediaUnavailable,
                detail: "image from Alice".into(),
                media_ids: vec![],
            }
        );
    }

    #[test]
    fn the_link_notice_kind_carries_its_media() {
        let qr = Uuid::new_v4();
        let frame = pb::client_frame::Body::OwnerNotice(pb::OwnerNotice {
            kind: pb::NoticeKind::LinkRequired.into(),
            detail: "scan the QR code".into(),
            media_ids: vec![qr.to_string()],
        });
        assert_eq!(
            work(frame),
            InboundWork::Notice {
                connector_id: whatsapp(),
                kind: NoticeKind::LinkRequired,
                detail: "scan the QR code".into(),
                media_ids: vec![MediaId(qr)],
            }
        );
        // A malformed id rejects the frame, as a malformed attachment does.
        let frame = pb::ClientFrame {
            body: Some(pb::client_frame::Body::OwnerNotice(pb::OwnerNotice {
                kind: pb::NoticeKind::LinkRequired.into(),
                detail: String::new(),
                media_ids: vec!["not-a-uuid".into()],
            })),
        };
        assert!(input_from_proto(frame, &whatsapp()).is_err());
    }

    #[test]
    fn registration_maps_the_disappearing_capability() {
        let connector = registration_from_proto(pb::Registration {
            connector_id: "whatsapp".into(),
            platform: pb::Platform::Whatsapp.into(),
            capabilities: Some(pb::Capabilities {
                supports_sticker_packs: false,
                supports_threads: false,
                supports_topic_create: false,
                supports_disappearing_timers: true,
                ..pb::Capabilities::default()
            }),
            settings: None,
            commands: Vec::new(),
            tools: Vec::new(),
        })
        .unwrap();
        assert!(connector.capabilities.supports_disappearing_timers);
    }

    #[test]
    fn a_sticker_pack_crosses_the_wire() {
        let pack = sticker_pack_from_proto(pb::StickerPack {
            pack_id: "42".into(),
            title: "Cats".into(),
            url: Some(String::new()),
        });
        assert_eq!(pack.url, None, "an empty link is no link");
        let wire = sticker_pack_to_proto(StickerPack {
            url: Some("https://t.me/addstickers/cats".into()),
            ..*pack
        });
        assert_eq!(wire.pack_id, "42");
        assert_eq!(wire.url.as_deref(), Some("https://t.me/addstickers/cats"));

        // A sticker keeps its emojis both ways.
        let media_id = MediaId::new();
        let attachment = attachment_from_proto(pb::Attachment {
            media_id: media_id.to_string(),
            kind: pb::attachment::Kind::Sticker.into(),
            file_name: None,
            mime_type: Some("image/webp".into()),
            size_bytes: None,
            animated: false,
            emojis: vec!["😺".into(), "🐱".into()],
        })
        .unwrap();
        assert_eq!(attachment.emojis, vec!["😺".to_owned(), "🐱".to_owned()]);
        assert_eq!(attachment_to_proto(attachment).emojis.len(), 2);

        let connector = registration_from_proto(pb::Registration {
            connector_id: "whatsapp".into(),
            platform: pb::Platform::Whatsapp.into(),
            capabilities: Some(pb::Capabilities {
                supports_sticker_packs: true,
                ..Default::default()
            }),
            settings: None,
            commands: Vec::new(),
            tools: Vec::new(),
        })
        .unwrap();
        assert!(connector.capabilities.supports_sticker_packs);
    }
}
