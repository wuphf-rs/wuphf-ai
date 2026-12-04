//! Sender labels (plan 098), as the Go connector's `labels.go`. A group
//! member's message mirrored here names its author: "*🗣️: Alice*", a blank
//! line, then the text or caption. The owner's own messages carry none
//! ([`wuphf_connector::sender_label`]), since this account is the owner's. A
//! sticker or an audio message takes no caption, so its label is a message of
//! its own that the medium replies to; that message is a part of the copy
//! ([`wuphf_connector::Delivery::parts`]), deleted with it.

use whatsapp_rust::waproto::whatsapp as wa;
use wuphf_connector::Failure;

/// A copy's text under its sender label (bold, WhatsApp's `*…*`), or the text
/// alone when there is no label.
pub fn labelled_text(label: Option<&str>, text: &str) -> String {
    match label {
        None => text.to_owned(),
        Some(label) if text.is_empty() => format!("*{label}*"),
        Some(label) => format!("*{label}*\n\n{text}"),
    }
}

/// The kind of a built message that cannot carry a caption, so its label goes
/// in a message of its own; `None` for the rest.
pub fn uncaptioned(message: &wa::Message) -> Option<&'static str> {
    if message.sticker_message.as_option().is_some() {
        return Some("Sticker");
    }
    let audio = message.audio_message.as_option()?;
    Some(if audio.ptt == Some(true) {
        "Voice note"
    } else {
        "Audio"
    })
}

/// The label message's text: the label, the kind of what follows, and the
/// dispatch's text, which the medium cannot carry.
pub fn label_body(label: &str, kind: &str, text: &str) -> String {
    let body = format!("*{label}*\n_({kind})_");
    if text.is_empty() {
        body
    } else {
        format!("{body}\n\n{text}")
    }
}

/// A failure once a label message was sent is permanent: a redelivery would
/// send the label again.
pub fn after_label(error: Failure, label_sent: bool) -> Failure {
    if !label_sent {
        return error;
    }
    Failure::permanent(format!(
        "sent the sender label but not the message: {error}"
    ))
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::protobuf::MessageField;

    use super::*;

    #[test]
    fn the_label_goes_above_the_text_in_bold() {
        assert_eq!(labelled_text(Some("🗣️: Alice"), "hi"), "*🗣️: Alice*\n\nhi");
        assert_eq!(labelled_text(Some("🗣️: Alice"), ""), "*🗣️: Alice*");
        assert_eq!(labelled_text(None, "hi"), "hi");
    }

    #[test]
    fn stickers_and_audio_take_no_caption() {
        let mut sticker = wa::Message::default();
        sticker.sticker_message = MessageField::some(Default::default());
        let mut voice = wa::Message::default();
        voice.audio_message = MessageField::some({
            let mut audio = wa::message::AudioMessage::default();
            audio.ptt = Some(true);
            audio
        });
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(Default::default());
        assert_eq!(uncaptioned(&sticker), Some("Sticker"));
        assert_eq!(uncaptioned(&voice), Some("Voice note"));
        assert_eq!(uncaptioned(&photo), None);
        assert_eq!(
            label_body("🗣️: Alice", "Sticker", "lol"),
            "*🗣️: Alice*\n_(Sticker)_\n\nlol"
        );
    }
}
