package whatsappconnector

import (
	"context"
	"fmt"
	"sync"
	"time"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// Marking a chat read (plan 087 phase 4b). The core decides when (the owner
// sends into the chat from the mirror, or taps "Mark read"); the connector
// knows which incoming messages it has not marked yet, because it received
// them, and receipts those. whatsmeow sends `read-self` instead of `read` while
// the account's read receipts are off, so the senders see it only when the
// owner's privacy lets them.

// unreadPerChat bounds what one chat remembers: older messages fall off, and
// the newest are what WhatsApp needs to show the chat read.
const unreadPerChat = 200

// unreadMessage is one incoming message not marked read yet.
type unreadMessage struct {
	id     types.MessageID
	sender types.JID
}

// unreadLog remembers the incoming messages of each chat, by the chat id the
// core addresses it with, until the chat is marked read. In memory: a restart
// forgets them, and the next messages are marked as they come.
type unreadLog struct {
	mu    sync.Mutex
	chats map[string][]unreadMessage
}

func newUnreadLog() *unreadLog {
	return &unreadLog{chats: map[string][]unreadMessage{}}
}

// add remembers an incoming message of chat (its canonical id).
func (u *unreadLog) add(chat string, sender types.JID, id types.MessageID) {
	if u == nil {
		return
	}
	u.mu.Lock()
	defer u.mu.Unlock()
	messages := append(u.chats[chat], unreadMessage{id: id, sender: sender})
	if len(messages) > unreadPerChat {
		messages = messages[len(messages)-unreadPerChat:]
	}
	u.chats[chat] = messages
}

// take returns chat's unread messages, grouped by sender in arrival order,
// and forgets them.
func (u *unreadLog) take(chat string) ([]types.JID, map[types.JID][]types.MessageID) {
	if u == nil {
		return nil, nil
	}
	u.mu.Lock()
	messages := u.chats[chat]
	delete(u.chats, chat)
	u.mu.Unlock()
	var senders []types.JID
	ids := map[types.JID][]types.MessageID{}
	for _, message := range messages {
		if _, seen := ids[message.sender]; !seen {
			senders = append(senders, message.sender)
		}
		ids[message.sender] = append(ids[message.sender], message.id)
	}
	return senders, ids
}

// readMarker is what marking read needs from the client; *whatsmeow.Client is
// one.
type readMarker interface {
	MarkRead(ctx context.Context, ids []types.MessageID, timestamp time.Time, chat, sender types.JID, receiptTypeExtra ...types.ReceiptType) error
}

// MarkChatRead receipts the target chat's unread messages, sender by sender.
// Nothing unread is nothing to do. A sender whose receipt fails is put back,
// so a redelivery tries again.
func (s Sender) MarkChatRead(ctx context.Context, dispatch *wuphfpb.MarkReadDispatch) (string, error) {
	marker, ok := s.client.(readMarker)
	if !ok || s.unread == nil {
		return dispatch.GetTargetChatId(), nil
	}
	chat, _, err := s.target(ctx, dispatch.GetTargetChatId())
	if err != nil {
		return "", err
	}
	senders, ids := s.unread.take(dispatch.GetTargetChatId())
	for i, sender := range senders {
		if err := marker.MarkRead(ctx, ids[sender], time.Now(), chat, sender); err != nil {
			for _, left := range senders[i:] {
				for _, id := range ids[left] {
					s.unread.add(dispatch.GetTargetChatId(), left, id)
				}
			}
			return "", fmt.Errorf("mark the WhatsApp chat read: %w", err)
		}
	}
	return dispatch.GetTargetChatId(), nil
}
