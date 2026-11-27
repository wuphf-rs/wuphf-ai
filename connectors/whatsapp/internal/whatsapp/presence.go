package whatsappconnector

import (
	"context"
	"sync"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// Presence around the owner's sends (plan 087 phase 4). The connector stays
// offline, so the phone gets its notifications, until a send whose dispatch
// carries a presence hint: then it goes online, shows "typing…" (or
// "recording…") in the chat for the hint's time, sends, shows it paused, and
// stays online until the hint's window after its latest such send. The core
// decides when and how long; this only carries it out.

// burstGap is how soon after typing in a chat another send there skips the
// typing: a burst of messages types once, so the ones queued behind it are
// not each held up.
const burstGap = 15 * time.Second

// presenceClient is what the window needs from the client; *whatsmeow.Client
// is one.
type presenceClient interface {
	SendPresence(context.Context, types.Presence) error
	SendChatPresence(context.Context, types.JID, types.ChatPresence, types.ChatPresenceMedia) error
}

// activeWindow keeps the account online while the owner is sending from the
// mirror, for one linked client.
type activeWindow struct {
	client presenceClient
	logger zerolog.Logger
	now    func() time.Time
	sleep  func(context.Context, time.Duration)

	mu     sync.Mutex
	online bool
	until  time.Time
	timer  *time.Timer
	typed  map[types.JID]time.Time
}

func newActiveWindow(client presenceClient, logger zerolog.Logger) *activeWindow {
	return &activeWindow{
		client: client,
		logger: logger,
		now:    time.Now,
		sleep:  sleepContext,
		typed:  map[types.JID]time.Time{},
	}
}

// before shows presence ahead of one send to chat, as hint says, and returns
// what to call once the message is sent. A presence the client cannot send
// is logged and the send goes on: presence never holds a message back.
func (w *activeWindow) before(ctx context.Context, chat types.JID, hint *wuphfpb.PresenceHint) (after func()) {
	if w == nil || hint == nil {
		return func() {}
	}
	if active := time.Duration(hint.GetActiveMs()) * time.Millisecond; active > 0 {
		w.extend(ctx, active)
	}
	typing := time.Duration(hint.GetTypingMs()) * time.Millisecond
	if typing <= 0 || !w.typeNow(chat) {
		return func() {}
	}
	media := types.ChatPresenceMediaText
	if hint.GetRecording() {
		media = types.ChatPresenceMediaAudio
	}
	if err := w.client.SendChatPresence(ctx, chat, types.ChatPresenceComposing, media); err != nil {
		w.logger.Debug().Err(err).Msg("could not show typing")
		return func() {}
	}
	w.sleep(ctx, typing)
	return func() {
		if err := w.client.SendChatPresence(context.WithoutCancel(ctx), chat, types.ChatPresencePaused, media); err != nil {
			w.logger.Debug().Err(err).Msg("could not end typing")
		}
	}
}

// typeNow reports whether a send to chat types (no send there typed within
// burstGap), and records that it does.
func (w *activeWindow) typeNow(chat types.JID) bool {
	w.mu.Lock()
	defer w.mu.Unlock()
	now := w.now()
	if last, ok := w.typed[chat]; ok && now.Sub(last) < burstGap {
		return false
	}
	w.typed[chat] = now
	return true
}

// extend keeps the account online for at least active from now, going
// online when it is not.
func (w *activeWindow) extend(ctx context.Context, active time.Duration) {
	w.mu.Lock()
	until := w.now().Add(active)
	if until.After(w.until) {
		w.until = until
	}
	wasOnline := w.online
	w.online = true
	if w.timer == nil {
		w.timer = time.AfterFunc(active, w.expire)
	} else {
		w.timer.Reset(w.until.Sub(w.now()))
	}
	w.mu.Unlock()
	if !wasOnline {
		if err := w.client.SendPresence(ctx, types.PresenceAvailable); err != nil {
			w.logger.Debug().Err(err).Msg("could not go online")
		}
	}
}

// expire takes the account offline once the window has passed, or waits for
// what is left of it.
func (w *activeWindow) expire() {
	w.mu.Lock()
	left := w.until.Sub(w.now())
	if left > 0 {
		w.timer.Reset(left)
		w.mu.Unlock()
		return
	}
	w.online = false
	w.mu.Unlock()
	if err := w.client.SendPresence(context.Background(), types.PresenceUnavailable); err != nil {
		w.logger.Debug().Err(err).Msg("could not go offline")
	}
}

// stop ends the window with the client: no timer fires after it.
func (w *activeWindow) stop() {
	if w == nil {
		return
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.timer != nil {
		w.timer.Stop()
	}
}

func sleepContext(ctx context.Context, d time.Duration) {
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-timer.C:
	case <-ctx.Done():
	}
}
