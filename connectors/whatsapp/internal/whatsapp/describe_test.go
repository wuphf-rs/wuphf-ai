package whatsappconnector

import (
	"context"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// cachingNamer names from fixed names, and records the order of lookups and
// dropped cache entries.
type cachingNamer struct {
	names map[string]*wuphfpb.ChatName
	calls []string
}

func (c *cachingNamer) ChatName(_ context.Context, chat types.JID) *wuphfpb.ChatName {
	c.calls = append(c.calls, "name "+chat.String())
	return c.names[chat.String()]
}

func (c *cachingNamer) Forget(chat types.JID) {
	c.calls = append(c.calls, "forget "+chat.String())
}

// Plan 099: each chat is looked up afresh, and one nothing names (or no
// JID) is left out.
func TestTheDescriberNamesChatsAfresh(t *testing.T) {
	t.Parallel()
	namer := &cachingNamer{names: map[string]*wuphfpb.ChatName{
		"1@g.us": {Kind: wuphfpb.ChatKind_CHAT_KIND_GROUP, Title: "Family"},
	}}
	names := &sessionNamer{}
	d := describer{names: names}
	if got := d.Describe(context.Background(), []string{"1@g.us"}); got != nil {
		t.Fatalf("without a session: %v", got)
	}
	names.set(namer)
	got := d.Describe(context.Background(), []string{"1@g.us", "2@g.us", "not a jid@"})
	if len(got) != 1 || got[0].GetChatId() != "1@g.us" || shown(got[0].GetName()) != "[G] Family" {
		t.Fatalf("Describe() = %v", got)
	}
	want := []string{"forget 1@g.us", "name 1@g.us", "forget 2@g.us", "name 2@g.us"}
	if len(namer.calls) != len(want) {
		t.Fatalf("calls = %v, want %v", namer.calls, want)
	}
	for i := range want {
		if namer.calls[i] != want[i] {
			t.Fatalf("calls = %v, want %v", namer.calls, want)
		}
	}
	names.set(nil)
	if got := d.Describe(context.Background(), []string{"1@g.us"}); got != nil {
		t.Fatalf("after the session: %v", got)
	}
}
