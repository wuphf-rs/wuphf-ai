package telegramconnector

import (
	"context"
	"fmt"
	"strconv"
	"sync"

	"github.com/gotd/td/tg"
	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// The "Mark read" button (plan 087 phase 4b). The core flags the newest
// incoming copy in a topic (`rendering.read_button`); this connector puts the
// button on it, takes it off the topic's previous copy, and reports a tap as a
// ReadRequestEvent, which the core turns into a MarkRead of the source chat.
// A bot session attaches the button itself; a user session sends the copy
// through the helper bot (inline_copies.go), whose button it then carries.

const (
	// readCallbackData is what the button sends when tapped.
	readCallbackData = "wuphf:read"
	readButtonLabel  = "✓ Mark read"
)

// readButtonMarkup is the button's keyboard.
func readButtonMarkup() *tg.ReplyInlineMarkup {
	return &tg.ReplyInlineMarkup{Rows: []tg.KeyboardButtonRow{{Buttons: []tg.KeyboardButtonClass{
		&tg.KeyboardButtonCallback{Text: readButtonLabel, Data: []byte(readCallbackData)},
	}}}}
}

// buttonCopy is a copy that carries the button.
type buttonCopy struct {
	chatID    string
	threadID  string
	messageID int
	peer      tg.InputPeerClass
	// inline is the helper's inline message, for a user session's copy; nil
	// for a bot's (or until the helper's feedback names it).
	inline tg.InputBotInlineMessageIDClass
}

// ReadButtons keeps, per topic, the copy that carries the button.
type ReadButtons struct {
	inputs chan<- *wuphfpb.ClientFrame
	logger zerolog.Logger

	mu      sync.Mutex
	byTopic map[string]buttonCopy
	// byNonce holds a user session's copies waiting for the helper's
	// feedback, and inlineIDs feedback that came first.
	byNonce   map[string]string
	inlineIDs map[string]tg.InputBotInlineMessageIDClass
}

func NewReadButtons(inputs chan<- *wuphfpb.ClientFrame, logger zerolog.Logger) *ReadButtons {
	return &ReadButtons{
		inputs:    inputs,
		logger:    logger,
		byTopic:   map[string]buttonCopy{},
		byNonce:   map[string]string{},
		inlineIDs: map[string]tg.InputBotInlineMessageIDClass{},
	}
}

func buttonTopic(chatID, threadID string) string { return chatID + "#" + threadID }

// placed records copy as its topic's button copy, and returns the copy that
// had the button before (to take it off), if any. nonce is the inline query a
// user session's copy came from ("" for a bot's).
func (r *ReadButtons) placed(copy buttonCopy, nonce string) (buttonCopy, bool) {
	if r == nil {
		return buttonCopy{}, false
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	key := buttonTopic(copy.chatID, copy.threadID)
	if nonce != "" {
		if id, ok := r.inlineIDs[nonce]; ok {
			copy.inline = id
			delete(r.inlineIDs, nonce)
		} else {
			r.byNonce[nonce] = key
		}
	}
	previous, had := r.byTopic[key]
	r.byTopic[key] = copy
	return previous, had && previous.messageID != copy.messageID
}

// inlineSent takes the helper's feedback: the inline message a copy's query
// became.
func (r *ReadButtons) inlineSent(nonce string, id tg.InputBotInlineMessageIDClass) {
	r.mu.Lock()
	defer r.mu.Unlock()
	key, ok := r.byNonce[nonce]
	if !ok {
		// The feedback came before the send returned.
		r.inlineIDs[nonce] = id
		return
	}
	delete(r.byNonce, nonce)
	if copy, ok := r.byTopic[key]; ok && copy.inline == nil {
		copy.inline = id
		r.byTopic[key] = copy
	}
}

// tapped finds the button copy a tap names, by its message (a bot's) or its
// inline message (a user session's), and forgets it: its button goes.
func (r *ReadButtons) tapped(match func(buttonCopy) bool) (buttonCopy, bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	for key, copy := range r.byTopic {
		if match(copy) {
			delete(r.byTopic, key)
			return copy, true
		}
	}
	return buttonCopy{}, false
}

// report sends the core a tap on copy by actor.
func (r *ReadButtons) report(ctx context.Context, copy buttonCopy, actor int64) error {
	event := &wuphfpb.ReadRequestEvent{
		ChatId:            copy.chatID,
		PlatformMessageId: strconv.Itoa(copy.messageID),
		Actor:             strconv.FormatInt(actor, 10),
	}
	if copy.threadID != "" {
		event.ThreadId = &copy.threadID
	}
	select {
	case r.inputs <- &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ReadRequest{ReadRequest: event}}:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

// HandleBotTap takes a tap on a bot session's copy, and reports whether it
// was the button's.
func (r *ReadButtons) HandleBotTap(ctx context.Context, api *tg.Client, update *tg.UpdateBotCallbackQuery) (bool, error) {
	if r == nil || string(update.Data) != readCallbackData {
		return false, nil
	}
	chatID := formatPeer(update.Peer)
	copy, ok := r.tapped(func(copy buttonCopy) bool {
		return copy.inline == nil && copy.chatID == chatID && copy.messageID == update.MsgID
	})
	answer := "Already marked read"
	if ok {
		if err := r.report(ctx, copy, update.UserID); err != nil {
			return true, err
		}
		answer = "Marked read"
		if _, err := api.MessagesEditMessage(ctx, &tg.MessagesEditMessageRequest{
			Peer: copy.peer, ID: copy.messageID, ReplyMarkup: &tg.ReplyInlineMarkup{},
		}); err != nil {
			r.logger.Debug().Err(err).Msg("could not take the Mark read button off")
		}
	}
	_, err := api.MessagesSetBotCallbackAnswer(ctx, &tg.MessagesSetBotCallbackAnswerRequest{QueryID: update.QueryID, Message: answer})
	return true, err
}

// HandleInlineTap takes a tap on a user session's copy (the helper's inline
// message), and reports whether it was the button's.
func (r *ReadButtons) HandleInlineTap(ctx context.Context, helper *tg.Client, stickers *InlineStickers, update *tg.UpdateInlineBotCallbackQuery) (bool, error) {
	if r == nil || string(update.Data) != readCallbackData {
		return false, nil
	}
	want := inlineKey(update.MsgID)
	copy, ok := r.tapped(func(copy buttonCopy) bool {
		return copy.inline != nil && inlineKey(copy.inline) == want
	})
	answer := "Already marked read"
	if ok {
		if err := r.report(ctx, copy, update.UserID); err != nil {
			return true, err
		}
		answer = "Marked read"
		if err := stickers.EditInlineMarkup(ctx, update.MsgID, &tg.ReplyInlineMarkup{}); err != nil {
			r.logger.Debug().Err(err).Msg("could not take the Mark read button off")
		}
	}
	_, err := helper.MessagesSetBotCallbackAnswer(ctx, &tg.MessagesSetBotCallbackAnswerRequest{QueryID: update.QueryID, Message: answer})
	return true, err
}

// inlineKey compares inline message ids.
func inlineKey(id tg.InputBotInlineMessageIDClass) string {
	return fmt.Sprintf("%T%+v", id, id)
}
