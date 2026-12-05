package xconnector

import (
	"context"
	"errors"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// prober answers the core's health probes (plan 079) from the directory: a
// conversation in the inbox is one the account is in and may write to. X
// has no topics.
type prober struct{ dir *Directory }

func (p prober) Probe(_ context.Context, chatIDs []string) []*wuphfpb.ChatFacts {
	facts := make([]*wuphfpb.ChatFacts, 0, len(chatIDs))
	for _, chatID := range chatIDs {
		fact := &wuphfpb.ChatFacts{
			ChatId:          chatID,
			Forum:           coreclient.Fact(false),
			CanCreateTopics: coreclient.Fact(false),
		}
		if p.dir.Known(chatID) {
			fact.Exists, fact.Member, fact.CanSend = coreclient.Fact(true), coreclient.Fact(true), coreclient.Fact(true)
		} else {
			// Message requests and conversations past the inbox walk are not
			// in the directory: unknown, not "no".
			fact.Detail = "not in the X inbox the connector read (a message request, or an old conversation)"
		}
		facts = append(facts, fact)
	}
	return facts
}

// chatLister lists the inbox for the core (plan 088).
type chatLister struct{ dir *Directory }

func (l chatLister) ListChats(context.Context) ([]*wuphfpb.ListedChat, error) {
	chats := l.dir.Listed()
	if len(chats) == 0 {
		// An empty list makes the core forget every chat; an inbox that
		// read nothing is more likely not loaded than empty.
		return nil, errors.New("the X inbox is not loaded yet")
	}
	return chats, nil
}

// describer answers the core's requests for chat names (plan 099).
type describer struct{ dir *Directory }

func (d describer) Describe(_ context.Context, chatIDs []string) []*wuphfpb.ChatNameEntry {
	var entries []*wuphfpb.ChatNameEntry
	for _, chatID := range chatIDs {
		if name := d.dir.ChatName(chatID); name != nil {
			entries = append(entries, &wuphfpb.ChatNameEntry{ChatId: chatID, Name: name})
		}
	}
	return entries
}
