//! The channels this account follows, read with WhatsApp Web's
//! `FetchAllNewslettersMetadata` query in whichever format WhatsApp answers:
//! JSON to a Web client, Argo to an Android one (whatsapp-rust's
//! `list_subscribed` reads JSON only, so on Android it always failed and
//! channel topics were never named).

use std::fmt;

use serde_json::Value;
use whatsapp_rust::client::Client;
use whatsapp_rust::wacore::iq::mex_operations::fetch_all_newsletters_metadata as op;
use whatsapp_rust::{Jid, NewsletterRole};

use crate::argo::{self, Ty, Wire, field, nullable, omittable, required};
use crate::mex::{self, MexAnswer, MexError, MexQuery};

/// A followed channel: its id, name and this account's role there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub jid: Jid,
    pub name: String,
    pub role: Option<NewsletterRole>,
}

/// Why the followed channels could not be listed.
#[derive(Debug)]
pub enum ChannelsError {
    Mex(MexError),
    /// The answer was not the shape the query asks for; the bytes are kept
    /// (as hex in the message) so a changed wire schema can be read off a log.
    Unreadable {
        reason: String,
        hex: String,
    },
}

impl fmt::Display for ChannelsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mex(error) => write!(f, "{error}"),
            Self::Unreadable { reason, hex } => write!(f, "{reason} (answer hex={hex})"),
        }
    }
}

impl std::error::Error for ChannelsError {}

/// `{id, text, update_time}`: a channel's name or description.
const TEXT: Wire = Wire::Record(&[
    field("id", nullable(Wire::Str("ID"))),
    field("text", nullable(Wire::Str("String"))),
    field("update_time", nullable(Wire::Str("String"))),
]);

/// `{id, type, direct_path}`: a channel's picture or its preview.
const PICTURE: Wire = Wire::Record(&[
    field("id", nullable(Wire::Str("ID"))),
    field("type", nullable(Wire::Str("PictureType"))),
    field("direct_path", nullable(Wire::Str("String"))),
]);

/// The query's wire schema, in its selection order. Read off a real answer
/// (2026-12-01): every value but two null ones sat where this says. Those
/// two, `picture` and `handle`, are placed by their likely order (a
/// channel's picture beside its preview); a channel that has either and
/// disagrees fails as [`ChannelsError::Unreadable`], logged with its bytes.
/// `status_metadata` and `wamo_sub` are switched off by the variables sent.
const SUBSCRIBED: Ty = nullable(Wire::Record(&[field(
    "xwa2_newsletter_subscribed",
    nullable(Wire::Array(&nullable(Wire::Record(&[
        field("id", nullable(Wire::Str("ID"))),
        field(
            "state",
            nullable(Wire::Record(&[field(
                "type",
                nullable(Wire::Str("NewsletterState")),
            )])),
        ),
        field(
            "thread_metadata",
            nullable(Wire::Record(&[
                field("creation_time", nullable(Wire::Str("String"))),
                field("name", nullable(TEXT)),
                field("picture", nullable(PICTURE)),
                field("preview", nullable(PICTURE)),
                field("description", nullable(TEXT)),
                field("invite", nullable(Wire::Str("String"))),
                field("handle", nullable(Wire::Str("String"))),
                field("verification", nullable(Wire::Str("Verification"))),
                field(
                    "settings",
                    nullable(Wire::Record(&[field(
                        "reaction_codes",
                        nullable(Wire::Record(&[field(
                            "value",
                            nullable(Wire::Str("ReactionCodes")),
                        )])),
                    )])),
                ),
                omittable(
                    "wamo_sub",
                    nullable(Wire::Record(&[field(
                        "plan_id",
                        nullable(Wire::Str("String")),
                    )])),
                ),
            ])),
        ),
        field(
            "viewer_metadata",
            nullable(Wire::Record(&[
                field(
                    "settings",
                    nullable(Wire::Array(&required(Wire::Record(&[
                        field("type", nullable(Wire::Str("SettingType"))),
                        field("value", nullable(Wire::Str("SettingValue"))),
                    ])))),
                ),
                field("role", nullable(Wire::Str("Role"))),
                omittable("wamo_sub_status", nullable(Wire::Str("WamoSubStatus"))),
            ])),
        ),
        omittable(
            "status_metadata",
            nullable(Wire::Record(&[
                field("last_status_sent_time", nullable(Wire::Str("String"))),
                field("last_status_server_id", nullable(Wire::Str("String"))),
            ])),
        ),
    ])))),
)]));

/// The channels this account follows.
pub async fn subscribed(client: &Client) -> Result<Vec<Channel>, ChannelsError> {
    let query = MexQuery::new(
        op::DOC_ID,
        // WA Web sends both; `false` keeps out blocks nothing here reads.
        serde_json::json!({ "fetch_status_metadata": false, "fetch_wamo_sub": false }),
    );
    let answer = mex::execute(client, query)
        .await
        .map_err(ChannelsError::Mex)?;
    read(&answer)
}

/// The channels in an answer, JSON or Argo.
fn read(answer: &MexAnswer) -> Result<Vec<Channel>, ChannelsError> {
    let (data, bytes) = match answer {
        MexAnswer::Argo(bytes) => (
            argo::decode(bytes, &SUBSCRIBED).map_err(|e| e.to_string()),
            bytes,
        ),
        MexAnswer::Json(bytes) => (json_data(bytes), bytes),
    };
    let unreadable = |reason: String| ChannelsError::Unreadable {
        reason,
        hex: mex::hex(bytes),
    };
    channels(&data.map_err(unreadable)?).map_err(|reason| unreadable(reason.to_owned()))
}

/// A JSON GraphQL response's `data`, or its first error.
fn json_data(bytes: &[u8]) -> Result<Value, String> {
    let mut response: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if let Some(error) = response["errors"]
        .as_array()
        .and_then(|errors| errors.first())
    {
        return Err(format!("WhatsApp answered with an error: {error}"));
    }
    Ok(response["data"].take())
}

/// The channels in a response's `data`; an entry without an id is skipped.
fn channels(data: &Value) -> Result<Vec<Channel>, &'static str> {
    let entries = data["xwa2_newsletter_subscribed"]
        .as_array()
        .ok_or("the answer lists no channels")?;
    Ok(entries.iter().filter_map(channel).collect())
}

fn channel(entry: &Value) -> Option<Channel> {
    let jid = entry["id"].as_str()?.parse().ok()?;
    let name = entry["thread_metadata"]["name"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let role = entry["viewer_metadata"]["role"].as_str().and_then(role);
    Some(Channel { jid, name, role })
}

fn role(role: &str) -> Option<NewsletterRole> {
    match role {
        "OWNER" => Some(NewsletterRole::Owner),
        "ADMIN" => Some(NewsletterRole::Admin),
        "SUBSCRIBER" => Some(NewsletterRole::Subscriber),
        "GUEST" => Some(NewsletterRole::Guest),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What WhatsApp answered an Android client following one channel
    /// (2026-12-01).
    const ONE_CHANNEL: &str = "049a01313230333633313831373639303032373535406e6577736c65747465723137303535313234323334393334383431373035333939383638353137363437313730353539303139303333343933300c414354495645b006313639353238323636334e4454562050726f666974313730353531323432333439333438342f762f7436312e32343639342d32342f3331373636353132345f32343632343134333339303536353239355f363430323133353931373535323732383738355f6e2e6a70673f7374703d6473742d6a70675f73313932783139325f747436266363623d31312d34266f683d30315f513541613641457a4b7661596b635155764c326a2d6c3452532d454d563771546f4b7a335773505755792d72547461635577266f653d3642313234414534265f6e635f7369643d356530336530265f6e635f6361743d3130374e4454562050726f6669742069732061206d756c74692d706c6174666f726d206e657773206e6574776f726b20706f776572656420627920616e20696e7465677261746564c2a06e657773726f6f6d2e200a0a466f7220616c6c206e65777320616e642075706461746573207669736974207777772e6e64747670726f6669742e636f6d31373035353930313930333334393330303032395661394e7955443652474a504a6273315a3031780e5052455649455710564552494649454406414c4c524d5554455f464f4c4c4f5745525f41435449564954594d5554455f41444d494e5f41435449564954590a4f46464f4e1453554253435249424552520002003a000c0014002016200100200e8e0300208802203001100000060300042c0626041403030303";

    /// The same to an account following none.
    const NO_CHANNELS: &[u8] = b"\x04\x08\x00\x00\x03\x03";

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn an_argo_answer_decodes_whole() {
        let data = argo::decode(&bytes(ONE_CHANNEL), &SUBSCRIBED).expect("decodes");
        let entry = &data["xwa2_newsletter_subscribed"][0];
        assert_eq!(entry["state"]["type"], "ACTIVE");
        let thread = &entry["thread_metadata"];
        assert_eq!(thread["creation_time"], "1695282663");
        assert_eq!(thread["name"]["id"], "1705512423493484");
        assert_eq!(thread["picture"], Value::Null);
        assert_eq!(thread["preview"]["type"], "PREVIEW");
        assert!(
            thread["description"]["text"]
                .as_str()
                .unwrap()
                .starts_with("NDTV Profit is")
        );
        assert_eq!(thread["invite"], "0029Va9NyUD6RGJPJbs1Z01x");
        assert_eq!(thread["verification"], "VERIFIED");
        assert_eq!(thread["settings"]["reaction_codes"]["value"], "ALL");
        assert!(thread.get("wamo_sub").is_none());
        let viewer = &entry["viewer_metadata"];
        assert_eq!(viewer["settings"][1]["type"], "MUTE_ADMIN_ACTIVITY");
        assert_eq!(viewer["settings"][1]["value"], "ON");
        assert_eq!(viewer["role"], "SUBSCRIBER");
    }

    #[test]
    fn an_argo_answer_lists_its_channels() {
        let channels = read(&MexAnswer::Argo(bytes(ONE_CHANNEL))).expect("read");
        assert_eq!(
            channels,
            vec![Channel {
                jid: "120363181769002755@newsletter".parse().unwrap(),
                name: "NDTV Profit".into(),
                role: Some(NewsletterRole::Subscriber),
            }]
        );
        assert_eq!(
            read(&MexAnswer::Argo(NO_CHANNELS.to_vec())).unwrap(),
            vec![]
        );
    }

    #[test]
    fn a_json_answer_lists_its_channels() {
        let json = br#"{"data":{"xwa2_newsletter_subscribed":[
            {"id":"1@newsletter","thread_metadata":{"name":{"text":"One"}},"viewer_metadata":{"role":"OWNER"}},
            {"thread_metadata":{"name":{"text":"no id"}}}
        ]}}"#;
        let channels = read(&MexAnswer::Json(json.to_vec())).expect("read");
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].name, "One");
        assert_eq!(channels[0].role, Some(NewsletterRole::Owner));
    }

    #[test]
    fn an_unreadable_answer_keeps_its_bytes() {
        let error = read(&MexAnswer::Argo(b"\x04\x02\x00".to_vec())).unwrap_err();
        assert!(
            error.to_string().ends_with("(answer hex=040200)"),
            "{error}"
        );
        let error = read(&MexAnswer::Json(
            br#"{"errors":[{"message":"no"}]}"#.to_vec(),
        ))
        .unwrap_err();
        assert!(error.to_string().contains("no"), "{error}");
    }
}
