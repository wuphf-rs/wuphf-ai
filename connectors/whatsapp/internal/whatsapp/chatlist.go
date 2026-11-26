package whatsappconnector

import (
	"context"
	"errors"
	"fmt"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/chatdir"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
)

// chatAccount is what the chat list reads from the linked account;
// *whatsmeow.Client is one.
type chatAccount interface {
	IsLoggedIn() bool
	GetJoinedGroups(context.Context) ([]*types.GroupInfo, error)
	GetSubscribedNewsletters(context.Context) ([]*types.NewsletterMetadata, error)
	contacts(context.Context) (map[types.JID]types.ContactInfo, error)
	canonical(context.Context, types.JID) types.JID
}

// chatLister lists the account's chats for the core (plan 088), as the setup's
// directory does: the joined groups and communities, the saved contacts and
// the followed channels, by their canonical ids. A chat that appears later
// arrives with a message, which the core sees anyway; the next session lists
// it.
type chatLister struct {
	account func() chatAccount
}

func newChatLister(client *linkedClient) chatLister {
	return chatLister{account: func() chatAccount {
		if current := client.current.Load(); current != nil {
			return whatsmeowChats{Client: current, identity: newIdentityResolver(current)}
		}
		return nil
	}}
}

func (l chatLister) ListChats(ctx context.Context) ([]*wuphfpb.ListedChat, error) {
	account := l.account()
	// Until the account is linked and logged in nothing can be read; an
	// error makes the session client ask again rather than forget every chat.
	if account == nil || !account.IsLoggedIn() {
		return nil, errors.New("no WhatsApp account is logged in yet")
	}
	groups, err := account.GetJoinedGroups(ctx)
	if err != nil {
		return nil, fmt.Errorf("fetch the groups: %w", err)
	}
	contacts, err := account.contacts(ctx)
	if err != nil {
		return nil, fmt.Errorf("read the contacts: %w", err)
	}
	// Channels are worth listing but not worth failing the list for.
	newsletters, _ := account.GetSubscribedNewsletters(ctx)
	chats := accountChats(groups, contacts, newsletters, func(jid types.JID) types.JID {
		return account.canonical(ctx, jid)
	})
	out := make([]*wuphfpb.ListedChat, 0, len(chats))
	for _, chat := range chats {
		out = append(out, &wuphfpb.ListedChat{ChatId: chat.id, Title: chat.title, Kind: listedKind(chat.kind)})
	}
	return out, nil
}

// listedKind is a directory kind as the core's chat list names it.
func listedKind(kind chatdir.Kind) wuphfpb.ChatKind {
	switch kind {
	case chatdir.Direct:
		return wuphfpb.ChatKind_CHAT_KIND_DIRECT
	case chatdir.Channel:
		return wuphfpb.ChatKind_CHAT_KIND_CHANNEL
	case chatdir.Community:
		return wuphfpb.ChatKind_CHAT_KIND_COMMUNITY
	default:
		return wuphfpb.ChatKind_CHAT_KIND_GROUP
	}
}

// whatsmeowChats reads the chat list from a linked whatsmeow client.
type whatsmeowChats struct {
	*whatsmeow.Client
	identity *whatsmeowIdentity
}

func (w whatsmeowChats) contacts(ctx context.Context) (map[types.JID]types.ContactInfo, error) {
	return w.Store.Contacts.GetAllContacts(ctx)
}

func (w whatsmeowChats) canonical(ctx context.Context, jid types.JID) types.JID {
	return w.identity.Canonical(ctx, jid)
}
