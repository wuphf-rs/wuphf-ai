package telegramconnector

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"sync"

	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// maxTopicTitle is the longest forum topic title Telegram takes, in UTF-16
// code units: the core shortens a longer name (plan 099).
const maxTopicTitle = 128

// TopicIcons is Telegram's default topic-icon set (plan 099): the custom
// emoji any account, or bot, may give a forum topic, by the plain emoji each
// stands for. The core names icons by emoji; this maps them to the ids
// Telegram takes. Read once the session starts; empty until then.
type TopicIcons struct {
	mu      sync.RWMutex
	byEmoji map[string]int64
}

func NewTopicIcons() *TopicIcons {
	return &TopicIcons{byEmoji: map[string]int64{}}
}

// stickerSetGetter reads a sticker set; *tg.Client is one.
type stickerSetGetter interface {
	MessagesGetStickerSet(ctx context.Context, request *tg.MessagesGetStickerSetRequest) (tg.MessagesStickerSetClass, error)
}

// Load reads the set from Telegram, replacing what was read before.
func (t *TopicIcons) Load(ctx context.Context, api stickerSetGetter) error {
	answer, err := api.MessagesGetStickerSet(ctx, &tg.MessagesGetStickerSetRequest{
		Stickerset: &tg.InputStickerSetEmojiDefaultTopicIcons{},
	})
	if err != nil {
		return fmt.Errorf("read Telegram's topic icons: %w", err)
	}
	set, ok := answer.(*tg.MessagesStickerSet)
	if !ok {
		return fmt.Errorf("read Telegram's topic icons: unexpected %T", answer)
	}
	byEmoji := map[string]int64{}
	for _, pack := range set.Packs {
		if len(pack.Documents) > 0 && pack.Emoticon != "" {
			if _, seen := byEmoji[pack.Emoticon]; !seen {
				byEmoji[pack.Emoticon] = pack.Documents[0]
			}
		}
	}
	// A pack-less set still names each icon on its document.
	for _, document := range set.Documents {
		doc, ok := document.(*tg.Document)
		if !ok {
			continue
		}
		for _, attribute := range doc.Attributes {
			if emoji, ok := attribute.(*tg.DocumentAttributeCustomEmoji); ok && emoji.Alt != "" {
				if _, seen := byEmoji[emoji.Alt]; !seen {
					byEmoji[emoji.Alt] = doc.ID
				}
			}
		}
	}
	t.mu.Lock()
	t.byEmoji = byEmoji
	t.mu.Unlock()
	return nil
}

// Emoji is every icon of the set, sorted: what the connector reports to the
// core at registration.
func (t *TopicIcons) Emoji() []string {
	t.mu.RLock()
	defer t.mu.RUnlock()
	out := make([]string, 0, len(t.byEmoji))
	for emoji := range t.byEmoji {
		out = append(out, emoji)
	}
	slices.Sort(out)
	return out
}

// ID is the custom emoji id of icon; false when the set has none for it. A
// variation selector on either side does not matter ("❤" and "❤️").
func (t *TopicIcons) ID(icon string) (int64, bool) {
	t.mu.RLock()
	defer t.mu.RUnlock()
	if id, ok := t.byEmoji[icon]; ok {
		return id, true
	}
	bare := withoutSelectors(icon)
	for emoji, id := range t.byEmoji {
		if withoutSelectors(emoji) == bare {
			return id, true
		}
	}
	return 0, false
}

// chatName is a Telegram chat's name as parts (plan 099): its title (a
// person's full name), its kind, and a person's handle. Nil when the update
// carried nothing to name it by.
func chatName(entities tg.Entities, peer tg.PeerClass) *wuphfpb.ChatName {
	title := chatTitle(entities, peer)
	if title == "" {
		return nil
	}
	name := &wuphfpb.ChatName{Kind: wuphfpb.ChatKind_CHAT_KIND_GROUP, Title: title}
	switch value := peer.(type) {
	case *tg.PeerUser:
		name.Kind = wuphfpb.ChatKind_CHAT_KIND_DIRECT
		if user, ok := entities.Users[value.UserID]; ok {
			name.Username = user.Username
		}
	case *tg.PeerChannel:
		if channel, ok := entities.Channels[value.ChannelID]; ok && channel.Broadcast {
			name.Kind = wuphfpb.ChatKind_CHAT_KIND_CHANNEL
		}
	}
	return name
}

// withoutSelectors is emoji without its variation selectors (U+FE0E, U+FE0F).
func withoutSelectors(emoji string) string {
	return strings.NewReplacer("️", "", "︎", "").Replace(emoji)
}
