package convert

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"github.com/wuphf-rs/wuphf-ai/providers/mediaconv/internal/mediaconv"
)

// StickerPackRequestSchema describes MediaStickerPackArgs, the args of
// media.sticker_pack@1.
const StickerPackRequestSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "media.sticker_pack@1 args",
  "description": "Make the call's media ids (stickers, in order) ready for one WhatsApp sticker pack.",
  "type": "object",
  "properties": {
    "stickers": {"type": "array", "minItems": 1, "maxItems": 60, "description": "One entry per media id, naming what it is.",
      "items": {"type": "object", "properties": {
        "mime_type": {"type": "string", "description": "image/webp, video/webm or application/x-tgsticker."},
        "file_name": {"type": "string"}}}}
  },
  "required": ["stickers"]
}`

// StickerPackResponseSchema describes MediaStickerPackResult.
const StickerPackResponseSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "media.sticker_pack@1 result",
  "description": "The media ids are the kept stickers (512x512 WebP), in order, then the cover (96x96 WebP), then the thumbnail (252x252 JPEG).",
  "type": "object",
  "properties": {
    "kept": {"type": "array", "items": {"type": "integer"}, "description": "Indexes of the stickers made; one that could not be is left out."},
    "animated": {"type": "array", "items": {"type": "boolean"}, "description": "Whether each kept sticker plays."}
  },
  "required": ["kept", "animated"]
}`

// StickerPackFunction returns the media.sticker_pack@1 declaration and
// handler.
func StickerPackFunction(media MediaBroker, maxConcurrency uint32, defaultDeadline time.Duration) functions.Function {
	return functions.Function{
		Name:            functions.MediaStickerPackName,
		Major:           functions.MediaStickerPackMajor,
		RequestSchema:   StickerPackRequestSchema,
		ResponseSchema:  StickerPackResponseSchema,
		Idempotent:      true, // a pure encoding; running it twice is harmless
		MaxConcurrency:  maxConcurrency,
		DefaultDeadline: defaultDeadline,
		Handle: stickerPackHandler{
			media:     media,
			sticker:   mediaconv.PackSticker,
			cover:     mediaconv.PackCover,
			thumbnail: mediaconv.PackThumbnail,
		}.handle,
	}
}

type stickerPackHandler struct {
	media     MediaBroker
	sticker   func(ctx context.Context, src []byte, srcExt string) ([]byte, bool, error)
	cover     func(ctx context.Context, sticker []byte) ([]byte, error)
	thumbnail func(ctx context.Context, sticker []byte) ([]byte, error)
}

// packOutput is one file the call stores.
type packOutput struct {
	data     []byte
	kind     wuphfpb.Attachment_Kind
	mime     string
	name     string
	animated bool
}

func (h stickerPackHandler) handle(ctx context.Context, call functions.Call) (functions.Result, error) {
	var args functions.MediaStickerPackArgs
	if err := json.Unmarshal(call.Args, &args); err != nil {
		return functions.Result{}, functions.InvalidArgument("decode %s args: %v", functions.MediaStickerPackName, err)
	}
	if len(call.MediaIDs) == 0 || len(call.MediaIDs) > functions.MaxPackStickers || len(args.Stickers) != len(call.MediaIDs) {
		return functions.Result{}, functions.InvalidArgument("%s takes 1 to %d media ids, one stickers entry each (got %d and %d)",
			functions.MediaStickerPackName, functions.MaxPackStickers, len(call.MediaIDs), len(args.Stickers))
	}
	result := functions.MediaStickerPackResult{Kept: []int{}, Animated: []bool{}}
	var outputs []packOutput
	var lastErr error
	for i, mediaID := range call.MediaIDs {
		src, err := h.media.Download(ctx, mediaID)
		if err != nil {
			return functions.Result{}, fmt.Errorf("download sticker %d: %w", i, err)
		}
		described := args.Stickers[i]
		webp, animated, err := h.sticker(ctx, src, sourceExt(described.MimeType, described.FileName))
		if err != nil {
			if ctx.Err() != nil {
				return functions.Result{}, ctx.Err()
			}
			var missing *mediaconv.MissingToolError
			if errors.As(err, &missing) {
				return functions.Result{}, fmt.Errorf("make a sticker pack: %s", missing.Error())
			}
			lastErr = err // this sticker is left out
			continue
		}
		result.Kept = append(result.Kept, i)
		result.Animated = append(result.Animated, animated)
		outputs = append(outputs, packOutput{data: webp, kind: wuphfpb.Attachment_KIND_STICKER, mime: "image/webp", name: "sticker.webp", animated: animated})
	}
	if len(outputs) == 0 {
		return functions.Result{}, fmt.Errorf("make a sticker pack: none of its %d stickers could be made: %w", len(call.MediaIDs), lastErr)
	}
	cover, err := h.cover(ctx, outputs[0].data)
	if err != nil {
		return functions.Result{}, fmt.Errorf("make the pack's cover: %w", err)
	}
	thumbnail, err := h.thumbnail(ctx, outputs[0].data)
	if err != nil {
		return functions.Result{}, fmt.Errorf("make the pack's thumbnail: %w", err)
	}
	outputs = append(outputs,
		packOutput{data: cover, kind: wuphfpb.Attachment_KIND_IMAGE, mime: "image/webp", name: "cover.webp"},
		packOutput{data: thumbnail, kind: wuphfpb.Attachment_KIND_IMAGE, mime: "image/jpeg", name: "thumbnail.jpg"},
	)
	ids := make([]string, 0, len(outputs))
	for _, output := range outputs {
		size := uint64(len(output.data))
		uploaded, err := h.media.Upload(ctx, &wuphfpb.MediaMetadata{
			Kind:      output.kind,
			FileName:  &output.name,
			MimeType:  &output.mime,
			SizeBytes: &size,
			Animated:  output.animated,
		}, output.data)
		if err != nil {
			return functions.Result{}, fmt.Errorf("upload the pack's %s: %w", output.name, err)
		}
		ids = append(ids, uploaded.GetMediaId())
	}
	return functions.Result{Body: result, MediaIDs: ids}, nil
}
