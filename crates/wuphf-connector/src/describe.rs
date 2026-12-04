//! Chat names (plan 099): the core asks for the names of chats as parts
//! (`DescribeChats`) — the chats it mirrors without them, and a chat before a
//! `/resync` — and the connector answers with what the platform knows
//! (`ChatNames`). The core renders the topic names; a connector only looks.

use std::sync::Arc;

use wuphf_proto::connector as pb;

use crate::commands::BoxFuture;

/// What a connector can tell about its chats' names. Answer within the
/// core's timeout (20 s).
pub trait Describer: Send + Sync + 'static {
    /// The name of each of `chat_ids` the connector could look up, in any
    /// order. A chat left out keeps what the core knows.
    fn describe<'a>(&'a self, chat_ids: &'a [String]) -> BoxFuture<'a, Vec<pb::ChatNameEntry>>;
}

/// The answer to `request`: the names, none without a describer.
pub(crate) async fn answer(
    describer: Option<&Arc<dyn Describer>>,
    request: pb::DescribeChats,
) -> pb::ClientFrame {
    let chats = match describer {
        Some(describer) => describer.describe(&request.chat_ids).await,
        None => Vec::new(),
    };
    pb::ClientFrame {
        body: Some(pb::client_frame::Body::ChatNames(pb::ChatNames {
            request_id: request.request_id,
            chats,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;

    impl Describer for Fixed {
        fn describe<'a>(&'a self, chat_ids: &'a [String]) -> BoxFuture<'a, Vec<pb::ChatNameEntry>> {
            Box::pin(async move {
                chat_ids
                    .iter()
                    .filter(|chat| chat.as_str() != "gone@g.us")
                    .map(|chat| pb::ChatNameEntry {
                        chat_id: chat.clone(),
                        name: Some(pb::ChatName {
                            kind: pb::ChatKind::Group as i32,
                            title: "Family".into(),
                            ..pb::ChatName::default()
                        }),
                    })
                    .collect()
            })
        }
    }

    fn request() -> pb::DescribeChats {
        pb::DescribeChats {
            request_id: "describe-1".into(),
            chat_ids: vec!["1@g.us".into(), "gone@g.us".into()],
        }
    }

    #[tokio::test]
    async fn the_answer_names_what_the_describer_found() {
        let describer: Arc<dyn Describer> = Arc::new(Fixed);
        let frame = answer(Some(&describer), request()).await;
        let Some(pb::client_frame::Body::ChatNames(names)) = frame.body else {
            panic!("not a ChatNames frame");
        };
        assert_eq!(names.request_id, "describe-1");
        assert_eq!(names.chats.len(), 1);
        assert_eq!(names.chats[0].chat_id, "1@g.us");
    }

    #[tokio::test]
    async fn without_a_describer_nothing_is_named() {
        let frame = answer(None, request()).await;
        let Some(pb::client_frame::Body::ChatNames(names)) = frame.body else {
            panic!("not a ChatNames frame");
        };
        assert!(names.chats.is_empty());
    }
}
