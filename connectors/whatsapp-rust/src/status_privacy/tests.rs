use whatsapp_rust::wacore_binary::Node;
use whatsapp_rust::waproto::protobuf::EnumValue;

use super::*;

fn list(kind: &str, default: bool, people: &[&str]) -> Node {
    let mut list = NodeBuilder::new("list").attr("type", kind.to_owned());
    if default {
        list = list.attr("default", "true");
    }
    list.children(people.iter().map(|jid| {
        NodeBuilder::new("user")
            .attr("jid", (*jid).to_owned())
            .build()
    }))
    .build()
}

fn reply(lists: Vec<Node>) -> Node {
    NodeBuilder::new("iq")
        .children([NodeBuilder::new("privacy").children(lists).build()])
        .build()
}

fn read(node: Node) -> Result<StatusPrivacyAction, String> {
    parse(&node.as_node_ref())
}

fn mode_of(privacy: &StatusPrivacyAction) -> Option<StatusDistributionMode> {
    privacy.mode.as_ref().and_then(EnumValue::as_known)
}

#[test]
fn the_query_asks_the_status_namespace_for_its_privacy() {
    let iq = StatusPrivacyQuery.build_iq();
    assert_eq!(iq.namespace, "status");
}

#[test]
fn the_default_list_is_the_audience_in_use() {
    let privacy = read(reply(vec![
        list("whitelist", false, &["1@s.whatsapp.net"]),
        list("blacklist", true, &["2@s.whatsapp.net", "3@lid"]),
    ]))
    .unwrap();
    assert_eq!(mode_of(&privacy), Some(StatusDistributionMode::DENY_LIST));
    assert_eq!(privacy.user_jid, ["2@s.whatsapp.net", "3@lid"]);
}

#[test]
fn each_server_audience_maps_to_the_phones_mode() {
    let contacts = read(reply(vec![list("contacts", true, &[])])).unwrap();
    assert_eq!(mode_of(&contacts), Some(StatusDistributionMode::CONTACTS));
    assert!(contacts.user_jid.is_empty());
    let only = read(reply(vec![list("whitelist", false, &["1@s.whatsapp.net"])])).unwrap();
    assert_eq!(mode_of(&only), Some(StatusDistributionMode::ALLOW_LIST));
    assert_eq!(only.user_jid, ["1@s.whatsapp.net"]);
}

#[test]
fn an_answer_without_a_known_audience_posts_nothing() {
    assert!(read(reply(vec![])).is_err());
    assert!(read(NodeBuilder::new("iq").build()).is_err());
    assert!(read(reply(vec![list("close_friends", true, &[])])).is_err());
}
