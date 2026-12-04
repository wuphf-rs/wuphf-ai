package instagramconnector

import (
	"context"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-meta/pkg/instameow/slidetypes"
)

func TestTheChatListHasTheWholeInbox(t *testing.T) {
	first := &slidetypes.Mailbox{ThreadsByFolder: threadPage("c1", 1, 2)}
	threads := NewThreadDirectory(nil, 1)
	threads.RecordMailbox(first)
	lister := chatLister{
		pager:   &pages{byCursor: map[string]*slidetypes.MailboxPage{"c1": {ThreadsByFolder: threadPage("", 3)}}},
		viewer:  1,
		mailbox: first,
		threads: threads,
	}
	chats, err := lister.ListChats(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(chats) != 3 {
		t.Fatalf("chats = %v", chats)
	}
	if chats[0].GetName().GetTitle() != "T1" || chats[0].GetName().GetKind() != wuphfpb.ChatKind_CHAT_KIND_DIRECT {
		t.Fatalf("first chat = %v", chats[0])
	}

	// A page that fails fails the list, so the core keeps the chats it had.
	lister.pager = &pages{byCursor: map[string]*slidetypes.MailboxPage{}}
	if _, err := lister.ListChats(context.Background()); err == nil {
		t.Fatal("a failed page listed chats")
	}
}

func TestGroupThreadsAreListedAsGroups(t *testing.T) {
	chats := listedChats([]ListedThread{{ChatID: "9", Title: " Crew ", IsGroup: true}})
	if chats[0].GetName().GetKind() != wuphfpb.ChatKind_CHAT_KIND_GROUP || chats[0].GetName().GetTitle() != "Crew" {
		t.Fatalf("chat = %v", chats[0])
	}
}
