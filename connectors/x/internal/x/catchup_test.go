package xconnector

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/rs/zerolog"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

// fakeInbox answers the initial request with pages[0] and each continuation
// with the next page, recording what was asked.
type fakeInbox struct {
	pages   []response.XChatInboxPage
	served  int
	since   []string
	cursors []*payload.XChatCursor
}

func (f *fakeInbox) GetInitialXChatPage(_ context.Context, variables *payload.GetInitialXChatPageQueryVariables) (*response.GetInitialXChatPageQueryResponse, error) {
	f.since = append(f.since, variables.MaxLocalSequenceId)
	var resp response.GetInitialXChatPageQueryResponse
	resp.Data.GetInboxPage = f.pages[0]
	f.served = 1
	return &resp, nil
}

func (f *fakeInbox) GetInboxPageRequest(_ context.Context, variables *payload.GetInboxPageRequestQueryVariables) (*response.GetInboxPageRequestQueryResponse, error) {
	f.cursors = append(f.cursors, variables.ContinueCursor)
	var resp response.GetInboxPageRequestQueryResponse
	resp.Data.GetInboxPage = f.pages[f.served]
	f.served++
	return &resp, nil
}

// fakeProcessor records what catch-up fed it; maxHandled stands for the
// newest sequence id its events carried.
type fakeProcessor struct {
	events     [][]string
	keys       []string
	messages   []string // "conversation after since"
	maxHandled string
}

func (f *fakeProcessor) ProcessEncodedMessageEvents(_ context.Context, events []string) error {
	f.events = append(f.events, events)
	return nil
}

func (f *fakeProcessor) ProcessKeyChangeEvents(_ context.Context, item *response.XChatInboxItem) error {
	f.keys = append(f.keys, item.ConversationDetail.ConversationID)
	return nil
}

func (f *fakeProcessor) ProcessMessageAndReadEvents(_ context.Context, item *response.XChatInboxItem, _ time.Time, after string) error {
	f.messages = append(f.messages, item.ConversationDetail.ConversationID+" after "+after)
	return nil
}

func (f *fakeProcessor) MaxHandledSequenceID() string { return f.maxHandled }

func eventsPage(events []string, next string, finished bool) response.XChatInboxPage {
	return response.XChatInboxPage{
		EncodedMessageEvents: events,
		MessageEventsCursor:  &response.XChatMessageEventsCursor{MaxLocalSequenceID: next, PullFinished: finished},
	}
}

func TestPullSinceReplaysEventPagesUntilFinished(t *testing.T) {
	inbox := &fakeInbox{pages: []response.XChatInboxPage{
		eventsPage([]string{"e1", "e2"}, "200", false),
		eventsPage([]string{"e3"}, "300", true),
	}}
	processor := &fakeProcessor{maxHandled: "300"}
	reached, err := pullSince(context.Background(), inbox, processor, NewDirectory("1"), "100")
	if err != nil {
		t.Fatal(err)
	}
	if reached != "300" || len(processor.events) != 2 || inbox.since[0] != "100" {
		t.Fatalf("reached %q, events %v, asked since %v", reached, processor.events, inbox.since)
	}
	if inbox.cursors[0].MaxLocalSequenceID != "200" {
		t.Fatalf("the next page starts at the events cursor, got %+v", inbox.cursors[0])
	}
}

func TestPullSinceReplaysASnapshotFromAfterTheCheckpoint(t *testing.T) {
	newest := "900"
	snapshot := response.XChatInboxPage{Items: []response.XChatInboxItem{*directItem("1-2"), *groupItem("g9", "Climbers")}, MaxUserSequenceID: &newest}
	snapshot.InboxCursor.PullFinished = true
	inbox := &fakeInbox{pages: []response.XChatInboxPage{snapshot}}
	processor := &fakeProcessor{}
	dir := NewDirectory("1")
	reached, err := pullSince(context.Background(), inbox, processor, dir, "100")
	if err != nil {
		t.Fatal(err)
	}
	if reached != "900" {
		t.Fatalf("reached %q, want the snapshot's newest", reached)
	}
	if strings.Join(processor.messages, ",") != "1-2 after 100,g9 after 100" || len(processor.keys) != 2 {
		t.Fatalf("messages %v, keys %v", processor.messages, processor.keys)
	}
	if !dir.Known("g9") {
		t.Fatal("a snapshot's conversations are recorded")
	}
}

func TestPullSinceStopsOnAStalledCursor(t *testing.T) {
	inbox := &fakeInbox{pages: []response.XChatInboxPage{
		eventsPage([]string{"e1"}, "200", false),
		eventsPage([]string{"e2"}, "200", false),
	}}
	if _, err := pullSince(context.Background(), inbox, &fakeProcessor{}, NewDirectory("1"), "100"); err == nil {
		t.Fatal("a cursor that does not move must stop the catch-up")
	}
	if _, err := pullSince(context.Background(), inbox, &fakeProcessor{}, NewDirectory("1"), ""); err == nil {
		t.Fatal("catch-up needs a starting point")
	}
}

type memoryCheckpoint struct {
	value  string
	writes int
}

func (m *memoryCheckpoint) MaxSequenceID(context.Context) (string, error) { return m.value, nil }
func (m *memoryCheckpoint) SetMaxSequenceID(_ context.Context, v string) error {
	m.value = v
	m.writes++
	return nil
}

func TestSequenceTrackerOnlyMovesForward(t *testing.T) {
	store := &memoryCheckpoint{value: "100"}
	tracker, err := newSequenceTracker(context.Background(), store, zerolog.Nop())
	if err != nil {
		t.Fatal(err)
	}
	tracker.Advance("99")
	tracker.Advance("")
	tracker.Advance("1000") // a snowflake: newer than 999 though not as text
	tracker.Advance("999")
	if tracker.Current() != "1000" || store.value != "1000" || store.writes != 1 {
		t.Fatalf("current %q, stored %q after %d writes", tracker.Current(), store.value, store.writes)
	}
}

func TestStoreKeepsTheCheckpoint(t *testing.T) {
	store, _ := openTestStore(t)
	ctx := context.Background()
	if value, err := store.MaxSequenceID(ctx); err != nil || value != "" {
		t.Fatalf("a fresh session has no checkpoint: %q, %v", value, err)
	}
	if err := store.SetMaxSequenceID(ctx, "42"); err != nil {
		t.Fatal(err)
	}
	if value, _ := store.MaxSequenceID(ctx); value != "42" {
		t.Fatalf("checkpoint = %q", value)
	}
}
