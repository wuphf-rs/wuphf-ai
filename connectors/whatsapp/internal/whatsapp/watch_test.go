package whatsappconnector

import (
	"context"
	"testing"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// subscriptions records the chats the watch subscribed to.
type subscriptions struct{ chats []string }

func (s *subscriptions) SubscribePresence(_ context.Context, chat types.JID) error {
	s.chats = append(s.chats, chat.String())
	return nil
}

var (
	alice  = types.NewJID("15550001", types.DefaultUserServer)
	family = types.NewJID("120363001", types.GroupServer)
)

// Plan 087 phase 4c: a direct chat is subscribed to once while watched, a
// group never; a watch ends after its time.
func TestAWatchSubscribesADirectChatOnceAndEnds(t *testing.T) {
	subscribed := &subscriptions{}
	watch := newTypingWatch(subscribed, zerolog.Nop())
	now := time.Unix(1000, 0)
	watch.now = func() time.Time { return now }

	watch.watch(context.Background(), alice.String(), alice, time.Minute)
	watch.watch(context.Background(), alice.String(), alice, time.Minute)
	watch.watch(context.Background(), family.String(), family, time.Minute)
	watch.watch(context.Background(), "off", alice, 0)
	if len(subscribed.chats) != 1 || subscribed.chats[0] != alice.String() {
		t.Fatalf("subscribed %v, want alice once", subscribed.chats)
	}
	if !watch.watching(alice.String()) || !watch.watching(family.String()) || watch.watching("off") {
		t.Fatal("the watched chats are not the ones asked for")
	}

	now = now.Add(2 * time.Minute)
	if watch.watching(alice.String()) {
		t.Fatal("the watch outlived its time")
	}
	// Watched again after it ended: subscribed again.
	watch.watch(context.Background(), alice.String(), alice, time.Minute)
	if len(subscribed.chats) != 2 {
		t.Fatalf("subscribed %v, want alice again", subscribed.chats)
	}
}

// Only a watched chat's typing is reported: composing as typing (recording
// for a voice message), paused as stopped.
func TestTypingIsReportedOnlyForAWatchedChat(t *testing.T) {
	inputs := make(chan *wuphfpb.ClientFrame, 4)
	watch := newTypingWatch(&subscriptions{}, zerolog.Nop())
	normalizer := NewNormalizer(inputs, MediaCodec{}, nil, nil, nil, nil).WithTypingWatch(watch)
	presence := func(chat types.JID, state types.ChatPresence, media types.ChatPresenceMedia) *events.ChatPresence {
		return &events.ChatPresence{
			MessageSource: types.MessageSource{Chat: chat, Sender: alice, IsGroup: chat.Server == types.GroupServer},
			State:         state,
			Media:         media,
		}
	}
	ctx := context.Background()

	if err := normalizer.HandleChatPresence(ctx, presence(family, types.ChatPresenceComposing, "")); err != nil || len(inputs) != 0 {
		t.Fatalf("an unwatched chat's typing: %v, %d frames", err, len(inputs))
	}
	watch.watch(ctx, family.String(), family, time.Minute)
	for _, tc := range []struct {
		state    types.ChatPresence
		media    types.ChatPresenceMedia
		activity wuphfpb.ChatActivity
	}{
		{types.ChatPresenceComposing, types.ChatPresenceMediaText, wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING},
		{types.ChatPresenceComposing, types.ChatPresenceMediaAudio, wuphfpb.ChatActivity_CHAT_ACTIVITY_RECORDING},
		{types.ChatPresencePaused, "", wuphfpb.ChatActivity_CHAT_ACTIVITY_STOPPED},
	} {
		if err := normalizer.HandleChatPresence(ctx, presence(family, tc.state, tc.media)); err != nil {
			t.Fatal(err)
		}
		event := (<-inputs).GetChatPresence()
		if event.GetChatId() != family.String() || event.GetActor() != alice.String() || event.GetActivity() != tc.activity {
			t.Fatalf("%s/%s reported as %v", tc.state, tc.media, event)
		}
	}
}
