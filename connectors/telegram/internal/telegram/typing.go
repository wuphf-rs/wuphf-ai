package telegramconnector

import (
	"context"
	"strconv"
	"sync"
	"time"

	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// Their typing in the mirror (plan 087 phase 4c). The core sends a
// TypingSignal when someone types in a chat's source; the topic shows the
// chat action ("typing…", "recording a voice message…"). Telegram drops an
// action after about six seconds, so it is sent again every typingRefresh
// until the source stops, or typingLimit passes without a fresh report (a
// lost "stopped" ends on its own).

const (
	typingRefresh = 5 * time.Second
	typingLimit   = 30 * time.Second
)

// The sender shows the core's typing signals.
var _ coreclient.Typer = Sender{}

// typingShows keeps one refreshing chat action per chat and topic.
type typingShows struct {
	setTyping func(context.Context, *tg.MessagesSetTypingRequest) error
	logger    zerolog.Logger
	refresh   time.Duration
	limit     time.Duration

	mu    sync.Mutex
	shows map[string]*typingShow
}

// typingShow is one running show; its identity tells a newer show for the
// same key from it.
type typingShow struct{ cancel context.CancelFunc }

func newTypingShows(api *tg.Client, logger zerolog.Logger) *typingShows {
	return &typingShows{
		setTyping: func(ctx context.Context, request *tg.MessagesSetTypingRequest) error {
			_, err := api.MessagesSetTyping(ctx, request)
			return err
		},
		logger:  logger,
		refresh: typingRefresh,
		limit:   typingLimit,
		shows:   map[string]*typingShow{},
	}
}

// ShowTyping shows the signal's activity in its chat and topic, replacing
// what showed there; STOPPED ends it. It returns at once: the actions go out
// on their own goroutine, so a slow Telegram never holds up dispatches.
func (s Sender) ShowTyping(ctx context.Context, signal *wuphfpb.TypingSignal) {
	if s.typing == nil {
		return
	}
	topic := 0
	if thread := signal.GetTargetThreadId(); thread != "" {
		parsed, err := strconv.Atoi(thread)
		if err != nil {
			s.typing.logger.Debug().Str("thread", thread).Msg("typing for a thread that is not a topic")
			return
		}
		topic = parsed
	}
	resolve := func(ctx context.Context) (tg.InputPeerClass, error) {
		return s.peers.InputPeer(ctx, signal.GetTargetChatId())
	}
	s.typing.show(ctx, signal.GetTargetChatId()+"/"+strconv.Itoa(topic), resolve, topic, chatAction(signal.GetActivity()))
}

// chatAction is the Telegram action for an activity; STOPPED (or one this
// connector does not know) cancels.
func chatAction(activity wuphfpb.ChatActivity) tg.SendMessageActionClass {
	switch activity {
	case wuphfpb.ChatActivity_CHAT_ACTIVITY_TYPING:
		return &tg.SendMessageTypingAction{}
	case wuphfpb.ChatActivity_CHAT_ACTIVITY_RECORDING:
		return &tg.SendMessageRecordAudioAction{}
	default:
		return &tg.SendMessageCancelAction{}
	}
}

// show replaces key's action with action: a cancel is sent once, any other
// is sent and refreshed until the limit or the next show for key.
func (t *typingShows) show(
	ctx context.Context,
	key string,
	resolve func(context.Context) (tg.InputPeerClass, error),
	topic int,
	action tg.SendMessageActionClass,
) {
	_, cancels := action.(*tg.SendMessageCancelAction)
	t.mu.Lock()
	if previous, ok := t.shows[key]; ok {
		previous.cancel()
		delete(t.shows, key)
	}
	showCtx, cancel := context.WithTimeout(ctx, t.limit)
	current := &typingShow{cancel: cancel}
	if !cancels {
		t.shows[key] = current
	}
	t.mu.Unlock()

	go func() {
		defer cancel()
		peer, err := resolve(showCtx)
		if err != nil {
			t.logger.Debug().Err(err).Msg("cannot show typing: the chat does not resolve")
			return
		}
		request := &tg.MessagesSetTypingRequest{Peer: peer, Action: action}
		if topic != 0 {
			request.SetTopMsgID(topic)
		}
		if cancels {
			// The show it replaced was cancelled above; this one clears the
			// action now rather than in six seconds.
			t.send(context.WithoutCancel(showCtx), request)
			return
		}
		ticker := time.NewTicker(t.refresh)
		defer ticker.Stop()
		for {
			t.send(showCtx, request)
			select {
			case <-ticker.C:
			case <-showCtx.Done():
				t.forget(key, current)
				return
			}
		}
	}()
}

func (t *typingShows) send(ctx context.Context, request *tg.MessagesSetTypingRequest) {
	if err := t.setTyping(ctx, request); err != nil && ctx.Err() == nil {
		t.logger.Debug().Err(err).Msg("could not show typing")
	}
}

// forget drops key's show once it has ended, unless a newer show took its
// place.
func (t *typingShows) forget(key string, ended *typingShow) {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.shows[key] == ended {
		delete(t.shows, key)
	}
}
