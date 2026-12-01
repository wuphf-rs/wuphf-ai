//! A diagnostic for WhatsApp's MEX (GraphQL) queries: sends a query exactly as
//! whatsapp-rust does and describes the raw `<result>` WhatsApp answers with,
//! for when the library cannot parse it ("expected value at line 1 column 1").
//! The library's own receive log names stanzas, never their payload.

use std::convert::Infallible;
use std::fmt::Write as _;

use whatsapp_rust::client::Client;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::wacore::request::InfoQuery;
use whatsapp_rust::wacore_binary::{NodeContent, NodeContentRef, NodeRef};
use whatsapp_rust::{Jid, NodeBuilder, Server};

/// How many payload bytes a description shows.
const SHOWN_BYTES: usize = 160;
/// How many payload bytes a description gives in full, as hex.
const HEX_BYTES: usize = 64 * 1024;

/// One MEX query, sent raw: the persisted query's id and its JSON variables.
pub struct RawMexQuery {
    doc_id: &'static str,
    payload: Vec<u8>,
}

impl RawMexQuery {
    pub fn new(doc_id: &'static str, variables: serde_json::Value) -> Self {
        let payload = serde_json::to_vec(&serde_json::json!({ "variables": variables }))
            .expect("a JSON value serializes");
        Self { doc_id, payload }
    }
}

impl IqSpec for RawMexQuery {
    type Response = String;
    type Error = Infallible;

    fn build_iq(&self) -> InfoQuery<'static> {
        let query = NodeBuilder::new("query")
            .attr("query_id", self.doc_id)
            .bytes(self.payload.clone())
            .build();
        InfoQuery::get(
            "w:mex",
            Jid::new("", Server::Pn),
            Some(NodeContent::Nodes(vec![query])),
        )
    }

    fn parse_response(&self, response: &NodeRef<'_>) -> Result<String, Infallible> {
        Ok(describe(response, 0))
    }
}

/// A node's tag, attributes and content, nested children indented; bytes are
/// shown up to [`SHOWN_BYTES`], printable ASCII as is and the rest escaped.
pub fn describe(node: &NodeRef<'_>, depth: usize) -> String {
    let mut text = format!("{:indent$}<{}", "", node.tag(), indent = depth * 2);
    for (key, value) in node.attrs_iter() {
        let _ = write!(text, " {key}=\"{value}\"");
    }
    match &node.content {
        None => text.push_str("/>"),
        Some(NodeContentRef::String(value)) => {
            let _ = write!(
                text,
                "> string len={}: {}",
                value.len(),
                shown(value.as_bytes())
            );
        }
        Some(NodeContentRef::Bytes(bytes)) => {
            let _ = write!(
                text,
                "> bytes len={}: {} hex={}",
                bytes.len(),
                shown(bytes),
                hex(bytes)
            );
        }
        Some(NodeContentRef::Nodes(children)) => {
            text.push('>');
            for child in children.iter() {
                text.push('\n');
                text.push_str(&describe(child, depth + 1));
            }
        }
    }
    text
}

/// Every byte, for decoding a binary answer offline, up to [`HEX_BYTES`].
fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().min(HEX_BYTES) * 2);
    for byte in bytes.iter().take(HEX_BYTES) {
        let _ = write!(text, "{byte:02x}");
    }
    if bytes.len() > HEX_BYTES {
        text.push('…');
    }
    text
}

fn shown(bytes: &[u8]) -> String {
    let mut text: String = bytes
        .iter()
        .take(SHOWN_BYTES)
        .flat_map(|byte| std::ascii::escape_default(*byte))
        .map(char::from)
        .collect();
    if bytes.len() > SHOWN_BYTES {
        text.push('…');
    }
    text
}

/// Sends the channel-list query whatsapp-rust's `list_subscribed` sends and
/// describes what came back, or why nothing did.
pub async fn subscribed_channels(client: &Client) -> String {
    use whatsapp_rust::wacore::iq::mex_operations::fetch_all_newsletters_metadata as op;
    let query = RawMexQuery::new(
        op::DOC_ID,
        serde_json::json!({ "fetch_status_metadata": false, "fetch_wamo_sub": false }),
    );
    match client.execute(query).await {
        Ok(described) => described,
        Err(error) => format!("no answer: {}", crate::errors::full(&error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_carries_the_doc_id_and_variables() {
        let query = RawMexQuery::new("42", serde_json::json!({ "a": false }));
        assert_eq!(query.payload, br#"{"variables":{"a":false}}"#);
        let iq = query.build_iq();
        assert_eq!(iq.namespace, "w:mex");
    }

    #[test]
    fn bytes_are_escaped_and_cut() {
        assert_eq!(shown(b"{\"a\"\x00"), "{\\\"a\\\"\\x00");
        assert!(shown(&[b'x'; SHOWN_BYTES + 1]).ends_with('…'));
        assert_eq!(hex(b"\x04\x9a\x01"), "049a01");
    }
}
