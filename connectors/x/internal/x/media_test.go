package xconnector

import (
	"bytes"
	"context"
	"errors"
	"image"
	"image/png"
	"io"
	"strings"
	"testing"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// fakeX stands in for X's encrypted media: media holds what each hash key
// decrypts to; uploads records what was sent, by message id.
type fakeX struct {
	media     map[string][]byte
	uploads   map[string][][]byte
	tooLarge  bool
	downloads []string // "conversation hash keyVersion"
}

func (f *fakeX) DownloadXChatMedia(_ context.Context, conv, hash, keyVersion string, _ *crypto.AttachmentKeyInfo, into io.Writer) (int, error) {
	f.downloads = append(f.downloads, conv+" "+hash+" "+keyVersion)
	data, ok := f.media[hash]
	if !ok {
		return 0, errors.New("no such media")
	}
	n, err := into.Write(data)
	return n, err
}

func (f *fakeX) UploadXChatMedia(_ context.Context, _, messageID string, data []byte, _ time.Duration) (*twittermeow.XChatMediaUploadResult, error) {
	if f.tooLarge {
		return nil, twittermeow.ErrXChatMediaSizeUnsupported
	}
	if f.uploads == nil {
		f.uploads = map[string][][]byte{}
	}
	f.uploads[messageID] = append(f.uploads[messageID], data)
	return &twittermeow.XChatMediaUploadResult{MediaHashKey: "hash-" + messageID}, nil
}

// fakeCore stands in for the core's media store.
type fakeCore struct {
	stored   map[string][]byte
	uploaded []*wuphfpb.MediaMetadata
}

func (f *fakeCore) Upload(_ context.Context, metadata *wuphfpb.MediaMetadata, data []byte) (*wuphfpb.Attachment, error) {
	f.uploaded = append(f.uploaded, metadata)
	return &wuphfpb.Attachment{MediaId: "m" + string(rune('0'+len(f.uploaded))), Kind: metadata.GetKind(), MimeType: metadata.MimeType, Animated: metadata.GetAnimated()}, nil
}

func (f *fakeCore) Download(_ context.Context, id string) ([]byte, error) {
	data, ok := f.stored[id]
	if !ok {
		return nil, errors.New("no such media")
	}
	return data, nil
}

// fakeConvert converts by prefixing the target, or fails.
type fakeConvert struct {
	fail    bool
	targets []string
}

func (f *fakeConvert) Convert(_ context.Context, id, _, _, target string) ([]byte, error) {
	f.targets = append(f.targets, target)
	if f.fail {
		return nil, errors.New("no provider")
	}
	return []byte(target + ":" + id), nil
}

func pngBytes(t *testing.T, w, h int) []byte {
	t.Helper()
	var buf bytes.Buffer
	if err := png.Encode(&buf, image.NewRGBA(image.Rect(0, 0, w, h))); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func TestClassify(t *testing.T) {
	for _, tc := range []struct {
		att  types.Attachment
		kind wuphfpb.Attachment_Kind
		mime string
		anim bool
	}{
		{types.Attachment{Photo: &types.AttachmentInfo{}}, wuphfpb.Attachment_KIND_IMAGE, "image/jpeg", false},
		{types.Attachment{AnimatedGif: &types.AttachmentInfo{}}, wuphfpb.Attachment_KIND_VIDEO, "image/gif", true},
		{types.Attachment{Video: &types.AttachmentInfo{AudioOnly: true}}, wuphfpb.Attachment_KIND_AUDIO, "audio/mp4", false},
		{types.Attachment{Video: &types.AttachmentInfo{}}, wuphfpb.Attachment_KIND_VIDEO, "video/mp4", false},
		{types.Attachment{File: &types.AttachmentInfo{Filename: "notes.pdf"}}, wuphfpb.Attachment_KIND_FILE, "application/pdf", false},
	} {
		_, kind, ok := classify(&tc.att)
		if !ok || kind.kind != tc.kind || kind.mime != tc.mime || kind.animated != tc.anim {
			t.Errorf("classify(%+v) = %+v, %v", tc.att, kind, ok)
		}
	}
	if _, _, ok := classify(&types.Attachment{Card: &types.AttachmentCard{}}); ok {
		t.Error("a link card is not media")
	}
}

func TestInboundStoresDecryptedMediaAndNotesFailures(t *testing.T) {
	x := &fakeX{media: map[string][]byte{"h1": []byte("jpeg bytes"), "h2": []byte("voice")}}
	core := &fakeCore{}
	codec := NewMediaCodec(x, core, nil, zerolog.Nop())
	msg := message("1-2", "900", "2", "")
	msg.MessageData.ConversationKeyVersion = "kv1"
	msg.MessageData.Attachments = []*types.Attachment{
		{Photo: &types.AttachmentInfo{MediaHashKey: "h1"}},
		{Video: &types.AttachmentInfo{MediaHashKey: "h2", AudioOnly: true}},
		{Video: &types.AttachmentInfo{MediaHashKey: "missing"}},
		{Photo: &types.AttachmentInfo{}}, // legacy: no hash key
	}
	attachments, notes := codec.Inbound(context.Background(), msg)
	if len(attachments) != 2 || len(notes) != 2 {
		t.Fatalf("attachments %v, notes %v", attachments, notes)
	}
	if x.downloads[0] != "1-2 h1 kv1" {
		t.Fatalf("downloaded %v (conversation, hash key, key version)", x.downloads)
	}
	if core.uploaded[0].GetKind() != wuphfpb.Attachment_KIND_IMAGE || core.uploaded[1].GetKind() != wuphfpb.Attachment_KIND_AUDIO ||
		core.uploaded[1].GetMimeType() != "audio/mp4" || core.uploaded[0].GetSizeBytes() != uint64(len("jpeg bytes")) {
		t.Fatalf("uploaded %v", core.uploaded)
	}
	if !strings.Contains(notes[0], "video") || !strings.Contains(notes[1], "photo") {
		t.Fatalf("notes %v", notes)
	}
}

func TestOutboundSendsImagesAsTheyAreWithTheirSize(t *testing.T) {
	x := &fakeX{}
	core := &fakeCore{stored: map[string][]byte{"img": pngBytes(t, 40, 30)}}
	codec := NewMediaCodec(x, core, &fakeConvert{}, zerolog.Nop())
	media, notes, err := codec.Outbound(context.Background(), "1-2", "msg-1", []*wuphfpb.Attachment{
		{MediaId: "img", Kind: wuphfpb.Attachment_KIND_IMAGE, MimeType: ptr("image/png"), FileName: ptr("a.png")},
	})
	if err != nil || len(notes) != 0 || len(media) != 1 {
		t.Fatalf("media %v, notes %v, err %v", media, notes, err)
	}
	m := media[0].Media
	if *m.Type != int32(payload.MediaTypeImage) || *m.MediaHashKey != "hash-msg-1" || *m.Filename != "a.png" ||
		*m.Dimensions.Width != 40 || *m.Dimensions.Height != 30 {
		t.Fatalf("attachment %+v", m)
	}
	if len(x.uploads["msg-1"]) != 1 {
		t.Fatal("the media is uploaded for the message's own id")
	}
}

func TestOutboundConvertsVoiceNotesAndGIFs(t *testing.T) {
	x := &fakeX{}
	core := &fakeCore{stored: map[string][]byte{"voice": []byte("ogg"), "anim": []byte("mp4"), "song": []byte("mp3")}}
	convert := &fakeConvert{}
	codec := NewMediaCodec(x, core, convert, zerolog.Nop())
	media, notes, err := codec.Outbound(context.Background(), "1-2", "msg-2", []*wuphfpb.Attachment{
		{MediaId: "voice", Kind: wuphfpb.Attachment_KIND_AUDIO, MimeType: ptr("audio/ogg")},
		{MediaId: "anim", Kind: wuphfpb.Attachment_KIND_VIDEO, MimeType: ptr("video/mp4"), Animated: true},
		{MediaId: "song", Kind: wuphfpb.Attachment_KIND_AUDIO, MimeType: ptr("audio/mpeg"), FileName: ptr("song.mp3")},
	})
	if err != nil || len(notes) != 0 || len(media) != 3 {
		t.Fatalf("media %v, notes %v, err %v", media, notes, err)
	}
	if strings.Join(convert.targets, ",") != "audio/mp4,image/gif" {
		t.Fatalf("converted to %v", convert.targets)
	}
	want := []payload.MediaType{payload.MediaTypeAudio, payload.MediaTypeGif, payload.MediaTypeFile}
	for i, w := range want {
		if *media[i].Media.Type != int32(w) {
			t.Errorf("medium %d sent as %d, want %d", i, *media[i].Media.Type, w)
		}
	}
	if string(x.uploads["msg-2"][0]) != "audio/mp4:voice" {
		t.Fatalf("the voice note's converted bytes are sent, got %q", x.uploads["msg-2"][0])
	}
}

func TestOutboundWithoutAConverterFallsBack(t *testing.T) {
	x := &fakeX{}
	core := &fakeCore{stored: map[string][]byte{"voice": []byte("ogg"), "anim": []byte("mp4")}}
	codec := NewMediaCodec(x, core, &fakeConvert{fail: true}, zerolog.Nop())
	media, notes, err := codec.Outbound(context.Background(), "1-2", "msg-3", []*wuphfpb.Attachment{
		{MediaId: "voice", Kind: wuphfpb.Attachment_KIND_AUDIO, MimeType: ptr("audio/ogg")},
		{MediaId: "anim", Kind: wuphfpb.Attachment_KIND_VIDEO, MimeType: ptr("video/mp4"), Animated: true},
	})
	if err != nil {
		t.Fatal(err)
	}
	// The GIF goes as a video; the voice note becomes a note.
	if len(media) != 1 || *media[0].Media.Type != int32(payload.MediaTypeVideo) {
		t.Fatalf("media %v", media)
	}
	if len(notes) != 1 || !strings.Contains(notes[0], "voice note") {
		t.Fatalf("notes %v", notes)
	}
}

func TestOutboundTooLargeIsANote(t *testing.T) {
	codec := NewMediaCodec(&fakeX{tooLarge: true}, &fakeCore{stored: map[string][]byte{"v": []byte("x")}}, nil, zerolog.Nop())
	media, notes, err := codec.Outbound(context.Background(), "1-2", "m", []*wuphfpb.Attachment{
		{MediaId: "v", Kind: wuphfpb.Attachment_KIND_VIDEO, FileName: ptr("big.mp4")},
	})
	if err != nil || len(media) != 0 || len(notes) != 1 || !strings.Contains(notes[0], "big.mp4 is too large") {
		t.Fatalf("media %v, notes %v, err %v", media, notes, err)
	}
	if _, _, err := codec.Outbound(context.Background(), "1-2", "m", []*wuphfpb.Attachment{{MediaId: "gone"}}); err == nil {
		t.Fatal("media the core cannot give is a failure worth retrying")
	}
}

func TestIsVoiceNote(t *testing.T) {
	for _, tc := range []struct {
		mime, name string
		want       bool
	}{
		{"audio/ogg", "", true},
		{"audio/ogg; codecs=opus", "", true},
		{"", "voice.oga", true},
		{"audio/mpeg", "song.mp3", false},
		{"audio/mp4", "", false},
	} {
		if got := isVoiceNote(tc.mime, tc.name); got != tc.want {
			t.Errorf("isVoiceNote(%q, %q) = %v", tc.mime, tc.name, got)
		}
	}
}

type fakeOutbound struct {
	messageID string
	media     []*payload.MessageAttachment
	notes     []string
}

func (f *fakeOutbound) Outbound(_ context.Context, _, messageID string, _ []*wuphfpb.Attachment) ([]*payload.MessageAttachment, []string, error) {
	f.messageID = messageID
	return f.media, f.notes, nil
}

func TestSendCarriesMediaUnderItsMessageID(t *testing.T) {
	client := &fakeSendClient{response: sendResponse(t, "800")}
	hash := "h"
	outbound := &fakeOutbound{media: []*payload.MessageAttachment{{Media: &payload.MediaAttachment{MediaHashKey: &hash}}}}
	sender := NewSender(client, memoryReactions{}).WithMedia(outbound)
	id, _, err := sender.SendMessage(context.Background(), &wuphfpb.MessageCreateDispatch{
		TargetChatId: "1-2", Attachments: []*wuphfpb.Attachment{{MediaId: "m1"}},
	})
	if err != nil || id != "800" {
		t.Fatalf("SendMessage = %q, %v", id, err)
	}
	opts := client.sent[0]
	if opts.MessageID == "" || opts.MessageID != outbound.messageID || len(opts.Attachments) != 1 || opts.Text != "" {
		t.Fatalf("opts %+v (media-only, uploaded and sent under one message id)", opts)
	}
	outbound.media, outbound.notes = nil, []string{"🎤 A voice note X could not take"}
	if _, _, err := sender.SendMessage(context.Background(), &wuphfpb.MessageCreateDispatch{
		TargetChatId: "1-2", Attachments: []*wuphfpb.Attachment{{MediaId: "m2"}},
	}); err != nil || client.sent[1].Text != "🎤 A voice note X could not take" {
		t.Fatalf("a medium X cannot take goes as its note: %v, %q", err, client.sent[1].Text)
	}
}

func TestNormalizerBridgesMediaWithTheMessage(t *testing.T) {
	n, frames, _ := newTestNormalizer()
	x := &fakeX{media: map[string][]byte{"h1": []byte("jpeg")}}
	n.WithMedia(NewMediaCodec(x, &fakeCore{}, nil, zerolog.Nop()))
	msg := message("1-2", "901", "2", "")
	msg.MessageData.Attachments = []*types.Attachment{{Photo: &types.AttachmentInfo{MediaHashKey: "h1"}}}
	event := handle(t, n, frames, msg)[0].GetMessageCreate()
	if len(event.GetAttachments()) != 1 || event.Text != nil {
		t.Fatalf("a photo without text is reported as its attachment alone: %v", event)
	}
}
