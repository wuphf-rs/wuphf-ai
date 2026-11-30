package whatsappconnector

import (
	"archive/zip"
	"bytes"
	"context"
	"errors"
	"fmt"
	"slices"
	"testing"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	"github.com/wuphf-rs/wuphf-ai/connectors/whatsapp/internal/config"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
)

// packClient records every send and upload.
type packClient struct {
	stubSendClient
	sends         []*waE2E.Message
	uploads       []whatsmeow.MediaType
	zips          [][]byte
	thumbnailKeys []string
}

func (c *packClient) SendMessage(_ context.Context, _ types.JID, message *waE2E.Message, _ ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error) {
	c.sends = append(c.sends, message)
	return whatsmeow.SendResponse{ID: types.MessageID(fmt.Sprintf("pack-%d", len(c.sends)))}, nil
}

func (c *packClient) Upload(_ context.Context, data []byte, media whatsmeow.MediaType) (whatsmeow.UploadResponse, error) {
	c.uploads = append(c.uploads, media)
	c.zips = append(c.zips, data)
	return whatsmeow.UploadResponse{DirectPath: "/pack", MediaKey: []byte("key"), FileLength: uint64(len(data))}, nil
}

func (c *packClient) UploadWithMediaKey(_ context.Context, data []byte, media whatsmeow.MediaType, key []byte) (whatsmeow.UploadResponse, error) {
	c.uploads = append(c.uploads, media)
	c.thumbnailKeys = append(c.thumbnailKeys, string(key))
	return whatsmeow.UploadResponse{DirectPath: "/thumb", MediaKey: key, FileLength: uint64(len(data))}, nil
}

// stubPacks makes every sticker a tiny WebP and records each call.
type stubPacks struct {
	calls [][]functions.PackSticker
	err   error
}

func (p *stubPacks) Prepare(_ context.Context, stickers []functions.PackSticker) (functions.PreparedPack, error) {
	p.calls = append(p.calls, stickers)
	if p.err != nil {
		return functions.PreparedPack{}, p.err
	}
	pack := functions.PreparedPack{Cover: []byte("cover"), Thumbnail: []byte("jpeg")}
	for i := range stickers {
		pack.Stickers = append(pack.Stickers, functions.PreparedSticker{Index: i, WebP: []byte(fmt.Sprintf("webp %d", i))})
	}
	return pack, nil
}

func packDispatch(count int) *wuphfpb.MessageCreateDispatch {
	text := "Sticker pack: Cats"
	dispatch := &wuphfpb.MessageCreateDispatch{
		TargetChatId: "123@s.whatsapp.net",
		Text:         &text,
		StickerPack:  &wuphfpb.StickerPack{PackId: "42", Title: "Cats"},
	}
	for i := range count {
		dispatch.Attachments = append(dispatch.Attachments, &wuphfpb.Attachment{
			MediaId:  fmt.Sprintf("s%d", i),
			Kind:     wuphfpb.Attachment_KIND_STICKER,
			MimeType: ptr("application/x-tgsticker"),
			Emojis:   []string{"😺"},
		})
	}
	return dispatch
}

func ptr(value string) *string { return &value }

func packSender(client *packClient, packs PackPreparer) Sender {
	sender := NewSender(client, &stubBroker{bytes: []byte("data")}, stubConverter{}, staticAddressing{}, liveRendering(config.RenderingOptions{}))
	if packs != nil {
		sender = sender.WithStickerPacks(packs)
	}
	return sender
}

func TestAStickerPackGoesAsInstallablePacksOfSixty(t *testing.T) {
	t.Parallel()
	client, packs := &packClient{}, &stubPacks{}
	id, _, err := packSender(client, packs).SendMessage(context.Background(), packDispatch(61))
	if err != nil {
		t.Fatal(err)
	}
	if id != "pack-1" || len(packs.calls) != 2 || len(packs.calls[0]) != 60 || packs.calls[1][0].MediaID != "s60" {
		t.Fatalf("id %q, calls %d", id, len(packs.calls))
	}
	wantUploads := []whatsmeow.MediaType{
		whatsmeow.MediaStickerPack, whatsmeow.MediaStickerPackThumbnail,
		whatsmeow.MediaStickerPack, whatsmeow.MediaStickerPackThumbnail,
	}
	if len(client.sends) != 2 || !slices.Equal(client.uploads, wantUploads) {
		t.Fatalf("sends %d, uploads %v", len(client.sends), client.uploads)
	}
	// Each thumbnail goes up under its zip's key.
	if !slices.Equal(client.thumbnailKeys, []string{"key", "key"}) {
		t.Fatalf("thumbnail keys %v", client.thumbnailKeys)
	}
	first := client.sends[0].GetStickerPackMessage()
	if first.GetName() != "Cats (1/2)" || len(first.GetStickers()) != 60 || first.GetPublisher() == "" {
		t.Fatalf("first pack %v", first)
	}
	if !slices.Equal(first.GetStickers()[0].GetEmojis(), []string{"😺"}) || first.GetDirectPath() != "/pack" {
		t.Fatalf("first sticker %v", first.GetStickers()[0])
	}
	if first.GetThumbnailDirectPath() != "/thumb" {
		t.Fatalf("thumbnail %q", first.GetThumbnailDirectPath())
	}
	second := client.sends[1].GetStickerPackMessage()
	if second.GetName() != "Cats (2/2)" || second.GetStickerPackID() == first.GetStickerPackID() {
		t.Fatalf("second pack %v", second)
	}
	// The zip: the cover under the pack id, then each sticker.
	archive, err := zip.NewReader(bytes.NewReader(client.zips[1]), int64(len(client.zips[1])))
	if err != nil {
		t.Fatal(err)
	}
	if len(archive.File) != 2 || archive.File[0].Name != second.GetTrayIconFileName() || archive.File[0].Method != zip.Store ||
		archive.File[1].Name != second.GetStickers()[0].GetFileName() {
		t.Fatalf("zip %v", archive.File)
	}
}

func TestAPackThatCannotBeMadeReadyIsRefused(t *testing.T) {
	t.Parallel()
	for name, packs := range map[string]PackPreparer{
		"no provider":     &stubPacks{err: errors.New("no provider serves media.sticker_pack")},
		"no pack support": nil,
	} {
		_, _, err := packSender(&packClient{}, packs).SendMessage(context.Background(), packDispatch(3))
		var permanent coreclient.PermanentError
		if !errors.As(err, &permanent) {
			t.Errorf("%s: err = %v, want permanent", name, err)
		}
	}
}

func TestAPackPartHasTheSameIDAsWhatsappRustGives(t *testing.T) {
	t.Parallel()
	// whatsapp-rust's sticker_pack::part_pack_id("42", 0, 2) gives the same.
	const want = "16adb791-a00d-59f7-acf0-d450ea926545"
	if id := partPackID("42", 0, 2); id != want || partPackID("42", 1, 2) == want {
		t.Fatalf("id %q, want %q", id, want)
	}
}

func TestAPackInADisappearingChatDisappears(t *testing.T) {
	t.Parallel()
	message := withDisappearing(&waE2E.Message{StickerPackMessage: &waE2E.StickerPackMessage{}}, &wuphfpb.DisappearingTimer{Seconds: 86400})
	if message.GetStickerPackMessage().GetContextInfo().GetExpiration() != 86400 {
		t.Fatal("the pack carries no timer")
	}
}
