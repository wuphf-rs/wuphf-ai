package telegramconnector

import (
	"context"
	"slices"
	"testing"

	"github.com/gotd/td/tg"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// iconSet answers the topic-icon set request with a fixed set.
type iconSet struct{ set *tg.MessagesStickerSet }

func (i iconSet) MessagesGetStickerSet(_ context.Context, request *tg.MessagesGetStickerSetRequest) (tg.MessagesStickerSetClass, error) {
	if _, ok := request.Stickerset.(*tg.InputStickerSetEmojiDefaultTopicIcons); !ok {
		panic("not the topic-icon set")
	}
	return i.set, nil
}

func loadedIcons(t *testing.T) *TopicIcons {
	t.Helper()
	icons := NewTopicIcons()
	err := icons.Load(context.Background(), iconSet{set: &tg.MessagesStickerSet{
		Packs: []tg.StickerPack{
			{Emoticon: "📰", Documents: []int64{11}},
			{Emoticon: "❤️", Documents: []int64{12}},
		},
		Documents: []tg.DocumentClass{
			&tg.Document{ID: 13, Attributes: []tg.DocumentAttributeClass{&tg.DocumentAttributeCustomEmoji{Alt: "💡"}}},
		},
	}})
	if err != nil {
		t.Fatal(err)
	}
	return icons
}

// Plan 099: the set's icons, by emoji, from its packs and its documents; a
// variation selector does not matter.
func TestTopicIconsAreReadFromTelegramsSet(t *testing.T) {
	t.Parallel()
	icons := loadedIcons(t)
	if got := icons.Emoji(); !slices.Equal(got, []string{"❤️", "💡", "📰"}) {
		t.Fatalf("Emoji() = %q", got)
	}
	for icon, want := range map[string]int64{"📰": 11, "❤": 12, "❤️": 12, "💡": 13} {
		if got, ok := icons.ID(icon); !ok || got != want {
			t.Errorf("ID(%q) = %d, %v; want %d", icon, got, ok, want)
		}
	}
	if _, ok := icons.ID("🦄"); ok {
		t.Fatal("an icon outside the set has an id")
	}
}

func TestATopicIsCreatedWithItsIcon(t *testing.T) {
	icons := loadedIcons(t)
	for icon, want := range map[string]int64{"📰": 11, "🦄": 0, "": 0} {
		api := &recordingAPI{}
		dispatch := note("ℹ️ [G] Family")
		dispatch.TargetThreadId = nil
		dispatch.ProvisionThread = &wuphfpb.ProvisionThread{Container: "telegram:chat:42", Title: "[G] Family"}
		if icon != "" {
			dispatch.ProvisionThread.Icon = &icon
		}
		if _, _, err := noteSender(api).WithTopicIcons(icons).SendMessage(context.Background(), dispatch); err != nil {
			t.Fatal(err)
		}
		topics := sent[*tg.MessagesCreateForumTopicRequest](api)
		if len(topics) != 1 {
			t.Fatalf("%q: topics %#v", icon, topics)
		}
		got, set := topics[0].GetIconEmojiID()
		if got != want || set != (want != 0) {
			t.Errorf("%q: icon %d (set %v), want %d", icon, got, set, want)
		}
	}
}

// A rename sets the icon, clears it when empty, and leaves it when the
// dispatch names none (stored before plan 099) or Telegram has no such icon.
func TestARenameSetsOrClearsTheIcon(t *testing.T) {
	icons := loadedIcons(t)
	icon := func(value string) *string { return &value }
	for _, tc := range []struct {
		icon *string
		want int64
		set  bool
	}{
		{icon("📰"), 11, true},
		{icon(""), 0, true},
		{nil, 0, false},
		{icon("🦄"), 0, false},
	} {
		api := &recordingAPI{}
		sender := noteSender(api).WithTopicIcons(icons)
		if _, err := sender.RetitleThread(context.Background(), &wuphfpb.MessageRetitleDispatch{
			TargetChatId:   "telegram:chat:5",
			TargetThreadId: "777",
			Title:          "👥 Family",
			Icon:           tc.icon,
		}); err != nil {
			t.Fatal(err)
		}
		edits := sent[*tg.MessagesEditForumTopicRequest](api)
		if len(edits) != 1 || edits[0].Title != "👥 Family" {
			t.Fatalf("edits %#v", edits)
		}
		got, set := edits[0].GetIconEmojiID()
		if got != tc.want || set != tc.set {
			t.Errorf("icon %v: got %d (set %v), want %d (set %v)", tc.icon, got, set, tc.want, tc.set)
		}
	}
}

func TestATelegramChatIsNamedByItsKind(t *testing.T) {
	t.Parallel()
	entities := tg.Entities{
		Users:    map[int64]*tg.User{1: {ID: 1, FirstName: "Pam", Username: "pam"}},
		Channels: map[int64]*tg.Channel{2: {ID: 2, Title: "News", Broadcast: true}, 3: {ID: 3, Title: "Crew", Megagroup: true}},
		Chats:    map[int64]*tg.Chat{4: {ID: 4, Title: "Family"}},
	}
	for _, tc := range []struct {
		peer     tg.PeerClass
		kind     wuphfpb.ChatKind
		title    string
		username string
	}{
		{&tg.PeerUser{UserID: 1}, wuphfpb.ChatKind_CHAT_KIND_DIRECT, "Pam", "pam"},
		{&tg.PeerChannel{ChannelID: 2}, wuphfpb.ChatKind_CHAT_KIND_CHANNEL, "News", ""},
		{&tg.PeerChannel{ChannelID: 3}, wuphfpb.ChatKind_CHAT_KIND_GROUP, "Crew", ""},
		{&tg.PeerChat{ChatID: 4}, wuphfpb.ChatKind_CHAT_KIND_GROUP, "Family", ""},
	} {
		name := chatName(entities, tc.peer)
		if name.GetKind() != tc.kind || name.GetTitle() != tc.title || name.GetUsername() != tc.username {
			t.Errorf("%v: %v", tc.peer, name)
		}
	}
	if chatName(entities, &tg.PeerChat{ChatID: 9}) != nil {
		t.Fatal("an unknown chat is named")
	}
}
