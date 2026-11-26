package instagramconnector

import (
	"context"
	"strings"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-meta/pkg/instameow/slidetypes"
)

// chatLister lists the inbox's threads for the core (plan 088): the pages past
// the first one the account loaded with are fetched into the connector's
// thread directory, as the setup does, and every thread it then knows is
// listed. A new thread arrives with a message, which the core sees anyway,
// so nothing is reported between lists.
type chatLister struct {
	pager   mailboxPager
	viewer  int64
	mailbox *slidetypes.Mailbox
	threads *ThreadDirectory
}

func (l chatLister) ListChats(ctx context.Context) ([]*wuphfpb.ListedChat, error) {
	// A failed page fails the list: a partial one would make the core
	// forget the threads past it. The session client asks again.
	if err := recordInbox(ctx, nil, l.pager, l.viewer, l.mailbox, l.threads); err != nil {
		return nil, err
	}
	return listedChats(l.threads.Threads()), nil
}

// listedChats are the threads as the core's chat list holds them.
func listedChats(threads []ListedThread) []*wuphfpb.ListedChat {
	out := make([]*wuphfpb.ListedChat, 0, len(threads))
	for _, thread := range threads {
		kind := wuphfpb.ChatKind_CHAT_KIND_DIRECT
		if thread.IsGroup {
			kind = wuphfpb.ChatKind_CHAT_KIND_GROUP
		}
		out = append(out, &wuphfpb.ListedChat{
			ChatId: thread.ChatID,
			Title:  strings.TrimSpace(thread.Title),
			Kind:   kind,
		})
	}
	return out
}
