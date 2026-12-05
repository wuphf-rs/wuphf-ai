package xconnector

import (
	"cmp"
	"context"
	"slices"
	"strings"
	"sync"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/chatdir"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

// Directory is what the connector knows of the account's conversations and
// the people in them, learnt from the inbox and the events: enough to name a
// chat (plan 099 parts), label a sender, and list the chats. It decides
// nothing about routing.
type Directory struct {
	ownID string

	mu    sync.Mutex
	users map[string]person
	chats map[string]*chat
}

type person struct {
	name       string
	screenName string
}

type chat struct {
	id    string
	group bool
	title string
	// members are the other people in the chat, by user id.
	members []string
}

// NewDirectory is an empty directory for the account ownID.
func NewDirectory(ownID string) *Directory {
	return &Directory{ownID: ownID, users: make(map[string]person), chats: make(map[string]*chat)}
}

// RecordItem records an inbox item's conversation and its people.
func (d *Directory) RecordItem(item *response.XChatInboxItem) {
	detail := item.ConversationDetail
	if item.ConversationUnavailable || detail.ConversationID == "" {
		return
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	entry := d.chatLocked(detail.ConversationID)
	people := detail.ParticipantsResults
	if detail.GroupMetadata != nil {
		entry.group = true
		entry.title = strings.TrimSpace(detail.GroupMetadata.GroupName)
		people = append(slices.Clone(detail.GroupMembersResults), detail.GroupAdminsResults...)
	}
	var members []string
	for _, result := range people {
		id := d.recordUserResultLocked(result)
		if id != "" && id != d.ownID && !slices.Contains(members, id) {
			members = append(members, id)
		}
	}
	if len(members) > 0 {
		entry.members = members
	}
}

// RecordUserResult records one person from an XChat user result.
func (d *Directory) RecordUserResult(result response.XChatUserResult) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.recordUserResultLocked(result)
}

func (d *Directory) recordUserResultLocked(result response.XChatUserResult) string {
	id := strings.TrimSpace(result.RestID)
	user := twittermeow.ConvertXChatUserToUser(result.Result)
	if user != nil && id == "" {
		id = strings.TrimSpace(user.IDStr)
	}
	if id == "" {
		return ""
	}
	known := d.users[id]
	if user != nil {
		known.name = cmp.Or(strings.TrimSpace(user.Name), known.name)
		known.screenName = cmp.Or(strings.TrimSpace(user.ScreenName), known.screenName)
	}
	d.users[id] = known
	return id
}

// RecordTitle records a group's new title, reporting whether it changed.
func (d *Directory) RecordTitle(chatID, title string) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	entry := d.chatLocked(chatID)
	title = strings.TrimSpace(title)
	if entry.title == title {
		return false
	}
	entry.group, entry.title = true, title
	return true
}

// chatLocked is the chat's entry, created when unknown. A one-to-one
// conversation's id is "<id>-<id>", which names the peer before any detail
// arrives.
func (d *Directory) chatLocked(chatID string) *chat {
	entry, ok := d.chats[chatID]
	if !ok {
		entry = &chat{id: chatID}
		if peer, ok := directPeer(chatID, d.ownID); ok {
			entry.members = []string{peer}
		}
		d.chats[chatID] = entry
	}
	return entry
}

// directPeer is the other person of a one-to-one conversation id.
func directPeer(chatID, ownID string) (string, bool) {
	first, second, ok := strings.Cut(chatID, "-")
	if !ok || !isDigits(first) || !isDigits(second) {
		return "", false
	}
	switch ownID {
	case first:
		return second, true
	case second:
		return first, true
	}
	return "", false
}

func isDigits(s string) bool {
	if s == "" {
		return false
	}
	for _, r := range s {
		if r < '0' || r > '9' {
			return false
		}
	}
	return true
}

// MissingUsers are the people the directory has an id for but no name.
func (d *Directory) MissingUsers() []string {
	d.mu.Lock()
	defer d.mu.Unlock()
	seen := make(map[string]bool)
	var missing []string
	add := func(id string) {
		if id == "" || seen[id] {
			return
		}
		seen[id] = true
		if p := d.users[id]; p.name == "" && p.screenName == "" {
			missing = append(missing, id)
		}
	}
	for _, entry := range d.chats {
		for _, id := range entry.members {
			add(id)
		}
	}
	slices.Sort(missing)
	return missing
}

// userFetcher is the client's user lookup; *twittermeow.Client is one.
type userFetcher interface {
	GetUsersByIdsForXChat(ctx context.Context, variables *payload.GetUsersByIdsForXChatVariables) (*response.GetUsersByIdsForXChatResponse, error)
}

// FetchMissingUsers looks up the people the directory has no name for, in
// batches.
func (d *Directory) FetchMissingUsers(ctx context.Context, fetcher userFetcher) error {
	missing := d.MissingUsers()
	const batch = 100
	for start := 0; start < len(missing); start += batch {
		ids := missing[start:min(start+batch, len(missing))]
		resp, err := fetcher.GetUsersByIdsForXChat(ctx, payload.NewGetUsersByIdsForXChatVariables(ids))
		if err != nil {
			return err
		}
		for _, result := range resp.Data.GetMemberResults.Results {
			if result.MemberResults != nil {
				d.RecordUserResult(*result.MemberResults)
			}
		}
	}
	return nil
}

// UserName is a person's display name, else their handle; "Me" for the
// account itself; empty when unknown.
func (d *Directory) UserName(userID string) string {
	if userID != "" && userID == d.ownID {
		return "Me"
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	p := d.users[userID]
	if p.name != "" {
		return p.name
	}
	if p.screenName != "" {
		return "@" + p.screenName
	}
	return ""
}

// ChatName is the chat's name as parts (plan 099): a one-to-one chat's peer
// (display name and handle), a group's title, or its members' names when it
// has none. Nil when nothing is known.
func (d *Directory) ChatName(chatID string) *wuphfpb.ChatName {
	d.mu.Lock()
	entry, ok := d.chats[chatID]
	if !ok {
		d.mu.Unlock()
		return nil
	}
	group, title, members := entry.group, entry.title, slices.Clone(entry.members)
	d.mu.Unlock()
	if group {
		if title == "" {
			var names []string
			for _, id := range members {
				if name := d.UserName(id); name != "" {
					names = append(names, name)
				}
			}
			title = strings.Join(names, ", ")
		}
		if title == "" {
			return nil
		}
		return &wuphfpb.ChatName{Kind: wuphfpb.ChatKind_CHAT_KIND_GROUP, Title: title}
	}
	if len(members) == 0 {
		return nil
	}
	d.mu.Lock()
	peer := d.users[members[0]]
	d.mu.Unlock()
	name := cmp.Or(peer.name, peer.screenName)
	if name == "" {
		return nil
	}
	return &wuphfpb.ChatName{Kind: wuphfpb.ChatKind_CHAT_KIND_DIRECT, Title: name, Username: peer.screenName}
}

// IsGroup reports whether the chat is a group.
func (d *Directory) IsGroup(chatID string) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	entry, ok := d.chats[chatID]
	return ok && entry.group
}

// Known reports whether the directory has seen the chat.
func (d *Directory) Known(chatID string) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	_, ok := d.chats[chatID]
	return ok
}

// ChatIDs are every known chat's id, sorted.
func (d *Directory) ChatIDs() []string {
	d.mu.Lock()
	defer d.mu.Unlock()
	ids := make([]string, 0, len(d.chats))
	for id := range d.chats {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	return ids
}

// Listed is every known chat for the core's chat list (plan 088). The core
// requires every listed chat to have a name: a chat whose name is not known
// yet is listed by its kind and its id, until its name arrives.
func (d *Directory) Listed() []*wuphfpb.ListedChat {
	ids := d.ChatIDs()
	out := make([]*wuphfpb.ListedChat, 0, len(ids))
	for _, id := range ids {
		name := d.ChatName(id)
		if name == nil {
			kind := wuphfpb.ChatKind_CHAT_KIND_DIRECT
			if d.IsGroup(id) {
				kind = wuphfpb.ChatKind_CHAT_KIND_GROUP
			}
			name = &wuphfpb.ChatName{Kind: kind, Title: id}
		}
		out = append(out, &wuphfpb.ListedChat{ChatId: id, Name: name})
	}
	return out
}

// DirectoryChats are the known chats for setup's chat file, by title.
func (d *Directory) DirectoryChats(connectorID string) []chatdir.Chat {
	ids := d.ChatIDs()
	out := make([]chatdir.Chat, 0, len(ids))
	for _, id := range ids {
		kind, title := chatdir.Direct, id
		if name := d.ChatName(id); name != nil {
			title = name.Title
			if name.Username != "" {
				title += " (@" + name.Username + ")"
			}
		}
		if d.IsGroup(id) {
			kind = chatdir.Group
		}
		out = append(out, chatdir.Chat{Chat: chatdir.ChatRef(connectorID, id), Title: title, Kind: kind})
	}
	slices.SortFunc(out, func(a, b chatdir.Chat) int {
		return cmp.Or(cmp.Compare(strings.ToLower(a.Title), strings.ToLower(b.Title)), cmp.Compare(a.Chat, b.Chat))
	})
	return out
}
