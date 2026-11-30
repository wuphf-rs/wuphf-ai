// The media.sticker_pack@1 contract (plan 090), shared by its callers (the
// WhatsApp connectors, sending a whole sticker pack) and its provider
// (providers/mediaconv), so both sides encode the same bodies.

package functions

import (
	"context"
	"fmt"
	"time"
)

const (
	MediaStickerPackName  = "media.sticker_pack"
	MediaStickerPackMajor = 1
	// MaxPackStickers is how many stickers one WhatsApp pack holds (WhatsApp
	// Web's limit); a larger pack is sent in parts.
	MaxPackStickers = 60
)

// MediaStickerPackArgs are the args of media.sticker_pack@1. The call's media
// ids are the stickers, in order, one entry of Stickers each. The result's
// media ids are the kept stickers (each a 512x512 WebP within WhatsApp's
// size limits), in order, then the pack's cover (a 96x96 WebP), then its
// thumbnail (a 252x252 JPEG), both made from the first kept sticker.
type MediaStickerPackArgs struct {
	Stickers []MediaStickerPackSticker `json:"stickers"`
}

// MediaStickerPackSticker describes one sticker so the provider can decode
// it: a WebP, a WebM video sticker or a Lottie (.tgs) sticker.
type MediaStickerPackSticker struct {
	MimeType string `json:"mime_type,omitempty"`
	FileName string `json:"file_name,omitempty"`
}

// MediaStickerPackResult is the result of media.sticker_pack@1.
type MediaStickerPackResult struct {
	// Kept are the indexes (into the args' stickers) of the stickers made,
	// in order; one that could not be made is left out.
	Kept []int `json:"kept"`
	// Animated says, for each kept sticker, whether it plays.
	Animated []bool `json:"animated"`
}

// PackSticker is a sticker to prepare: its stored media and what it is.
type PackSticker struct {
	MediaID  string
	MimeType string
	FileName string
}

// PreparedPack is a pack made ready for WhatsApp.
type PreparedPack struct {
	Stickers  []PreparedSticker
	Cover     []byte
	Thumbnail []byte
}

// PreparedSticker is one sticker of a PreparedPack.
type PreparedSticker struct {
	// Index is the sticker's place in what was asked for.
	Index    int
	WebP     []byte
	Animated bool
}

// StickerPackMaker prepares packs through media.sticker_pack@1.
type StickerPackMaker struct {
	Functions *Client
	Media     MediaDownloader
	Timeout   time.Duration // bounds the whole call, including waiting for a provider
}

// Prepare makes stickers (at most MaxPackStickers) ready for one WhatsApp
// pack and downloads the results.
func (m StickerPackMaker) Prepare(ctx context.Context, stickers []PackSticker) (PreparedPack, error) {
	if len(stickers) == 0 || len(stickers) > MaxPackStickers {
		return PreparedPack{}, fmt.Errorf("a pack holds 1 to %d stickers, not %d", MaxPackStickers, len(stickers))
	}
	if m.Timeout > 0 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, m.Timeout)
		defer cancel()
	}
	args := MediaStickerPackArgs{Stickers: make([]MediaStickerPackSticker, len(stickers))}
	ids := make([]string, len(stickers))
	for i, sticker := range stickers {
		args.Stickers[i] = MediaStickerPackSticker{MimeType: sticker.MimeType, FileName: sticker.FileName}
		ids[i] = sticker.MediaID
	}
	var result MediaStickerPackResult
	mediaIDs, err := m.Functions.Invoke(ctx, MediaStickerPackName, MediaStickerPackMajor, args, ids, &result)
	if err != nil {
		return PreparedPack{}, err
	}
	if err := result.check(len(stickers), len(mediaIDs)); err != nil {
		return PreparedPack{}, err
	}
	download := func(id, what string) ([]byte, error) {
		data, err := m.Media.Download(ctx, id)
		if err != nil {
			return nil, fmt.Errorf("download the pack's %s: %w", what, err)
		}
		return data, nil
	}
	pack := PreparedPack{Stickers: make([]PreparedSticker, len(result.Kept))}
	for i, index := range result.Kept {
		webp, err := download(mediaIDs[i], "sticker")
		if err != nil {
			return PreparedPack{}, err
		}
		pack.Stickers[i] = PreparedSticker{Index: index, WebP: webp, Animated: result.Animated[i]}
	}
	kept := len(result.Kept)
	if pack.Cover, err = download(mediaIDs[kept], "cover"); err != nil {
		return PreparedPack{}, err
	}
	if pack.Thumbnail, err = download(mediaIDs[kept+1], "thumbnail"); err != nil {
		return PreparedPack{}, err
	}
	return pack, nil
}

// check says whether a result fits a call of asked stickers that returned
// media media ids.
func (r MediaStickerPackResult) check(asked, media int) error {
	if len(r.Kept) == 0 || len(r.Kept) != len(r.Animated) || media != len(r.Kept)+2 {
		return fmt.Errorf("%s@%d returned %d kept stickers, %d animated flags and %d media ids",
			MediaStickerPackName, MediaStickerPackMajor, len(r.Kept), len(r.Animated), media)
	}
	last := -1
	for _, index := range r.Kept {
		if index <= last || index >= asked {
			return fmt.Errorf("%s@%d kept sticker %d of %d out of order", MediaStickerPackName, MediaStickerPackMajor, index, asked)
		}
		last = index
	}
	return nil
}
