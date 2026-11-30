package telegramconnector

import (
	"context"
	"errors"
	"slices"
	"testing"

	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// packAPI serves one replied message and one sticker set.
type packAPI struct {
	replied *tg.Message
	set     tg.MessagesStickerSetClass
	asked   []tg.InputStickerSetClass
}

func (a *packAPI) ChannelsGetMessages(context.Context, *tg.ChannelsGetMessagesRequest) (tg.MessagesMessagesClass, error) {
	return &tg.MessagesChannelMessages{Messages: []tg.MessageClass{a.replied}}, nil
}

func (a *packAPI) MessagesGetMessages(context.Context, []tg.InputMessageClass) (tg.MessagesMessagesClass, error) {
	return &tg.MessagesMessages{Messages: []tg.MessageClass{a.replied}}, nil
}

func (a *packAPI) MessagesGetStickerSet(_ context.Context, request *tg.MessagesGetStickerSetRequest) (tg.MessagesStickerSetClass, error) {
	a.asked = append(a.asked, request.Stickerset)
	return a.set, nil
}

// channelPeers names every chat as channel 99.
type channelPeers struct{}

func (channelPeers) InputPeer(context.Context, string) (tg.InputPeerClass, error) {
	return &tg.InputPeerChannel{ChannelID: 99, AccessHash: 1}, nil
}

// storedDocuments records the documents stored, in order.
type storedDocuments struct {
	ids    []int64
	emojis [][]string
}

func (s *storedDocuments) Document(_ context.Context, document *tg.Document, emojis []string) (*wuphfpb.Attachment, error) {
	s.ids = append(s.ids, document.ID)
	s.emojis = append(s.emojis, emojis)
	return &wuphfpb.Attachment{MediaId: "m" + string(rune('0'+len(s.ids))), Kind: wuphfpb.Attachment_KIND_STICKER, Emojis: emojis}, nil
}

var catsSet = &tg.InputStickerSetID{ID: 42, AccessHash: 7}

func setSticker(id int64, alt string) *tg.Document {
	return &tg.Document{ID: id, MimeType: "application/x-tgsticker", Attributes: []tg.DocumentAttributeClass{
		&tg.DocumentAttributeSticker{Alt: alt, Stickerset: catsSet},
	}}
}

// stickerMessage is message 7 of the forum: a sticker of catsSet.
func stickerMessage() *tg.Message {
	media := &tg.MessageMediaDocument{}
	media.SetDocument(setSticker(1, "😺"))
	message := &tg.Message{ID: 7, PeerID: &tg.PeerChannel{ChannelID: 99}}
	message.SetMedia(media)
	return message
}

func catsStickerSet() *tg.MessagesStickerSet {
	return &tg.MessagesStickerSet{
		Set: tg.StickerSet{ID: 42, Title: "Cats", ShortName: "cats"},
		Packs: []tg.StickerPack{
			{Emoticon: "😺", Documents: []int64{1}},
			{Emoticon: "🐱", Documents: []int64{1}},
		},
		Documents: []tg.DocumentClass{setSticker(1, "😺"), setSticker(2, "😿")},
	}
}

// packCommandMessage is `/pack` replying to message 7 in topic 3.
func packCommandMessage() *tg.Message {
	message := topicMessage(50, 3, 7)
	message.Message = "/pack"
	return message
}

func testPacks(api *packAPI, store *storedDocuments) *StickerPacks {
	packs := NewStickerPacks(channelPeers{}, store, zerolog.Nop())
	packs.SetAPI(api)
	return packs
}

func TestPackIsAReplyNamingTheCommand(t *testing.T) {
	t.Parallel()
	for text, want := range map[string]bool{"/pack": true, "/pack please": true, "/packs": false, "/pack@somebot": false, "pack": false} {
		message := packCommandMessage()
		message.Message = text
		if got := isPackCommand(message); got != want {
			t.Errorf("isPackCommand(%q) = %v, want %v", text, got, want)
		}
	}
	// Not a reply: the topic root alone.
	if isPackCommand(&tg.Message{Message: "/pack", PeerID: &tg.PeerChannel{ChannelID: 99}}) {
		t.Error("a /pack replying to nothing asked for a pack")
	}
}

func TestPackReadsTheWholeSetWithItsEmojis(t *testing.T) {
	t.Parallel()
	api := &packAPI{replied: stickerMessage(), set: catsStickerSet()}
	store := &storedDocuments{}
	pack, stickers, text, err := testPacks(api, store).pack(context.Background(), packCommandMessage())
	if err != nil {
		t.Fatal(err)
	}
	if len(api.asked) != 1 || api.asked[0] != catsSet {
		t.Fatalf("asked for %v", api.asked)
	}
	if pack.GetPackId() != "42" || pack.GetTitle() != "Cats" || pack.GetUrl() != "https://t.me/addstickers/cats" {
		t.Fatalf("pack = %+v", pack)
	}
	if text != "Sticker pack: Cats\nhttps://t.me/addstickers/cats" {
		t.Fatalf("text = %q", text)
	}
	if !slices.Equal(store.ids, []int64{1, 2}) || len(stickers) != 2 {
		t.Fatalf("stored %v", store.ids)
	}
	// The set's emoji packs, else the sticker's own alt.
	if !slices.Equal(store.emojis[0], []string{"😺", "🐱"}) || !slices.Equal(store.emojis[1], []string{"😿"}) {
		t.Fatalf("emojis %q", store.emojis)
	}
}

func TestPackRefusesWhatIsNotAStickerSet(t *testing.T) {
	t.Parallel()
	photo := &tg.Message{ID: 7, PeerID: &tg.PeerChannel{ChannelID: 99}}
	photo.SetMedia(&tg.MessageMediaPhoto{})
	if _, _, _, err := testPacks(&packAPI{replied: photo}, &storedDocuments{}).pack(context.Background(), packCommandMessage()); !errors.Is(err, errNotASticker) {
		t.Fatalf("a photo: err = %v", err)
	}
	emoji := catsStickerSet()
	emoji.Set.Emojis = true
	if _, _, _, err := testPacks(&packAPI{replied: stickerMessage(), set: emoji}, &storedDocuments{}).pack(context.Background(), packCommandMessage()); err == nil {
		t.Fatal("a custom emoji set made a pack")
	}
}

func TestPackCommandBecomesOnePackMessage(t *testing.T) {
	t.Parallel()
	api := &packAPI{replied: stickerMessage(), set: catsStickerSet()}
	normalizer := NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{}).
		WithStickerPacks(testPacks(api, &storedDocuments{}))
	event, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, packCommandMessage())
	if err != nil || !ok {
		t.Fatalf("normalize() = %v, %v", ok, err)
	}
	if event.GetStickerPack().GetTitle() != "Cats" || len(event.GetAttachments()) != 2 || event.GetThreadId() != "3" {
		t.Fatalf("event = %+v", event)
	}
	// The pack is the message: it quotes nothing.
	if event.ReplyToPlatformMessageId != nil || event.GetText() != "Sticker pack: Cats\nhttps://t.me/addstickers/cats" {
		t.Fatalf("reply %v, text %q", event.ReplyToPlatformMessageId, event.GetText())
	}

	// One that cannot be served is dropped, not mirrored as "/pack".
	photo := &tg.Message{ID: 7, PeerID: &tg.PeerChannel{ChannelID: 99}}
	photo.SetMedia(&tg.MessageMediaPhoto{})
	normalizer = NewNormalizer(NewPeerCache(), make(chan *wuphfpb.ClientFrame), MediaCodec{}).
		WithStickerPacks(testPacks(&packAPI{replied: photo}, &storedDocuments{}))
	if _, ok, err := normalizer.normalize(context.Background(), tg.Entities{}, packCommandMessage()); ok || err != nil {
		t.Fatalf("an unserved /pack: %v, %v", ok, err)
	}
}
