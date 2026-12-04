//! What this account may do in its chats (plan 083; Go `posting.go`), told to
//! the core so it refuses what WhatsApp would not take, or would take wrongly:
//! a message to status@broadcast is a story to every contact. A snapshot goes
//! out each time the session connects; a group goes again when its
//! admin-only setting or this account's admin role changes.

use std::collections::HashMap;

use tracing::warn;
use whatsapp_rust::client::Client;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::waproto::whatsapp::sync_action_value::StatusPrivacyAction;
use whatsapp_rust::{GroupMetadata, Jid, NewsletterRole, Server};
use wuphf_proto::connector as pb;

use crate::channels::Channel;
use crate::community;
use crate::names::titled;
use crate::normalize::bare_id;
use crate::probe::{membership, own_users};
use crate::status_audience;

/// WhatsApp's story feed. A send to it is posted as a story to every contact
/// the status privacy allows.
pub(crate) fn is_status_broadcast(jid: &Jid) -> bool {
    jid.server == Server::Broadcast && jid.user == "status"
}

/// A broadcast list (not the story feed): its messages belong in the direct
/// chat with each person (plan 085).
pub(crate) fn is_broadcast_list(jid: &Jid) -> bool {
    jid.server == Server::Broadcast && !is_status_broadcast(jid)
}

/// The story feed's posting (Go `statusPosting`): no messages, but posts (a
/// story is posted only on purpose, plan 084) to the audience the phone's
/// status privacy names; reactions (sent to the poster's DM); and a story is
/// quoted only in its poster's chat.
pub(crate) fn status_posting(privacy: Option<&StatusPrivacyAction>) -> pb::ChatPosting {
    pb::ChatPosting {
        messages: false,
        reactions: true,
        private_replies: true,
        posts: true,
        audience: status_audience::label(privacy),
        post_edits: false,
        summaries: false,
    }
}

/// What this account may do in a group: anything, unless the group is
/// admin-only (a community's announcement group is) and the account is not
/// an admin there.
pub(crate) fn group_posting(metadata: &GroupMetadata, own: &[String]) -> pb::ChatPosting {
    let (member, admin) = membership(metadata, own);
    pb::ChatPosting {
        messages: !metadata.is_announcement || (member && admin),
        reactions: true,
        private_replies: false,
        posts: false,
        audience: None,
        post_edits: false,
        summaries: false,
    }
}

/// What this account may do in a channel (plan 085): nothing. A channel post
/// reaches every follower, so it goes only as an explicit post, which this
/// connector does not make yet (Go `newsletterPosting` does); and reactions
/// name a post by a server id the bridge does not keep. The role is kept for
/// when it does.
pub(crate) fn newsletter_posting(_role: Option<&NewsletterRole>) -> pb::ChatPosting {
    pb::ChatPosting {
        messages: false,
        reactions: false,
        private_replies: false,
        posts: false,
        audience: None,
        post_edits: false,
        summaries: false,
    }
}

/// Whether a group notification may change what this account may do there:
/// the admin-only setting, or this account promoted or demoted.
pub(crate) fn affects_posting(action: &GroupNotificationAction, own: &[String]) -> bool {
    match action {
        GroupNotificationAction::Announce | GroupNotificationAction::NotAnnounce => true,
        GroupNotificationAction::Promote { participants, .. }
        | GroupNotificationAction::Demote { participants, .. } => {
            participants.iter().any(|member| {
                std::iter::once(&member.jid)
                    .chain(member.phone_number.as_ref())
                    .any(|jid| own.iter().any(|user| *user == jid.user.as_str()))
            })
        }
        _ => false,
    }
}

/// The posting snapshot: the story feed, every joined group (with its
/// community and title, plan 085), every followed channel. A list that cannot be read is skipped (logged): the core keeps
/// what it knew.
pub(crate) async fn snapshot(client: &Client) -> Vec<pb::ChatUpdate> {
    let mut updates = vec![pb::ChatUpdate {
        chat_id: "status@broadcast".to_owned(),
        posting: Some(status_posting(
            crate::status_privacy::current(client).await.ok().as_ref(),
        )),
        ..Default::default()
    }];
    let own = own_users(client);
    match crate::groups::participating_groups(client).await {
        Ok(groups) => {
            let names = group_names(groups.values());
            updates.extend(groups.values().map(|group| {
                let community = community::parent_of(group).map(|parent| {
                    (
                        parent,
                        names.get(&bare_id(parent)).map_or("", String::as_str),
                    )
                });
                pb::ChatUpdate {
                    chat_id: bare_id(&group.id),
                    name: community::group_name(
                        group.subject.as_deref().unwrap_or_default(),
                        community.map(|(_, name)| name),
                        group.is_parent_group,
                    ),
                    posting: Some(group_posting(group, &own)),
                    community: Some(community::reported(community)),
                    ..Default::default()
                }
            }));
        }
        Err(error) => warn!(
            error = crate::errors::full(&error),
            "could not list WhatsApp groups for their posting rights"
        ),
    }
    match crate::channels::subscribed(client).await {
        Ok(channels) => updates.extend(channels.iter().map(channel_update)),
        Err(error) => warn!(%error, "could not list WhatsApp channels for their posting rights"),
    }
    updates
}

/// A followed channel as the connect snapshot reports it: what this account
/// may do there and its name. A channel's rename sends no event, so the name
/// riding here is what renames a renamed channel's topic, on each connect.
fn channel_update(channel: &Channel) -> pb::ChatUpdate {
    pb::ChatUpdate {
        chat_id: bare_id(&channel.jid),
        name: titled(pb::ChatKind::Channel, &channel.name),
        posting: Some(newsletter_posting(channel.role.as_ref())),
        ..Default::default()
    }
}

/// Each group's subject by its id, for naming the community of its groups.
pub(crate) fn group_names<'a>(
    groups: impl Iterator<Item = &'a GroupMetadata>,
) -> HashMap<String, String> {
    groups
        .map(|group| {
            (
                bare_id(&group.id),
                group.subject.clone().unwrap_or_default(),
            )
        })
        .collect()
}

/// A group's posting, read again after a notification that affects it.
pub(crate) async fn group(client: &Client, group: &Jid) -> Option<pb::ChatUpdate> {
    match crate::groups::group_metadata(client, group).await {
        Ok(metadata) => Some(pb::ChatUpdate {
            chat_id: bare_id(group),
            posting: Some(group_posting(&metadata, &own_users(client))),
            ..Default::default()
        }),
        Err(error) => {
            warn!(%error, %group, "could not read a WhatsApp group's posting rights");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::{GroupParticipant, ParticipantType};

    fn channel(name: &str) -> Channel {
        Channel {
            jid: "3@newsletter".parse().unwrap(),
            name: name.into(),
            role: Some(NewsletterRole::Subscriber),
        }
    }

    #[test]
    fn the_snapshot_names_each_channel() {
        let update = channel_update(&channel("Tech News"));
        assert_eq!(update.chat_id, "3@newsletter");
        assert_eq!(
            update.name.as_ref().map(crate::names::shown).as_deref(),
            Some("[C] Tech News")
        );
        assert!(update.posting.is_some());
        assert_eq!(channel_update(&channel("  ")).name, None);
    }

    fn metadata(announce: bool, me_admin: Option<bool>) -> GroupMetadata {
        let mut metadata = GroupMetadata::new("1@g.us".parse().unwrap());
        metadata.is_announcement = announce;
        if let Some(admin) = me_admin {
            let mut me = GroupParticipant::new("55@lid".parse().unwrap());
            if admin {
                me.participant_type = ParticipantType::Admin;
            }
            metadata.participants.push(me);
        }
        metadata
    }

    #[test]
    fn status_takes_posts_reactions_and_private_replies() {
        let posting = status_posting(None);
        assert!(!posting.messages && posting.posts && posting.reactions && posting.private_replies);
        assert_eq!(posting.audience, None);
        let mut privacy = StatusPrivacyAction::default();
        privacy.mode = Some(
            whatsapp_rust::waproto::whatsapp::sync_action_value::status_privacy_action::StatusDistributionMode::CONTACTS.into(),
        );
        assert_eq!(
            status_posting(Some(&privacy)).audience.as_deref(),
            Some("My contacts")
        );
        assert!(is_status_broadcast(&"status@broadcast".parse().unwrap()));
        assert!(!is_status_broadcast(&"123@broadcast".parse().unwrap()));
    }

    #[test]
    fn a_broadcast_list_is_not_the_story_feed() {
        assert!(is_broadcast_list(&"1700000000@broadcast".parse().unwrap()));
        assert!(!is_broadcast_list(&"status@broadcast".parse().unwrap()));
        assert!(!is_broadcast_list(&"123@g.us".parse().unwrap()));
    }

    #[test]
    fn an_admin_only_group_takes_an_admin() {
        let own = vec!["55".to_owned()];
        assert!(!group_posting(&metadata(true, Some(false)), &own).messages);
        assert!(group_posting(&metadata(true, Some(true)), &own).messages);
        assert!(group_posting(&metadata(false, Some(false)), &own).messages);
    }

    #[test]
    fn a_channel_is_receive_only_here() {
        for role in [
            Some(&NewsletterRole::Owner),
            Some(&NewsletterRole::Subscriber),
            None,
        ] {
            let posting = newsletter_posting(role);
            assert!(!posting.messages && !posting.reactions && !posting.posts);
        }
    }

    #[test]
    fn only_announce_changes_and_own_role_changes_affect_posting() {
        let own = vec!["55".to_owned()];
        assert!(affects_posting(&GroupNotificationAction::Announce, &own));
        assert!(affects_posting(&GroupNotificationAction::NotAnnounce, &own));
        assert!(!affects_posting(&GroupNotificationAction::Unlocked, &own));
    }
}
