package whatsappconnector

import (
	"archive/zip"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"time"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

// A dispatch carrying a whole sticker pack (plan 090) is sent as WhatsApp's
// installable pack: its stickers, at most functions.MaxPackStickers per pack,
// made ready by the core's media.sticker_pack provider, zipped and uploaded,
// then sent as a StickerPackMessage. Its thumbnail goes up under the zip's
// media key (UploadWithMediaKey, from the github.com/wuphf-rs/whatsmeow
// fork, plan 092): the message carries one key for both.

// PackPreparer makes stickers ready for one pack; functions.StickerPackMaker
// satisfies it.
type PackPreparer interface {
	Prepare(ctx context.Context, stickers []functions.PackSticker) (functions.PreparedPack, error)
}

// WithStickerPacks returns the sender sending whole sticker packs, made
// ready by packs.
func (s Sender) WithStickerPacks(packs PackPreparer) Sender {
	s.packs = packs
	return s
}

// sendStickerPack sends dispatch's pack in parts; the first part's id is the
// copy. A pack that cannot be made ready (no provider) is refused at once,
// as it would fail the same way on every redelivery; a failure after a part
// was sent is permanent, like an album's.
func (s Sender) sendStickerPack(ctx context.Context, chat types.JID, dispatch *wuphfpb.MessageCreateDispatch, timer *wuphfpb.DisappearingTimer) (string, error) {
	if s.packs == nil {
		return "", coreclient.Permanent(errors.New("this connector sends no sticker packs"))
	}
	parts := packParts(dispatch.GetAttachments())
	var first string
	for i, part := range parts {
		message, err := s.packMessage(ctx, dispatch.GetStickerPack(), part, i, len(parts))
		if err == nil {
			var response whatsmeow.SendResponse
			response, err = s.client.SendMessage(ctx, chat, withDisappearing(message, timer))
			if err != nil {
				err = fmt.Errorf("send WhatsApp sticker pack: %w", err)
			}
			if i == 0 {
				first = string(response.ID)
			}
		}
		if err != nil {
			if i == 0 {
				return "", err
			}
			return "", coreclient.Permanent(fmt.Errorf("part %d of %d of a sticker pack failed after %d were sent: %w", i+1, len(parts), i, err))
		}
	}
	return first, nil
}

// packMessage makes one part ready, zips and uploads it.
func (s Sender) packMessage(ctx context.Context, pack *wuphfpb.StickerPack, part []*wuphfpb.Attachment, index, count int) (*waE2E.Message, error) {
	prepared, err := s.packs.Prepare(ctx, packStickers(part))
	if err != nil {
		return nil, coreclient.Permanent(fmt.Errorf("make the sticker pack ready: %w", err))
	}
	packID := partPackID(pack.GetPackId(), index, count)
	archive, stickers, tray, err := packZip(packID, prepared, part)
	if err != nil {
		return nil, coreclient.Permanent(fmt.Errorf("zip the sticker pack: %w", err))
	}
	upload, err := s.client.Upload(ctx, archive, whatsmeow.MediaStickerPack)
	if err != nil {
		return nil, fmt.Errorf("upload the sticker pack: %w", err)
	}
	// The message carries one media key for the zip and its thumbnail.
	thumbnail, err := s.client.UploadWithMediaKey(ctx, prepared.Thumbnail, whatsmeow.MediaStickerPackThumbnail, upload.MediaKey)
	if err != nil {
		return nil, fmt.Errorf("upload the sticker pack thumbnail: %w", err)
	}
	return &waE2E.Message{StickerPackMessage: &waE2E.StickerPackMessage{
		StickerPackID:       proto.String(packID),
		Name:                proto.String(partTitle(pack.GetTitle(), index, count)),
		Publisher:           proto.String(s.settings().StickerMetadata().AuthorName),
		Stickers:            stickers,
		FileLength:          proto.Uint64(upload.FileLength),
		FileSHA256:          upload.FileSHA256,
		FileEncSHA256:       upload.FileEncSHA256,
		MediaKey:            upload.MediaKey,
		DirectPath:          proto.String(upload.DirectPath),
		ThumbnailSHA256:     thumbnail.FileSHA256,
		ThumbnailEncSHA256:  thumbnail.FileEncSHA256,
		ThumbnailDirectPath: proto.String(thumbnail.DirectPath),
		StickerPackSize:     proto.Uint64(uint64(len(archive))),
		TrayIconFileName:    proto.String(tray),
	}}, nil
}

// packParts splits a pack's stickers into packs WhatsApp takes.
func packParts(stickers []*wuphfpb.Attachment) [][]*wuphfpb.Attachment {
	var parts [][]*wuphfpb.Attachment
	for start := 0; start < len(stickers); start += functions.MaxPackStickers {
		parts = append(parts, stickers[start:min(start+functions.MaxPackStickers, len(stickers))])
	}
	return parts
}

// packStickers are one part's stickers as the preparer takes them.
func packStickers(part []*wuphfpb.Attachment) []functions.PackSticker {
	stickers := make([]functions.PackSticker, len(part))
	for i, sticker := range part {
		stickers[i] = functions.PackSticker{MediaID: sticker.GetMediaId(), MimeType: sticker.GetMimeType(), FileName: sticker.GetFileName()}
	}
	return stickers
}

// partPackID is the pack id of part `part` (from 0) of `count` of the source
// pack `source`: a UUID derived from them, so the same set sent again is the
// same pack on WhatsApp. whatsapp-rust derives the same id.
func partPackID(source string, part, count int) string {
	digest := sha256.Sum256([]byte(fmt.Sprintf("wuphf-sticker-pack:%s:%d/%d", source, part, count)))
	id := digest[:16]
	// A name-based UUID: version 5's nibble, RFC 4122's variant.
	id[6] = id[6]&0x0f | 0x50
	id[8] = id[8]&0x3f | 0x80
	text := hex.EncodeToString(id)
	return text[:8] + "-" + text[8:12] + "-" + text[12:16] + "-" + text[16:20] + "-" + text[20:]
}

// partTitle is a part's name: the pack's title, numbered when the pack is in
// parts.
func partTitle(title string, part, count int) string {
	if count > 1 {
		return fmt.Sprintf("%s (%d/%d)", title, part+1, count)
	}
	return title
}

// packZip is one part's store-only zip as WhatsApp Web builds it: the cover
// as `<pack id>.webp`, each sticker as `<base64url(sha256)>.webp` (identical
// stickers stored once), and the pack message's sticker list. Each sticker
// keeps the emojis of the attachment it was made from.
func packZip(packID string, prepared functions.PreparedPack, part []*wuphfpb.Attachment) ([]byte, []*waE2E.StickerPackMessage_Sticker, string, error) {
	var archive bytes.Buffer
	writer := zip.NewWriter(&archive)
	store := func(name string, data []byte) error {
		file, err := writer.CreateHeader(&zip.FileHeader{Name: name, Method: zip.Store})
		if err != nil {
			return err
		}
		_, err = file.Write(data)
		return err
	}
	tray := packID + ".webp"
	if err := store(tray, prepared.Cover); err != nil {
		return nil, nil, "", err
	}
	seen := map[string]bool{}
	stickers := make([]*waE2E.StickerPackMessage_Sticker, 0, len(prepared.Stickers))
	for _, sticker := range prepared.Stickers {
		digest := sha256.Sum256(sticker.WebP)
		name := base64.RawURLEncoding.EncodeToString(digest[:]) + ".webp"
		if !seen[name] {
			seen[name] = true
			if err := store(name, sticker.WebP); err != nil {
				return nil, nil, "", err
			}
		}
		var emojis []string
		if sticker.Index < len(part) {
			emojis = part[sticker.Index].GetEmojis()
		}
		stickers = append(stickers, &waE2E.StickerPackMessage_Sticker{
			FileName:   proto.String(name),
			IsAnimated: proto.Bool(sticker.Animated),
			Emojis:     emojis,
			IsLottie:   proto.Bool(false),
			Mimetype:   proto.String("image/webp"),
		})
	}
	if err := writer.Close(); err != nil {
		return nil, nil, "", err
	}
	return archive.Bytes(), stickers, tray, nil
}

// stickerPackTimeout bounds making one pack ready, waiting for a provider
// included: 60 animated stickers take minutes to encode.
const stickerPackTimeout = 5 * time.Minute
