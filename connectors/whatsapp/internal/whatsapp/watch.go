package whatsappconnector

import (
	"context"
	"sync"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// Their typing in the mirror (plan 087 phase 4c). A send whose presence hint
// carries watch_ms starts watching its chat's typing for that long: a direct
// chat is subscribed to (WhatsApp tells a client a contact's typing only
// then; a group's comes to an online client unasked), and the chat's typing
// is reported to the core while the watch lasts. The core decides where it
// shows; the account is online for the same window (presence.go), without
// which WhatsApp sends none.

// presenceSubscriber is what the watch needs from the client;
// *whatsmeow.Client is one.
type presenceSubscriber interface {
	SubscribePresence(context.Context, types.JID) error
}

// typingWatch is the chats whose typing is reported, each until a time.
type typingWatch struct {
	client presenceSubscriber
	logger zerolog.Logger
	now    func() time.Time

	mu    sync.Mutex
	until map[string]time.Time
}

func newTypingWatch(client presenceSubscriber, logger zerolog.Logger) *typingWatch {
	return &typingWatch{client: client, logger: logger, now: time.Now, until: map[string]time.Time{}}
}

// watch reports chatID's typing for d from now, subscribing to chat (the
// address the send used) when it is a direct chat not already watched. A
// failed subscription is logged: the send goes on.
func (w *typingWatch) watch(ctx context.Context, chatID string, chat types.JID, d time.Duration) {
	if w == nil || d <= 0 {
		return
	}
	w.mu.Lock()
	now := w.now()
	for id, until := range w.until {
		if !until.After(now) {
			delete(w.until, id)
		}
	}
	_, watched := w.until[chatID]
	if until := now.Add(d); until.After(w.until[chatID]) {
		w.until[chatID] = until
	}
	w.mu.Unlock()
	if watched || chat.Server == types.GroupServer {
		return
	}
	if err := w.client.SubscribePresence(ctx, chat); err != nil {
		w.logger.Debug().Err(err).Msg("could not watch the chat's typing")
	}
}

// watching reports whether chatID's typing is reported now.
func (w *typingWatch) watching(chatID string) bool {
	if w == nil {
		return false
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.until[chatID].After(w.now())
}

// WithTypingWatch starts watching a chat's typing on each send that asks.
func (s Sender) WithTypingWatch(watch *typingWatch) Sender {
	s.watch = watch
	return s
}

// WithTypingWatch reports the typing in the chats the watch names.
func (n Normalizer) WithTypingWatch(watch *typingWatch) Normalizer {
	n.watch = watch
	return n
}

// HandleChatPresence reports someone's typing in a watched chat.
func (n Normalizer) HandleChatPresence(ctx context.Context, presence *events.ChatPresence) error {
	if n.watch == nil {
		return nil
	}
	chat := n.canonical(ctx, presence.Chat).String()
	if !n.watch.watching(chat) {
		return nil
	}
	activity := wuphfpb.ChatActivity_CHAT_ACTIVITY_STOPPED
	if presence.State == types.ChatPresenceComposing {
		activity = wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING
		if presence.Media == types.ChatPresenceMediaAudio {
			activity = wuphfpb.ChatActivity_CHAT_ACTIVITY_RECORDING
		}
	}
	return n.send(ctx, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ChatPresence{ChatPresence: &wuphfpb.ChatPresenceEvent{
		ChatId:   chat,
		Actor:    n.canonical(ctx, presence.Sender).String(),
		Activity: activity,
		FromMe:   presence.IsFromMe,
	}}})
}
