//! Whole sticker packs (plan 090). A dispatch carrying a sticker pack is sent
//! as WhatsApp's installable pack: its stickers, at most
//! [`MAX_PACK_STICKERS`] per pack, made ready by the core's
//! `media.sticker_pack` provider, zipped, uploaded with their thumbnail under
//! one media key, and sent as a `StickerPackMessage`.

use std::future::Future;
use std::pin::Pin;

use sha2::{Digest, Sha256};
use whatsapp_rust::wacore::sticker_pack::{
    MediaUploadInfo, StickerInput, StickerPackMetadata, StickerPackZipResult,
    build_sticker_pack_message, create_sticker_pack_zip,
};
use whatsapp_rust::waproto::whatsapp as wa;
use wuphf_connector::{MAX_PACK_STICKERS, PackSticker, PreparedPack, StickerPackMaker};
use wuphf_proto::connector as pb;

/// What [`PackPreparer::prepare`] returns.
pub type PackFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<PreparedPack>> + Send + 'a>>;

/// Makes stickers ready for one pack: the core's media.sticker_pack
/// provider, in production.
pub trait PackPreparer: Send + Sync + 'static {
    fn prepare<'a>(&'a self, stickers: &'a [PackSticker]) -> PackFuture<'a>;
}

impl PackPreparer for StickerPackMaker {
    fn prepare<'a>(&'a self, stickers: &'a [PackSticker]) -> PackFuture<'a> {
        Box::pin(async move { Ok(StickerPackMaker::prepare(self, stickers).await?) })
    }
}

/// The dispatch's stickers split into packs WhatsApp takes.
pub fn parts(attachments: &[pb::Attachment]) -> Vec<&[pb::Attachment]> {
    attachments.chunks(MAX_PACK_STICKERS).collect()
}

/// The stickers of one part, as the preparer takes them.
pub fn pack_stickers(part: &[pb::Attachment]) -> Vec<PackSticker> {
    part.iter()
        .map(|sticker| PackSticker {
            media_id: sticker.media_id.clone(),
            mime_type: sticker.mime_type.clone().unwrap_or_default(),
            file_name: sticker.file_name.clone().unwrap_or_default(),
        })
        .collect()
}

/// The pack id of part `part` (from 0) of `count` of the source pack
/// `source`: a UUID derived from them, so the same set sent again is the same
/// pack on WhatsApp.
pub fn part_pack_id(source: &str, part: usize, count: usize) -> String {
    let digest = Sha256::digest(format!("wuphf-sticker-pack:{source}:{part}/{count}"));
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // A name-based UUID: version 5's nibble, RFC 4122's variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A part's name: the pack's title, numbered when the pack is in parts.
pub fn part_title(title: &str, part: usize, count: usize) -> String {
    if count > 1 {
        format!("{title} ({}/{count})", part + 1)
    } else {
        title.to_owned()
    }
}

/// The zip of one prepared part. Each sticker keeps the emojis of the
/// attachment it was made from.
pub fn pack_zip(
    pack_id: &str,
    prepared: &PreparedPack,
    part: &[pb::Attachment],
) -> anyhow::Result<StickerPackZipResult> {
    let inputs: Vec<StickerInput> = prepared
        .stickers
        .iter()
        .map(|sticker| {
            let emojis = part
                .get(sticker.index)
                .map(|attachment| attachment.emojis.clone())
                .unwrap_or_default();
            StickerInput::new(&sticker.webp).with_emojis(emojis)
        })
        .collect();
    Ok(create_sticker_pack_zip(pack_id, &inputs, &prepared.cover)?)
}

/// The pack message of an uploaded part.
pub fn pack_message(
    zip: &StickerPackZipResult,
    uploads: (MediaUploadInfo, MediaUploadInfo),
    pack_id: String,
    name: String,
    publisher: String,
) -> anyhow::Result<wa::Message> {
    let (zip_upload, thumbnail_upload) = uploads;
    Ok(build_sticker_pack_message(
        zip,
        &zip_upload,
        &thumbnail_upload,
        StickerPackMetadata::new(pack_id, name, publisher),
    )?)
}

/// Puts the chat's disappearing timer on a pack message, as on every part
/// of a send: the library's own stamping knows no pack messages.
pub fn stamp_pack(message: &mut wa::Message, timer: Option<&pb::DisappearingTimer>) {
    let Some(timer) = timer.filter(|timer| timer.seconds > 0) else {
        return;
    };
    let Some(pack) = message.sticker_pack_message.as_option_mut() else {
        return;
    };
    let context = pack.context_info.get_or_insert_default();
    context.expiration = Some(timer.seconds);
    if let Some(setting_timestamp) = timer.setting_timestamp {
        context.ephemeral_setting_timestamp = Some(setting_timestamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wuphf_connector::PreparedSticker;

    #[test]
    fn a_large_pack_goes_in_parts_of_sixty() {
        let stickers = vec![pb::Attachment::default(); 121];
        let sizes: Vec<usize> = parts(&stickers).iter().map(|part| part.len()).collect();
        assert_eq!(sizes, vec![60, 60, 1]);
        assert_eq!(part_title("Cats", 1, 3), "Cats (2/3)");
        assert_eq!(part_title("Cats", 0, 1), "Cats");
    }

    #[test]
    fn a_part_has_a_stable_uuid() {
        let id = part_pack_id("42", 0, 2);
        assert_eq!(id, part_pack_id("42", 0, 2));
        assert_ne!(id, part_pack_id("42", 1, 2));
        assert_ne!(id, part_pack_id("43", 0, 2));
        let groups: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(groups, vec![8, 4, 4, 4, 12]);
        assert_eq!(&id[14..15], "5", "{id}");
        // The Go connector's partPackID gives the same.
        assert_eq!(id, "16adb791-a00d-59f7-acf0-d450ea926545");
    }

    #[test]
    fn the_zip_keeps_each_stickers_emojis() {
        let part = vec![
            pb::Attachment {
                emojis: vec!["😺".into()],
                ..Default::default()
            },
            pb::Attachment {
                emojis: vec!["😿".into(), "💧".into()],
                ..Default::default()
            },
        ];
        // The provider left the first sticker out.
        let prepared = PreparedPack {
            stickers: vec![PreparedSticker {
                index: 1,
                webp: b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec(),
                animated: false,
            }],
            cover: b"cover".to_vec(),
            thumbnail: b"jpeg".to_vec(),
        };
        let zip = pack_zip(&part_pack_id("42", 0, 1), &prepared, &part).unwrap();
        assert_eq!(zip.stickers.len(), 1);
        assert_eq!(
            zip.stickers[0].emojis,
            vec!["😿".to_owned(), "💧".to_owned()]
        );
        assert!(zip.tray_icon_file_name.ends_with(".webp"));
        assert!(zip.zip_bytes.starts_with(b"PK"));
    }

    #[test]
    fn a_pack_in_a_disappearing_chat_disappears() {
        let mut message = {
            let mut built = wa::Message::default();
            built.sticker_pack_message = whatsapp_rust::waproto::protobuf::MessageField::some(
                wa::message::StickerPackMessage::default(),
            );
            built
        };
        let timer = pb::DisappearingTimer {
            seconds: 86_400,
            setting_timestamp: Some(1_700_000_000),
        };
        stamp_pack(&mut message, Some(&timer));
        let context = message
            .sticker_pack_message
            .as_option()
            .and_then(|pack| pack.context_info.as_option())
            .unwrap();
        assert_eq!(context.expiration, Some(86_400));
        assert_eq!(context.ephemeral_setting_timestamp, Some(1_700_000_000));
    }
}
