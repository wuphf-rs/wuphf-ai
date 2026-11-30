package telegramconnector

import (
	"context"
	"errors"
	"fmt"
	"strconv"
	"time"

	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// packCommand, sent as a reply to a sticker, sends the sticker's whole set to
// the chat this one mirrors (plan 090). The command is not mirrored itself.
const packCommand = "pack"

// packTimeout bounds reading a set and downloading its stickers (at most 120).
const packTimeout = 3 * time.Minute

// stickerSetAPI is the part of the Telegram API a pack is read with;
// *tg.Client satisfies it.
type stickerSetAPI interface {
	messageReader
	MessagesGetStickerSet(ctx context.Context, request *tg.MessagesGetStickerSetRequest) (tg.MessagesStickerSetClass, error)
}

// documentStore downloads a document into the core; MediaCodec satisfies it.
type documentStore interface {
	Document(ctx context.Context, document *tg.Document, emojis []string) (*wuphfpb.Attachment, error)
}

// StickerPacks reads the sticker set a `/pack` replies to.
type StickerPacks struct {
	// api is set before the client runs, so before any update arrives.
	api    stickerSetAPI
	peers  inputPeers
	media  documentStore
	logger zerolog.Logger
}

// inputPeers resolves a chat id to the peer requests name it by;
// *PeerCache satisfies it.
type inputPeers interface {
	InputPeer(ctx context.Context, chatID string) (tg.InputPeerClass, error)
}

func NewStickerPacks(peers inputPeers, media documentStore, logger zerolog.Logger) *StickerPacks {
	return &StickerPacks{peers: peers, media: media, logger: logger}
}

// SetAPI sets the client the sets are read with.
func (p *StickerPacks) SetAPI(api stickerSetAPI) { p.api = api }

// errNotASticker is a `/pack` that replies to something other than a sticker
// of a set.
var errNotASticker = errors.New("the replied message is not a sticker of a set")

// isPackCommand says whether message asks for a pack: `/pack` replying to a
// message.
func isPackCommand(message *tg.Message) bool {
	if _, ok := matchCommand(message.Message, packCommand, nil); !ok {
		return false
	}
	_, replies := replyMessageID(message)
	return replies
}

// pack reads the set of the sticker message replies to and stores its
// stickers in the core. It returns the pack, its stickers in order and the
// text a target that cannot send packs shows.
func (p *StickerPacks) pack(ctx context.Context, message *tg.Message) (*wuphfpb.StickerPack, []*wuphfpb.Attachment, string, error) {
	if p.api == nil {
		return nil, nil, "", errors.New("no Telegram client yet")
	}
	ctx, cancel := context.WithTimeout(ctx, packTimeout)
	defer cancel()
	replyID, _ := replyMessageID(message)
	peer, err := p.peers.InputPeer(ctx, formatPeer(message.PeerID))
	if err != nil {
		return nil, nil, "", fmt.Errorf("resolve the chat: %w", err)
	}
	replied, err := fetchMessage(ctx, p.api, peer, replyID)
	if err != nil {
		return nil, nil, "", fmt.Errorf("read the replied message: %w", err)
	}
	input, err := stickerSetOf(replied)
	if err != nil {
		return nil, nil, "", err
	}
	result, err := p.api.MessagesGetStickerSet(ctx, &tg.MessagesGetStickerSetRequest{Stickerset: input})
	if err != nil {
		return nil, nil, "", fmt.Errorf("read the sticker set: %w", err)
	}
	set, ok := result.(*tg.MessagesStickerSet)
	if !ok {
		return nil, nil, "", errors.New("Telegram returned no sticker set")
	}
	if set.Set.Emojis {
		return nil, nil, "", errors.New("a custom emoji set is not a sticker pack")
	}
	emojis := setEmojis(set)
	stickers := make([]*wuphfpb.Attachment, 0, len(set.Documents))
	for _, class := range set.Documents {
		document, ok := class.AsNotEmpty()
		if !ok {
			continue
		}
		attachment, err := p.media.Document(ctx, document, emojis(document))
		if err != nil {
			return nil, nil, "", fmt.Errorf("store sticker %d of %q: %w", len(stickers)+1, set.Set.Title, err)
		}
		stickers = append(stickers, attachment)
	}
	if len(stickers) == 0 {
		return nil, nil, "", fmt.Errorf("the set %q has no stickers", set.Set.Title)
	}
	pack := &wuphfpb.StickerPack{
		PackId: strconv.FormatInt(set.Set.ID, 10),
		Title:  set.Set.Title,
	}
	text := "Sticker pack: " + set.Set.Title
	if set.Set.ShortName != "" {
		link := "https://t.me/addstickers/" + set.Set.ShortName
		pack.Url = &link
		text += "\n" + link
	}
	return pack, stickers, text, nil
}

// stickerSetOf is the set of the sticker message carries.
func stickerSetOf(message *tg.Message) (tg.InputStickerSetClass, error) {
	media, ok := message.Media.(*tg.MessageMediaDocument)
	if !ok {
		return nil, errNotASticker
	}
	document, ok := media.Document.(*tg.Document)
	if !ok {
		return nil, errNotASticker
	}
	for _, attribute := range document.Attributes {
		sticker, ok := attribute.(*tg.DocumentAttributeSticker)
		if !ok {
			continue
		}
		if _, empty := sticker.Stickerset.(*tg.InputStickerSetEmpty); empty || sticker.Stickerset == nil {
			return nil, errNotASticker
		}
		return sticker.Stickerset, nil
	}
	return nil, errNotASticker
}

// setEmojis names each sticker's emojis: the set's emoji packs, else the
// sticker's own alt emoji.
func setEmojis(set *tg.MessagesStickerSet) func(*tg.Document) []string {
	byDocument := map[int64][]string{}
	for _, pack := range set.Packs {
		for _, id := range pack.Documents {
			byDocument[id] = append(byDocument[id], pack.Emoticon)
		}
	}
	return func(document *tg.Document) []string {
		if emojis := byDocument[document.ID]; len(emojis) > 0 {
			return emojis
		}
		for _, attribute := range document.Attributes {
			if sticker, ok := attribute.(*tg.DocumentAttributeSticker); ok && sticker.Alt != "" {
				return []string{sticker.Alt}
			}
		}
		return nil
	}
}
