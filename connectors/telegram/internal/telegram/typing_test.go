package telegramconnector

import (
	"context"
	"sync"
	"testing"
	"time"

	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"google.golang.org/protobuf/proto"
)

// typingLog records the chat actions sent.
type typingLog struct {
	mu       sync.Mutex
	requests []*tg.MessagesSetTypingRequest
}

func (l *typingLog) set(_ context.Context, request *tg.MessagesSetTypingRequest) error {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.requests = append(l.requests, request)
	return nil
}

func (l *typingLog) taken() []*tg.MessagesSetTypingRequest {
	l.mu.Lock()
	defer l.mu.Unlock()
	return append([]*tg.MessagesSetTypingRequest(nil), l.requests...)
}

// waitFor polls until the log holds at least n actions.
func (l *typingLog) waitFor(t *testing.T, n int) []*tg.MessagesSetTypingRequest {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		if requests := l.taken(); len(requests) >= n {
			return requests
		}
		time.Sleep(2 * time.Millisecond)
	}
	t.Fatalf("%d chat actions sent, want %d", len(l.taken()), n)
	return nil
}

func typingSender(log *typingLog, refresh, limit time.Duration) Sender {
	shows := &typingShows{
		setTyping: log.set,
		logger:    zerolog.Nop(),
		refresh:   refresh,
		limit:     limit,
		shows:     map[string]*typingShow{},
	}
	return Sender{peers: NewPeerCache(), typing: shows}
}

func signal(activity wuphfpb.ChatActivity) *wuphfpb.TypingSignal {
	return &wuphfpb.TypingSignal{
		TargetChatId:   "telegram:chat:5",
		TargetThreadId: proto.String("7"),
		Activity:       activity,
	}
}

// Plan 087 phase 4c: typing shows in the topic and is refreshed while it
// lasts; STOPPED cancels it and the refreshing ends.
func TestTypingIsRefreshedInTheTopicUntilItStops(t *testing.T) {
	log := &typingLog{}
	sender := typingSender(log, 10*time.Millisecond, time.Minute)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	sender.ShowTyping(ctx, signal(wuphfpb.ChatActivity_CHAT_ACTIVITY_RECORDING))
	requests := log.waitFor(t, 3)
	for _, request := range requests {
		topic, ok := request.GetTopMsgID()
		if _, recording := request.Action.(*tg.SendMessageRecordAudioAction); !recording || !ok || topic != 7 {
			t.Fatalf("action %+v", request)
		}
	}

	sender.ShowTyping(ctx, signal(wuphfpb.ChatActivity_CHAT_ACTIVITY_STOPPED))
	time.Sleep(30 * time.Millisecond)
	stopped := log.taken()
	if _, cancelled := stopped[len(stopped)-1].Action.(*tg.SendMessageCancelAction); !cancelled {
		t.Fatalf("last action %+v, want a cancel", stopped[len(stopped)-1])
	}
	time.Sleep(30 * time.Millisecond)
	if after := log.taken(); len(after) != len(stopped) {
		t.Fatalf("%d actions after the stop", len(after)-len(stopped))
	}
}

// A report never followed by STOPPED ends on its own at the limit.
func TestTypingEndsAtTheLimit(t *testing.T) {
	log := &typingLog{}
	sender := typingSender(log, 5*time.Millisecond, 20*time.Millisecond)
	sender.ShowTyping(context.Background(), signal(wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING))
	time.Sleep(60 * time.Millisecond)
	ended := len(log.taken())
	time.Sleep(30 * time.Millisecond)
	if len(log.taken()) != ended {
		t.Fatal("typing outlived its limit")
	}
	sender.typing.mu.Lock()
	defer sender.typing.mu.Unlock()
	if len(sender.typing.shows) != 0 {
		t.Fatalf("an ended show is kept: %v", sender.typing.shows)
	}
}
