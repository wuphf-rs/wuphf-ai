package convert

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"slices"
	"testing"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func TestStillVideoTakesTheImageThenTheAudio(t *testing.T) {
	t.Parallel()
	broker := &memoryBroker{stored: map[string][]byte{"img": []byte("image"), "aud": []byte("audio")}}
	var got struct {
		image, audio    []byte
		start, duration uint32
	}
	handler := stillVideoHandler{media: broker, encode: func(_ context.Context, image, audio []byte, start, duration uint32) ([]byte, error) {
		got.image, got.audio, got.start, got.duration = image, audio, start, duration
		return []byte("mp4"), nil
	}}
	args, _ := json.Marshal(functions.MediaStillVideoArgs{AudioStartMs: 12_000, DurationMs: 15_000})
	result, err := handler.handle(context.Background(), functions.Call{Args: args, MediaIDs: []string{"img", "aud"}})
	if err != nil {
		t.Fatal(err)
	}
	if string(got.image) != "image" || string(got.audio) != "audio" || got.start != 12_000 || got.duration != 15_000 {
		t.Fatalf("encoded %+v", got)
	}
	if len(result.MediaIDs) != 1 || !bytes.Equal(broker.stored[result.MediaIDs[0]], []byte("mp4")) {
		t.Fatalf("result %+v", result)
	}
	uploaded := broker.uploaded[0]
	if uploaded.GetKind() != wuphfpb.Attachment_KIND_VIDEO || uploaded.GetMimeType() != "video/mp4" || uploaded.GetAnimated() {
		t.Fatalf("uploaded as %+v", uploaded)
	}
}

func TestStillVideoNeedsTwoMediaIDs(t *testing.T) {
	t.Parallel()
	handle := StillVideoFunction(&memoryBroker{stored: map[string][]byte{}}, 1, 0).Handle
	_, err := handle(context.Background(), functions.Call{MediaIDs: []string{"img"}})
	requireCode(t, err, wuphfpb.CallErrorCode_CALL_ERROR_CODE_INVALID_ARGUMENT)
}

func TestAStickerPackKeepsWhatItCanMake(t *testing.T) {
	t.Parallel()
	broker := &memoryBroker{stored: map[string][]byte{"a": []byte("tgs"), "b": []byte("broken"), "c": []byte("webp")}}
	var exts []string
	handler := stickerPackHandler{
		media: broker,
		sticker: func(_ context.Context, src []byte, ext string) ([]byte, bool, error) {
			exts = append(exts, ext)
			if string(src) == "broken" {
				return nil, false, errors.New("cannot decode")
			}
			return append([]byte("square-"), src...), ext == ".tgs", nil
		},
		cover: func(_ context.Context, sticker []byte) ([]byte, error) {
			return append([]byte("cover-"), sticker...), nil
		},
		thumbnail: func(_ context.Context, sticker []byte) ([]byte, error) { return []byte("jpeg"), nil },
	}
	args, _ := json.Marshal(functions.MediaStickerPackArgs{Stickers: []functions.MediaStickerPackSticker{
		{MimeType: "application/x-tgsticker"}, {MimeType: "video/webm"}, {MimeType: "image/webp"},
	}})
	result, err := handler.handle(context.Background(), functions.Call{Args: args, MediaIDs: []string{"a", "b", "c"}})
	if err != nil {
		t.Fatal(err)
	}
	body := result.Body.(functions.MediaStickerPackResult)
	if !slices.Equal(body.Kept, []int{0, 2}) || !slices.Equal(body.Animated, []bool{true, false}) {
		t.Fatalf("kept %v animated %v", body.Kept, body.Animated)
	}
	if !slices.Equal(exts, []string{".tgs", ".webm", ".webp"}) {
		t.Fatalf("decoded as %v", exts)
	}
	// The kept stickers, then the cover and the thumbnail of the first.
	var stored []string
	for _, id := range result.MediaIDs {
		stored = append(stored, string(broker.stored[id]))
	}
	if !slices.Equal(stored, []string{"square-tgs", "square-webp", "cover-square-tgs", "jpeg"}) {
		t.Fatalf("stored %q", stored)
	}
	if !broker.uploaded[0].GetAnimated() || broker.uploaded[0].GetKind() != wuphfpb.Attachment_KIND_STICKER || broker.uploaded[3].GetMimeType() != "image/jpeg" {
		t.Fatalf("uploaded as %+v", broker.uploaded)
	}
}

func TestAStickerPackNeedsOneEntryPerSticker(t *testing.T) {
	t.Parallel()
	handle := StickerPackFunction(&memoryBroker{stored: map[string][]byte{}}, 1, 0).Handle
	args, _ := json.Marshal(functions.MediaStickerPackArgs{Stickers: []functions.MediaStickerPackSticker{{}}})
	_, err := handle(context.Background(), functions.Call{Args: args, MediaIDs: []string{"a", "b"}})
	requireCode(t, err, wuphfpb.CallErrorCode_CALL_ERROR_CODE_INVALID_ARGUMENT)
}
