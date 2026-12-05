package xconnector

import (
	"context"
	"testing"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/chatdir"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

func userResult(id, name, screenName string) response.XChatUserResult {
	result := response.XChatUserResult{RestID: id}
	if name != "" || screenName != "" {
		result.Result = &response.XChatUser{RestID: id, Core: &response.XChatUserCore{Name: name, ScreenName: screenName}}
	}
	return result
}

func directItem(id string, people ...response.XChatUserResult) *response.XChatInboxItem {
	item := &response.XChatInboxItem{}
	item.ConversationDetail.ConversationID = id
	item.ConversationDetail.ParticipantsResults = people
	return item
}

func groupItem(id, title string, members ...response.XChatUserResult) *response.XChatInboxItem {
	item := &response.XChatInboxItem{}
	item.ConversationDetail.ConversationID = id
	item.ConversationDetail.GroupMetadata = &response.XChatGroupMetadata{GroupName: title}
	item.ConversationDetail.GroupMembersResults = members
	return item
}

func TestDirectoryNamesDirectChatsAndGroups(t *testing.T) {
	dir := NewDirectory("1")
	dir.RecordItem(directItem("1-2", userResult("1", "Me Myself", "me"), userResult("2", "Bob", "bob")))
	dir.RecordItem(groupItem("g9", "Climbers", userResult("1", "Me Myself", "me"), userResult("3", "Carol", "carol")))
	dir.RecordItem(groupItem("g10", "", userResult("2", "Bob", "bob"), userResult("3", "Carol", "carol")))

	direct := dir.ChatName("1-2")
	if direct.GetKind() != wuphfpb.ChatKind_CHAT_KIND_DIRECT || direct.GetTitle() != "Bob" || direct.GetUsername() != "bob" {
		t.Fatalf("direct name = %v", direct)
	}
	group := dir.ChatName("g9")
	if group.GetKind() != wuphfpb.ChatKind_CHAT_KIND_GROUP || group.GetTitle() != "Climbers" || group.GetUsername() != "" {
		t.Fatalf("group name = %v", group)
	}
	if untitled := dir.ChatName("g10"); untitled.GetTitle() != "Bob, Carol" {
		t.Fatalf("an untitled group is named by its members, got %v", untitled)
	}
	if dir.ChatName("unknown") != nil {
		t.Fatal("an unknown chat has no name")
	}
	if !dir.IsGroup("g9") || dir.IsGroup("1-2") {
		t.Fatal("IsGroup")
	}
	if dir.UserName("1") != "Me" || dir.UserName("3") != "Carol" || dir.UserName("4") != "" {
		t.Fatal("UserName")
	}
}

func TestDirectoryRenames(t *testing.T) {
	dir := NewDirectory("1")
	dir.RecordItem(groupItem("g9", "Climbers"))
	if dir.RecordTitle("g9", "Climbers") {
		t.Fatal("the same title is no change")
	}
	if !dir.RecordTitle("g9", "Boulderers") || dir.ChatName("g9").GetTitle() != "Boulderers" {
		t.Fatal("a new title is recorded")
	}
}

func TestDirectPeer(t *testing.T) {
	for _, tc := range []struct {
		chat, own, peer string
		ok              bool
	}{
		{"1-2", "1", "2", true},
		{"1-2", "2", "1", true},
		{"1-2", "3", "", false},
		{"g1", "1", "", false},
		{"1-x", "1", "", false},
	} {
		peer, ok := directPeer(tc.chat, tc.own)
		if peer != tc.peer || ok != tc.ok {
			t.Errorf("directPeer(%q, %q) = %q, %v", tc.chat, tc.own, peer, ok)
		}
	}
}

type fakeUsers struct{ asked [][]string }

func (f *fakeUsers) GetUsersByIdsForXChat(_ context.Context, variables *payload.GetUsersByIdsForXChatVariables) (*response.GetUsersByIdsForXChatResponse, error) {
	f.asked = append(f.asked, variables.IDs)
	var resp response.GetUsersByIdsForXChatResponse
	for _, id := range variables.IDs {
		result := userResult(id, "User "+id, "user"+id)
		resp.Data.GetMemberResults.Results = append(resp.Data.GetMemberResults.Results, response.XChatMemberResult{MemberResults: &result})
	}
	return &resp, nil
}

func TestDirectoryFetchesMissingNames(t *testing.T) {
	dir := NewDirectory("1")
	// A one-to-one chat known only by id names its peer from the id.
	dir.RecordItem(directItem("1-2"))
	dir.RecordItem(groupItem("g9", "Climbers", userResult("3", "", "")))
	if missing := dir.MissingUsers(); len(missing) != 2 || missing[0] != "2" || missing[1] != "3" {
		t.Fatalf("missing = %v", missing)
	}
	users := &fakeUsers{}
	if err := dir.FetchMissingUsers(context.Background(), users); err != nil {
		t.Fatal(err)
	}
	if len(users.asked) != 1 || len(dir.MissingUsers()) != 0 {
		t.Fatalf("asked %v, still missing %v", users.asked, dir.MissingUsers())
	}
	if dir.ChatName("1-2").GetTitle() != "User 2" {
		t.Fatalf("direct chat named %v", dir.ChatName("1-2"))
	}
}

func TestDirectoryListsChats(t *testing.T) {
	dir := NewDirectory("1")
	dir.RecordItem(directItem("1-2", userResult("2", "Bob", "bob")))
	dir.RecordItem(groupItem("g9", "Climbers"))
	listed := dir.Listed()
	if len(listed) != 2 || listed[0].GetChatId() != "1-2" || listed[1].GetName().GetTitle() != "Climbers" {
		t.Fatalf("listed = %v", listed)
	}
	// A chat whose name is unknown is still listed with a name: the core
	// refuses a nameless one ("listed chat name required").
	dir.RecordItem(groupItem("g11", ""))
	dir.RecordItem(directItem("1-5"))
	for _, chat := range dir.Listed() {
		if chat.GetName() == nil || chat.GetName().GetKind() == wuphfpb.ChatKind_CHAT_KIND_UNSPECIFIED {
			t.Fatalf("listed chat %s has no name", chat.GetChatId())
		}
	}
	if name := dir.Listed()[1].GetName(); name.GetTitle() != "1-5" || name.GetKind() != wuphfpb.ChatKind_CHAT_KIND_DIRECT {
		t.Fatalf("an unnamed direct chat is listed by its id, got %v", name)
	}
	if name := dir.Listed()[2].GetName(); name.GetTitle() != "g11" || name.GetKind() != wuphfpb.ChatKind_CHAT_KIND_GROUP {
		t.Fatalf("an unnamed group is listed by its id, got %v", name)
	}
	dir = NewDirectory("1")
	dir.RecordItem(directItem("1-2", userResult("2", "Bob", "bob")))
	dir.RecordItem(groupItem("g9", "Climbers"))
	chats := dir.DirectoryChats("x-main")
	if len(chats) != 2 || chats[0].Title != "Bob (@bob)" || chats[0].Kind != chatdir.Direct || chats[1].Kind != chatdir.Group {
		t.Fatalf("directory chats = %+v", chats)
	}
	if chats[0].Chat != chatdir.ChatRef("x-main", "1-2") {
		t.Fatalf("chat ref = %q", chats[0].Chat)
	}
}

func TestNextInboxCursor(t *testing.T) {
	page := response.XChatInboxPage{InboxCursor: response.XChatInboxCursor{CursorID: "c", GraphSnapshotID: "g"}}
	if cursor := nextInboxCursor(page); cursor == nil || cursor.CursorId != "c" || cursor.GraphSnapshotId != "g" {
		t.Fatalf("cursor = %+v", cursor)
	}
	page.InboxCursor.PullFinished = true
	if nextInboxCursor(page) != nil {
		t.Fatal("a finished pull has no next page")
	}
	if nextInboxCursor(response.XChatInboxPage{InboxCursor: response.XChatInboxCursor{GraphSnapshotID: "g"}}) != nil {
		t.Fatal("a terminal page may omit the cursor")
	}
}
