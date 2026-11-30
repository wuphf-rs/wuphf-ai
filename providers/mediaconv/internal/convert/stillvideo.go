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

// StillVideoRequestSchema describes MediaStillVideoArgs, the args of
// media.still_video@1.
const StillVideoRequestSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "media.still_video@1 args",
  "description": "Make an MP4 of the call's first media id (an image) shown over its second (audio).",
  "type": "object",
  "properties": {
    "audio_start_ms": {"type": "integer", "minimum": 0, "description": "Where in the audio the video starts."},
    "duration_ms": {"type": "integer", "minimum": 0, "description": "The video's length; 0 or absent plays the audio to its end (at most 90 s)."}
  }
}`

// StillVideoResponseSchema describes MediaStillVideoResult.
const StillVideoResponseSchema = `{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "media.still_video@1 result",
  "description": "The video is the result's single media id.",
  "type": "object",
  "properties": {
    "mime_type": {"type": "string"},
    "file_name": {"type": "string"}
  },
  "required": ["mime_type", "file_name"]
}`

const (
	stillVideoMime = "video/mp4"
	stillVideoName = "music.mp4"
)

// StillVideoFunction returns the media.still_video@1 declaration and handler.
func StillVideoFunction(media MediaBroker, maxConcurrency uint32, defaultDeadline time.Duration) functions.Function {
	return functions.Function{
		Name:            functions.MediaStillVideoName,
		Major:           functions.MediaStillVideoMajor,
		RequestSchema:   StillVideoRequestSchema,
		ResponseSchema:  StillVideoResponseSchema,
		Idempotent:      true, // a pure encoding; running it twice is harmless
		MaxConcurrency:  maxConcurrency,
		DefaultDeadline: defaultDeadline,
		Handle:          stillVideoHandler{media: media, encode: mediaconv.StillVideo}.handle,
	}
}

type stillVideoHandler struct {
	media  MediaBroker
	encode func(ctx context.Context, image, audio []byte, startMs, durationMs uint32) ([]byte, error)
}

func (h stillVideoHandler) handle(ctx context.Context, call functions.Call) (functions.Result, error) {
	var args functions.MediaStillVideoArgs
	if len(call.Args) > 0 {
		if err := json.Unmarshal(call.Args, &args); err != nil {
			return functions.Result{}, functions.InvalidArgument("decode %s args: %v", functions.MediaStillVideoName, err)
		}
	}
	if len(call.MediaIDs) != 2 {
		return functions.Result{}, functions.InvalidArgument("%s takes two media ids, the image then the audio", functions.MediaStillVideoName)
	}
	image, err := h.media.Download(ctx, call.MediaIDs[0])
	if err != nil {
		return functions.Result{}, fmt.Errorf("download the image: %w", err)
	}
	audio, err := h.media.Download(ctx, call.MediaIDs[1])
	if err != nil {
		return functions.Result{}, fmt.Errorf("download the audio: %w", err)
	}
	video, err := h.encode(ctx, image, audio, args.AudioStartMs, args.DurationMs)
	if err != nil {
		var missing *mediaconv.MissingToolError
		if errors.As(err, &missing) {
			return functions.Result{}, fmt.Errorf("make a still video: %s", missing.Error())
		}
		return functions.Result{}, fmt.Errorf("make a still video: %w", err)
	}
	mime, name := stillVideoMime, stillVideoName
	size := uint64(len(video))
	uploaded, err := h.media.Upload(ctx, &wuphfpb.MediaMetadata{
		Kind:      wuphfpb.Attachment_KIND_VIDEO,
		FileName:  &name,
		MimeType:  &mime,
		SizeBytes: &size,
	}, video)
	if err != nil {
		return functions.Result{}, fmt.Errorf("upload the still video: %w", err)
	}
	return functions.Result{
		Body:     functions.MediaStillVideoResult{MimeType: mime, FileName: name},
		MediaIDs: []string{uploaded.GetMediaId()},
	}, nil
}
