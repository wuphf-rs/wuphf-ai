package whatsappconnector

import (
	"context"
	"sync"
	"testing"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

// presenceLog records what the window sent.
type presenceLog struct {
	mu     sync.Mutex
	events []string
}

func (p *presenceLog) SendPresence(_ context.Context, state types.Presence) error {
	p.add("presence:" + string(state))
	return nil
}

func (p *presenceLog) SendChatPresence(_ context.Context, chat types.JID, state types.ChatPresence, media types.ChatPresenceMedia) error {
	p.add("chat:" + chat.User + ":" + string(state) + ":" + string(media))
	return nil
}

func (p *presenceLog) add(event string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.events = append(p.events, event)
}

func (p *presenceLog) take() []string {
	p.mu.Lock()
	defer p.mu.Unlock()
	events := p.events
	p.events = nil
	return events
}

func equal(a, b []string) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i] != b[i] {
			return false
		}
	}
	return true
}

func TestASendTypesOnlineThenThePauseFollows(t *testing.T) {
	log := &presenceLog{}
	window := newActiveWindow(log, zerolog.Nop())
	defer window.stop()
	now := time.Unix(1_700_000_000, 0)
	window.now = func() time.Time { return now }
	var slept time.Duration
	window.sleep = func(_ context.Context, d time.Duration) { slept += d }
	chat := types.NewJID("120363000000000001", types.GroupServer)
	hint := &wuphfpb.PresenceHint{TypingMs: proto.Uint32(1500), ActiveMs: proto.Uint32(300_000)}

	after := window.before(context.Background(), chat, hint)
	after()
	want := []string{
		"presence:available",
		"chat:120363000000000001:composing:",
		"chat:120363000000000001:paused:",
	}
	if got := log.take(); !equal(got, want) || slept != 1500*time.Millisecond {
		t.Fatalf("first send: %v, slept %v", got, slept)
	}

	// A second send in the burst: already online, no typing again.
	now = now.Add(5 * time.Second)
	window.before(context.Background(), chat, hint)()
	if got := log.take(); len(got) != 0 {
		t.Fatalf("a burst typed again: %v", got)
	}

	// A voice message, later: "recording".
	now = now.Add(time.Minute)
	recording := &wuphfpb.PresenceHint{TypingMs: proto.Uint32(500), Recording: true}
	window.before(context.Background(), chat, recording)()
	if got := log.take(); !equal(got, []string{
		"chat:120363000000000001:composing:audio",
		"chat:120363000000000001:paused:audio",
	}) {
		t.Fatalf("recording: %v", got)
	}
}

func TestTheWindowGoesOfflineOnlyWhenItHasPassed(t *testing.T) {
	log := &presenceLog{}
	window := newActiveWindow(log, zerolog.Nop())
	defer window.stop()
	now := time.Unix(1_700_000_000, 0)
	window.now = func() time.Time { return now }
	window.sleep = func(context.Context, time.Duration) {}
	chat := types.NewJID("1555", types.DefaultUserServer)
	window.before(context.Background(), chat, &wuphfpb.PresenceHint{ActiveMs: proto.Uint32(60_000)})()
	log.take()

	// Extended by a later send: not yet.
	now = now.Add(30 * time.Second)
	window.before(context.Background(), chat, &wuphfpb.PresenceHint{ActiveMs: proto.Uint32(60_000)})()
	now = now.Add(45 * time.Second)
	window.expire()
	if got := log.take(); len(got) != 0 {
		t.Fatalf("went offline inside the window: %v", got)
	}
	now = now.Add(20 * time.Second)
	window.expire()
	if got := log.take(); !equal(got, []string{"presence:unavailable"}) {
		t.Fatalf("after the window: %v", got)
	}
	// A nil window or hint shows nothing.
	var none *activeWindow
	none.before(context.Background(), chat, &wuphfpb.PresenceHint{TypingMs: proto.Uint32(1)})()
	window.before(context.Background(), chat, nil)()
	if got := log.take(); len(got) != 0 {
		t.Fatalf("nil: %v", got)
	}
}
