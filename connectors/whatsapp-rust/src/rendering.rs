//! The core's per-dispatch rendering hint (plan 087) over this connector's own
//! `[rendering]`, as the Go connectors apply it (`connectors/shared/rendering`):
//! a field the hint sets wins, one it leaves unset keeps the connector's value.

use wuphf_proto::connector as pb;

/// The kind a hint's files list names an attachment by; stickers and files
/// have none, so a hint never turns them into documents.
fn media_kind(attachment: &pb::Attachment) -> Option<pb::MediaKind> {
    match attachment.kind() {
        pb::attachment::Kind::Image => Some(pb::MediaKind::Image),
        pb::attachment::Kind::Video if attachment.animated => Some(pb::MediaKind::Gif),
        pb::attachment::Kind::Video => Some(pb::MediaKind::Video),
        pb::attachment::Kind::Audio => Some(pb::MediaKind::Audio),
        _ => None,
    }
}

/// Whether `attachment` is sent as a document: as the hint's files list says
/// when it has one (an empty list sends none), else `connector_default`.
pub fn as_file(
    hint: Option<&pb::Rendering>,
    attachment: &pb::Attachment,
    connector_default: bool,
) -> bool {
    match hint.and_then(|hint| hint.files.as_ref()) {
        None => connector_default,
        Some(files) => {
            media_kind(attachment).is_some_and(|kind| files.kinds.contains(&i32::from(kind)))
        }
    }
}

/// The hint's text limit when it sets one, else `connector_default`; 0 means
/// no limit.
pub fn max_message_length(hint: Option<&pb::Rendering>, connector_default: u32) -> u32 {
    hint.and_then(|hint| hint.max_message_length)
        .unwrap_or(connector_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment(kind: pb::attachment::Kind, animated: bool) -> pb::Attachment {
        pb::Attachment {
            kind: kind.into(),
            animated,
            ..Default::default()
        }
    }

    fn files(kinds: &[pb::MediaKind]) -> pb::Rendering {
        pb::Rendering {
            files: Some(pb::MediaKinds {
                kinds: kinds.iter().map(|&kind| kind.into()).collect(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_hints_files_list_decides_per_kind() {
        let hint = files(&[pb::MediaKind::Image, pb::MediaKind::Gif]);
        let photo = attachment(pb::attachment::Kind::Image, false);
        assert!(as_file(Some(&hint), &photo, false));
        assert!(!as_file(
            Some(&hint),
            &attachment(pb::attachment::Kind::Video, false),
            true
        ));
        assert!(as_file(
            Some(&hint),
            &attachment(pb::attachment::Kind::Video, true),
            false
        ));
        assert!(!as_file(
            Some(&hint),
            &attachment(pb::attachment::Kind::Sticker, false),
            true
        ));
        // An empty list sends none; no list keeps the connector's default.
        assert!(!as_file(Some(&files(&[])), &photo, true));
        assert!(as_file(Some(&pb::Rendering::default()), &photo, true));
        assert!(as_file(None, &photo, true));
    }

    #[test]
    fn the_hints_limit_wins_only_when_set() {
        let zero = pb::Rendering {
            max_message_length: Some(0),
            ..Default::default()
        };
        assert_eq!(max_message_length(Some(&zero), 4096), 0);
        assert_eq!(max_message_length(None, 4096), 4096);
    }
}
