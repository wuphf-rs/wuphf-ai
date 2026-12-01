//! WhatsApp's MEX (GraphQL) queries, sent raw: whatsapp-rust reads every
//! answer as JSON, but an Android client is answered in Argo
//! (`<result format="argo">`, see [`crate::argo`]). This sends a query the way
//! the library does and hands back the answer in whichever format it came.

use std::convert::Infallible;
use std::fmt;

use whatsapp_rust::client::Client;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::wacore::request::InfoQuery;
use whatsapp_rust::wacore_binary::{NodeContent, NodeContentRef, NodeRef};
use whatsapp_rust::{Jid, NodeBuilder, Server};

/// One persisted query: its id and its JSON variables.
pub struct MexQuery {
    doc_id: &'static str,
    payload: Vec<u8>,
}

impl MexQuery {
    pub fn new(doc_id: &'static str, variables: serde_json::Value) -> Self {
        let payload = serde_json::to_vec(&serde_json::json!({ "variables": variables }))
            .expect("a JSON value serializes");
        Self { doc_id, payload }
    }
}

/// What a query's `<result>` held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MexAnswer {
    /// A GraphQL response as JSON, what a WhatsApp Web client is sent.
    Json(Vec<u8>),
    /// The same in Argo, what an Android client is sent.
    Argo(Vec<u8>),
}

/// Why a query has no answer to read.
#[derive(Debug)]
pub enum MexError {
    /// The request failed or the server refused it.
    Request(String),
    /// The reply has no `<result>` or one with nothing in it.
    NoResult,
    /// The result names a format this connector does not read.
    Format(String),
}

impl fmt::Display for MexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(f, "{error}"),
            Self::NoResult => write!(f, "the reply has no result"),
            Self::Format(format) => write!(f, "the result is in an unknown format {format:?}"),
        }
    }
}

impl std::error::Error for MexError {}

impl IqSpec for MexQuery {
    type Response = Result<MexAnswer, MexError>;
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

    fn parse_response(&self, response: &NodeRef<'_>) -> Result<Self::Response, Infallible> {
        Ok(answer(response))
    }
}

/// The `<result>`'s body, by its `format` (JSON when unnamed).
fn answer(response: &NodeRef<'_>) -> Result<MexAnswer, MexError> {
    let result = response
        .get_optional_child("result")
        .ok_or(MexError::NoResult)?;
    let format = result
        .attrs_iter()
        .find(|(key, _)| key.as_ref() == "format")
        .map(|(_, value)| value.to_string());
    let body = match &result.content {
        Some(NodeContentRef::Bytes(bytes)) => bytes.to_vec(),
        Some(NodeContentRef::String(text)) => text.as_bytes().to_vec(),
        _ => return Err(MexError::NoResult),
    };
    match format.as_deref() {
        None | Some("json") => Ok(MexAnswer::Json(body)),
        Some("argo") => Ok(MexAnswer::Argo(body)),
        Some(other) => Err(MexError::Format(other.to_owned())),
    }
}

/// Sends a query and returns its answer.
pub async fn execute(client: &Client, query: MexQuery) -> Result<MexAnswer, MexError> {
    client
        .execute(query)
        .await
        .map_err(|error| MexError::Request(crate::errors::full(&error)))?
}

/// Bytes as hex, for logging an answer that could not be read.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::wacore_binary::Node;

    #[test]
    fn the_query_carries_the_doc_id_and_variables() {
        let query = MexQuery::new("42", serde_json::json!({ "a": false }));
        assert_eq!(query.payload, br#"{"variables":{"a":false}}"#);
        assert_eq!(query.build_iq().namespace, "w:mex");
    }

    fn reply(format: Option<&str>, body: &[u8]) -> Node {
        let mut result = NodeBuilder::new("result").bytes(body.to_vec());
        if let Some(format) = format {
            result = result.attr("format", format.to_owned());
        }
        NodeBuilder::new("iq").children([result.build()]).build()
    }

    #[test]
    fn the_answer_follows_the_results_format() {
        let read = |node: Node| answer(&node.as_node_ref());
        assert_eq!(
            read(reply(None, b"{}")).unwrap(),
            MexAnswer::Json(b"{}".to_vec())
        );
        assert_eq!(
            read(reply(Some("argo"), b"\x04")).unwrap(),
            MexAnswer::Argo(b"\x04".to_vec())
        );
        assert!(matches!(
            read(reply(Some("xml"), b"<")),
            Err(MexError::Format(_))
        ));
        assert!(matches!(
            read(NodeBuilder::new("iq").build()),
            Err(MexError::NoResult)
        ));
    }

    #[test]
    fn hex_spells_every_byte() {
        assert_eq!(hex(b"\x04\x9a\x01"), "049a01");
    }
}
