package whatsappconnector

import (
	"context"
	"sync/atomic"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// namesSource names chats as parts and drops a cached name; *chatNamer is
// one.
type namesSource interface {
	ChatName(ctx context.Context, chat types.JID) *wuphfpb.ChatName
	Forget(chat types.JID)
}

// sessionNamer holds the live session's chat namer, for the core's requests
// for chat names (plan 099); nil between sessions.
type sessionNamer struct {
	current atomic.Pointer[namesSource]
}

func (s *sessionNamer) set(namer namesSource) {
	if namer == nil {
		s.current.Store(nil)
		return
	}
	s.current.Store(&namer)
}

// describer answers the core's DescribeChats with the session's namer. Each
// name is looked up afresh (the cached one dropped first), so a /resync sees
// a contact saved since, and the messages that follow carry the same name.
type describer struct {
	names *sessionNamer
}

func (d describer) Describe(ctx context.Context, chatIDs []string) []*wuphfpb.ChatNameEntry {
	current := d.names.current.Load()
	if current == nil {
		return nil
	}
	namer := *current
	var out []*wuphfpb.ChatNameEntry
	for _, chatID := range chatIDs {
		jid, err := types.ParseJID(chatID)
		if err != nil || jid.Server == "" {
			continue
		}
		namer.Forget(jid)
		if name := namer.ChatName(ctx, jid); name != nil {
			out = append(out, &wuphfpb.ChatNameEntry{ChatId: chatID, Name: name})
		}
	}
	return out
}
