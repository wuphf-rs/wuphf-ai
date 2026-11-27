package whatsappconnector

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/wuphf-rs/wuphf-ai/connectors/whatsapp/internal/config"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// markingClient records MarkRead calls over the send stub.
type markingClient struct {
	*stubSendClient
	marked []string
	fail   bool
}

func (m *markingClient) MarkRead(_ context.Context, ids []types.MessageID, _ time.Time, chat, sender types.JID, _ ...types.ReceiptType) error {
	if m.fail {
		return errors.New("offline")
	}
	for _, id := range ids {
		m.marked = append(m.marked, chat.User+"/"+sender.User+"/"+string(id))
	}
	return nil
}

func TestMarkingReadReceiptsEachSendersUnreadOnce(t *testing.T) {
	client := &markingClient{stubSendClient: &stubSendClient{}}
	unread := newUnreadLog()
	sender := NewSender(client, &stubBroker{}, stubConverter{}, staticAddressing{}, liveRendering(config.RenderingOptions{})).WithUnread(unread)
	group := "120363000000000001@g.us"
	alice := types.NewJID("1555", types.DefaultUserServer)
	bob := types.NewJID("1666", types.DefaultUserServer)
	unread.add(group, alice, "a1")
	unread.add(group, bob, "b1")
	unread.add(group, alice, "a2")
	unread.add("other@g.us", bob, "x1")

	dispatch := &wuphfpb.MarkReadDispatch{TargetChatId: group}
	if chatID, err := sender.MarkChatRead(context.Background(), dispatch); err != nil || chatID != group {
		t.Fatalf("MarkChatRead() = %q, %v", chatID, err)
	}
	want := []string{"120363000000000001/1555/a1", "120363000000000001/1555/a2", "120363000000000001/1666/b1"}
	if !equal(client.marked, want) {
		t.Fatalf("marked %v, want %v", client.marked, want)
	}
	// Marked once: nothing is left to mark; the other chat keeps its own.
	client.marked = nil
	if _, err := sender.MarkChatRead(context.Background(), dispatch); err != nil || len(client.marked) != 0 {
		t.Fatalf("again: %v, %v", client.marked, err)
	}

	// A failed receipt keeps the messages for the redelivery.
	client.fail = true
	unread.add(group, alice, "a3")
	if _, err := sender.MarkChatRead(context.Background(), dispatch); err == nil {
		t.Fatal("a failed receipt was acknowledged")
	}
	client.fail = false
	if _, err := sender.MarkChatRead(context.Background(), dispatch); err != nil || !equal(client.marked, []string{"120363000000000001/1555/a3"}) {
		t.Fatalf("redelivery: %v, %v", client.marked, err)
	}
}

func TestAChatRemembersOnlyItsNewestUnread(t *testing.T) {
	unread := newUnreadLog()
	sender := types.NewJID("1555", types.DefaultUserServer)
	for i := range unreadPerChat + 5 {
		unread.add("c", sender, types.MessageID(string(rune('a'+i%26))))
	}
	_, ids := unread.take("c")
	if len(ids[sender]) != unreadPerChat {
		t.Fatalf("kept %d", len(ids[sender]))
	}
}
