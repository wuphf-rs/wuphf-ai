package convert

import (
	"bytes"
	"context"
	"encoding/json"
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
