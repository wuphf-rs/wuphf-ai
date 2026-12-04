package coreclient

import (
	"context"
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

func listedChats(n int) []*wuphfpb.ListedChat {
	chats := make([]*wuphfpb.ListedChat, n)
	for i := range chats {
		chats[i] = &wuphfpb.ListedChat{ChatId: fmt.Sprintf("%d@g.us", i), Name: &wuphfpb.ChatName{Kind: wuphfpb.ChatKind_CHAT_KIND_GROUP}}
	}
	return chats
}

func TestAFullListIsPagedUnderOneListID(t *testing.T) {
	frames := chatListFrames(listedChats(2*chatListPageSize+1), "l1")
	if len(frames) != 3 {
		t.Fatalf("pages = %d, want 3", len(frames))
	}
	total := 0
	for i, frame := range frames {
		page := frame.GetChatList()
		if page.GetListId() != "l1" || page.GetLast() != (i == 2) {
			t.Fatalf("page %d: list %q last %v", i, page.GetListId(), page.GetLast())
		}
		total += len(page.GetChats())
	}
	if total != 2*chatListPageSize+1 {
		t.Fatalf("chats = %d", total)
	}

	// No chats is one empty last page, which forgets every chat.
	empty := chatListFrames(nil, "l2")
	if len(empty) != 1 || !empty[0].GetChatList().GetLast() || len(empty[0].GetChatList().GetChats()) != 0 {
		t.Fatalf("empty list: %v", empty)
	}
}

func TestChatsAddedCarryNoListID(t *testing.T) {
	frame := ChatsAdded(listedChats(1)...).GetChatList()
	if frame.GetListId() != "" || frame.GetLast() || len(frame.GetChats()) != 1 {
		t.Fatalf("added: %v", frame)
	}
}

// flakyLister fails `failures` times, then lists `chats`.
type flakyLister struct {
	failures int
	calls    int
	chats    []*wuphfpb.ListedChat
}

func (f *flakyLister) ListChats(context.Context) ([]*wuphfpb.ListedChat, error) {
	f.calls++
	if f.calls <= f.failures {
		return nil, errors.New("not connected yet")
	}
	return f.chats, nil
}

func TestTheChatListIsAskedAgainUntilItAnswers(t *testing.T) {
	lister := &flakyLister{failures: 2, chats: listedChats(1)}
	out := make(chan *wuphfpb.ClientFrame, 4)
	sendChatList(context.Background(), lister, out, zerolog.Nop(), time.Millisecond)
	if lister.calls != 3 {
		t.Fatalf("calls = %d, want 3", lister.calls)
	}
	if len(out) != 1 {
		t.Fatalf("frames = %d, want 1", len(out))
	}
	page := (<-out).GetChatList()
	if !page.GetLast() || page.GetListId() == "" || len(page.GetChats()) != 1 {
		t.Fatalf("page: %v", page)
	}
}

func TestAnEndedSessionStopsTheListing(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	lister := &flakyLister{failures: 1_000}
	sendChatList(ctx, lister, make(chan *wuphfpb.ClientFrame), zerolog.Nop(), time.Hour)
	if lister.calls != 1 {
		t.Fatalf("calls = %d, want 1", lister.calls)
	}
	// No lister lists nothing.
	sendChatList(context.Background(), nil, nil, zerolog.Nop(), time.Hour)
}
