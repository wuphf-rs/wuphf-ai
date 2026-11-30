//! The media.sticker_pack@1 contract (plan 090): the counterpart of the Go
//! `connectors/shared/functions/stickerpack.go`, shared with its provider
//! (`providers/mediaconv`). It makes up to [`MAX_PACK_STICKERS`] stickers
//! ready for one WhatsApp pack: each a 512x512 WebP within WhatsApp's size
//! limits, plus the pack's cover (96x96 WebP) and thumbnail (252x252 JPEG).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::functions::{FunctionError, FunctionsClient};
use crate::media::MediaClient;

pub const MEDIA_STICKER_PACK: &str = "media.sticker_pack";
pub const MEDIA_STICKER_PACK_MAJOR: u32 = 1;
/// How many stickers one WhatsApp pack holds (WhatsApp Web's limit); a
/// larger pack is sent in parts.
pub const MAX_PACK_STICKERS: usize = 60;

/// The args of media.sticker_pack@1: one entry per media id, in order.
#[derive(Debug, Serialize)]
pub struct MediaStickerPackArgs {
    pub stickers: Vec<MediaStickerPackSticker>,
}

/// What one sticker is, so the provider can decode it.
#[derive(Debug, Serialize)]
pub struct MediaStickerPackSticker {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mime_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_name: String,
}

/// The result of media.sticker_pack@1. Its media ids are the kept stickers,
/// in order, then the cover, then the thumbnail.
#[derive(Debug, Deserialize)]
pub struct MediaStickerPackResult {
    /// Indexes (into the args' stickers) of the stickers made.
    pub kept: Vec<usize>,
    /// Whether each kept sticker plays.
    pub animated: Vec<bool>,
}

impl MediaStickerPackResult {
    /// Why the result does not fit a call of `asked` stickers that returned
    /// `media` media ids, if it does not.
    fn misfit(&self, asked: usize, media: usize) -> Option<String> {
        if self.kept.is_empty()
            || self.kept.len() != self.animated.len()
            || media != self.kept.len() + 2
        {
            return Some(format!(
                "{} kept stickers, {} animated flags, {media} media ids",
                self.kept.len(),
                self.animated.len()
            ));
        }
        let ordered = self.kept.windows(2).all(|pair| pair[0] < pair[1]);
        if !ordered || self.kept.iter().any(|&index| index >= asked) {
            return Some(format!("kept {:?} of {asked}", self.kept));
        }
        None
    }
}

/// A sticker to prepare: its stored media and what it is.
#[derive(Clone, Debug, Default)]
pub struct PackSticker {
    pub media_id: String,
    pub mime_type: String,
    pub file_name: String,
}

/// A pack made ready for WhatsApp.
#[derive(Clone, Debug, Default)]
pub struct PreparedPack {
    pub stickers: Vec<PreparedSticker>,
    pub cover: Vec<u8>,
    pub thumbnail: Vec<u8>,
}

/// One sticker of a [`PreparedPack`].
#[derive(Clone, Debug, Default)]
pub struct PreparedSticker {
    /// The sticker's place in what was asked for.
    pub index: usize,
    pub webp: Vec<u8>,
    pub animated: bool,
}

/// Prepares packs through media.sticker_pack@1. `timeout` is read on every
/// call and bounds the whole call, waiting for a provider and the downloads
/// included.
#[derive(Clone)]
pub struct StickerPackMaker {
    pub functions: FunctionsClient,
    pub media: MediaClient,
    pub timeout: Arc<dyn Fn() -> Duration + Send + Sync>,
}

impl StickerPackMaker {
    /// Make `stickers` (1 to [`MAX_PACK_STICKERS`]) ready for one pack.
    pub async fn prepare(&self, stickers: &[PackSticker]) -> Result<PreparedPack, FunctionError> {
        let function = format!("{MEDIA_STICKER_PACK}@{MEDIA_STICKER_PACK_MAJOR}");
        if stickers.is_empty() || stickers.len() > MAX_PACK_STICKERS {
            return Err(FunctionError::BadResult {
                function,
                detail: format!(
                    "a pack holds 1 to {MAX_PACK_STICKERS} stickers, not {}",
                    stickers.len()
                ),
            });
        }
        let timeout = (self.timeout)();
        let call = async {
            let args = MediaStickerPackArgs {
                stickers: stickers
                    .iter()
                    .map(|sticker| MediaStickerPackSticker {
                        mime_type: sticker.mime_type.clone(),
                        file_name: sticker.file_name.clone(),
                    })
                    .collect(),
            };
            let ids = stickers
                .iter()
                .map(|sticker| sticker.media_id.clone())
                .collect();
            let (result, media): (MediaStickerPackResult, _) = self
                .functions
                .invoke(
                    MEDIA_STICKER_PACK,
                    MEDIA_STICKER_PACK_MAJOR,
                    &args,
                    ids,
                    Some(timeout),
                )
                .await?;
            if let Some(detail) = result.misfit(stickers.len(), media.len()) {
                return Err(FunctionError::BadResult {
                    function: function.clone(),
                    detail,
                });
            }
            let mut pack = PreparedPack::default();
            for ((index, animated), id) in result.kept.iter().zip(&result.animated).zip(&media) {
                pack.stickers.push(PreparedSticker {
                    index: *index,
                    webp: self.download(id).await?,
                    animated: *animated,
                });
            }
            let kept = result.kept.len();
            pack.cover = self.download(&media[kept]).await?;
            pack.thumbnail = self.download(&media[kept + 1]).await?;
            Ok(pack)
        };
        match tokio::time::timeout(timeout, call).await {
            Ok(result) => result,
            Err(_) => Err(FunctionError::Timeout {
                function,
                after: timeout,
            }),
        }
    }

    async fn download(&self, id: &str) -> Result<Vec<u8>, FunctionError> {
        self.media
            .download(id)
            .await
            .map_err(FunctionError::Download)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_must_fit_its_call() {
        let good = MediaStickerPackResult {
            kept: vec![0, 2],
            animated: vec![true, false],
        };
        assert_eq!(good.misfit(3, 4), None);
        for (bad, asked, media) in [
            (
                MediaStickerPackResult {
                    kept: vec![],
                    animated: vec![],
                },
                3,
                2,
            ),
            (
                MediaStickerPackResult {
                    kept: vec![0, 2],
                    animated: vec![true, false],
                },
                3,
                2,
            ),
            (
                MediaStickerPackResult {
                    kept: vec![0],
                    animated: vec![],
                },
                1,
                3,
            ),
            (
                MediaStickerPackResult {
                    kept: vec![2, 0],
                    animated: vec![true, true],
                },
                3,
                4,
            ),
            (
                MediaStickerPackResult {
                    kept: vec![3],
                    animated: vec![true],
                },
                3,
                3,
            ),
        ] {
            assert!(bad.misfit(asked, media).is_some(), "{bad:?} accepted");
        }
    }
}
