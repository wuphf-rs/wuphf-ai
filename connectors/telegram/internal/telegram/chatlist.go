package telegramconnector

import (
	"context"

	"github.com/gotd/td/telegram/query"
	"github.com/gotd/td/tg"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/chatdir"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// dialogLister lists a user session's dialogs for the core (plan 088), as the
// setup's directory does. A bot cannot list its dialogs (messages.getDialogs
// is a user method), so a bot session lists nothing: its chats reach the
// pickers as their messages arrive.
type dialogLister struct {
	api *tg.Client
}

func (l dialogLister) ListChats(ctx context.Context) ([]*wuphfpb.ListedChat, error) {
	var entries []listedDialog
	dialogs := query.GetDialogs(l.api).BatchSize(100).Iter()
	for dialogs.Next(ctx) {
		elem := dialogs.Value()
		if entry, ok := dialogEntry(elem.Dialog, elem.Entities); ok {
			entries = append(entries, entry)
		}
	}
	if err := dialogs.Err(); err != nil {
		return nil, err
	}
	return listedDialogs(entries), nil
}

// listedDialogs are dialogs as the core's chat list holds them.
func listedDialogs(entries []listedDialog) []*wuphfpb.ListedChat {
	out := make([]*wuphfpb.ListedChat, 0, len(entries))
	for _, entry := range entries {
		kind := wuphfpb.ChatKind_CHAT_KIND_GROUP
		switch entry.kind {
		case chatdir.Direct:
			kind = wuphfpb.ChatKind_CHAT_KIND_DIRECT
		case chatdir.Channel:
			kind = wuphfpb.ChatKind_CHAT_KIND_CHANNEL
		}
		out = append(out, &wuphfpb.ListedChat{ChatId: entry.id, Name: &wuphfpb.ChatName{Kind: kind, Title: entry.title}})
	}
	return out
}
