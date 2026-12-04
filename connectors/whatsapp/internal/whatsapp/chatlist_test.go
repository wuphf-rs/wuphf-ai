package whatsappconnector

import (
	"context"
	"errors"
	"testing"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow/types"
)

// fakeChats is a linked account for the chat list.
type fakeChats struct {
	loggedIn    bool
	groupsErr   error
	groups      []*types.GroupInfo
	contactList map[types.JID]types.ContactInfo
	newsletters []*types.NewsletterMetadata
	lids        map[types.JID]types.JID
}

func (f fakeChats) IsLoggedIn() bool { return f.loggedIn }

func (f fakeChats) GetJoinedGroups(context.Context) ([]*types.GroupInfo, error) {
	return f.groups, f.groupsErr
}

func (f fakeChats) GetSubscribedNewsletters(context.Context) ([]*types.NewsletterMetadata, error) {
	return f.newsletters, nil
}

func (f fakeChats) contacts(context.Context) (map[types.JID]types.ContactInfo, error) {
	return f.contactList, nil
}

func (f fakeChats) canonical(_ context.Context, jid types.JID) types.JID {
	if lid, ok := f.lids[jid]; ok {
		return lid
	}
	return jid
}

func TestTheChatListHasGroupsCommunitiesContactsAndChannels(t *testing.T) {
	alice := types.NewJID("15550000001", types.DefaultUserServer)
	channel := &types.NewsletterMetadata{ID: types.NewJID("120363000000000009", types.NewsletterServer)}
	channel.ThreadMeta.Name.Text = "Club news"
	account := fakeChats{
		loggedIn: true,
		groups: []*types.GroupInfo{
			{JID: types.NewJID("120363000000000001", types.GroupServer), GroupName: types.GroupName{Name: "Family"}},
			{
				JID:         types.NewJID("120363000000000002", types.GroupServer),
				GroupName:   types.GroupName{Name: "Street"},
				GroupParent: types.GroupParent{IsParent: true},
			},
		},
		contactList: map[types.JID]types.ContactInfo{alice: {FullName: "Alice"}},
		newsletters: []*types.NewsletterMetadata{channel},
		lids:        map[types.JID]types.JID{alice: types.NewJID("99999", types.HiddenUserServer)},
	}
	chats, err := chatLister{account: func() chatAccount { return account }}.ListChats(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]wuphfpb.ChatKind{}
	for _, chat := range chats {
		got[chat.GetChatId()] = chat.GetName().GetKind()
	}
	want := map[string]wuphfpb.ChatKind{
		"99999@lid":                     wuphfpb.ChatKind_CHAT_KIND_DIRECT,
		"120363000000000001@g.us":       wuphfpb.ChatKind_CHAT_KIND_GROUP,
		"120363000000000002@g.us":       wuphfpb.ChatKind_CHAT_KIND_COMMUNITY,
		"120363000000000009@newsletter": wuphfpb.ChatKind_CHAT_KIND_CHANNEL,
	}
	if len(got) != len(want) {
		t.Fatalf("chats = %v", chats)
	}
	for id, kind := range want {
		if got[id] != kind {
			t.Fatalf("%s: kind %v, want %v (chats %v)", id, got[id], kind, chats)
		}
	}
}

func TestNoChatListUntilTheAccountCanBeRead(t *testing.T) {
	for name, account := range map[string]chatAccount{
		"not linked":    nil,
		"not logged in": fakeChats{},
		"groups failed": fakeChats{loggedIn: true, groupsErr: errors.New("offline")},
	} {
		lister := chatLister{account: func() chatAccount { return account }}
		if chats, err := lister.ListChats(context.Background()); err == nil {
			t.Fatalf("%s: listed %v", name, chats)
		}
	}
}
