package whatsappconnector

import (
	"context"
	"strings"
	"sync"
	"time"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
)

// titleTTL bounds how long a resolved chat name is reused before it is looked
// up again, so a group rename or a contact saved after the thread was created is
// picked up on the next refresh instead of being cached for the session.
const titleTTL = 5 * time.Minute

type cachedTitle struct {
	value *wuphfpb.ChatName
	at    time.Time
}

// chatNamer resolves chat names (as parts, plan 099) through the WhatsApp
// client and caches them with a short TTL, as the normalizer names the chat
// of every inbound message but the name only changes on a group rename,
// newsletter rename, or contact update. The core renders topic names from
// the parts; nothing here tags or decorates one.
type chatNamer struct {
	client *whatsmeow.Client
	mu     sync.RWMutex
	titles map[string]cachedTitle
	// groups keeps the metadata of the last group-info call per group, so a
	// first-sighting report reuses the call the title just made.
	groups map[string]*types.GroupInfo
}

func newChatNamer(client *whatsmeow.Client) *chatNamer {
	return &chatNamer{
		client: client,
		titles: make(map[string]cachedTitle),
		groups: make(map[string]*types.GroupInfo),
	}
}

// Forget drops the cached title and metadata of a chat, so the next lookup
// resolves them again (after a rename, a contact change, a group linked to
// a community; a community's rename reaches its groups' titles once theirs
// expire).
func (n *chatNamer) Forget(chat types.JID) {
	n.mu.Lock()
	delete(n.titles, chat.String())
	delete(n.groups, chat.String())
	n.mu.Unlock()
}

// GroupInfo is the group's metadata from the last group-info call, fetched
// now when there was none.
func (n *chatNamer) GroupInfo(ctx context.Context, group types.JID) *types.GroupInfo {
	n.mu.RLock()
	info, ok := n.groups[group.String()]
	n.mu.RUnlock()
	if ok {
		return info
	}
	return n.fetchGroup(ctx, group)
}

// ChatName is the chat's name as parts, nil when nothing names it.
func (n *chatNamer) ChatName(ctx context.Context, chat types.JID) *wuphfpb.ChatName {
	key := chat.String()
	n.mu.RLock()
	cached, ok := n.titles[key]
	n.mu.RUnlock()
	if ok && time.Since(cached.at) < titleTTL {
		return cached.value
	}
	name := n.resolve(ctx, chat)
	if name != nil {
		n.mu.Lock()
		n.titles[key] = cachedTitle{value: name, at: time.Now()}
		n.mu.Unlock()
	}
	return name
}

// resolve picks a naming strategy from the chat's address space. Each
// WhatsApp chat kind exposes its name through a different client call, so
// dispatching on the JID server keeps adding a new kind to a single switch
// arm.
func (n *chatNamer) resolve(ctx context.Context, chat types.JID) *wuphfpb.ChatName {
	if isStatusBroadcast(chat) {
		return statusName()
	}
	switch chat.Server {
	case types.GroupServer:
		return groupName(n.fetchGroup(ctx, chat), n.cachedGroupName(ctx))
	case types.NewsletterServer:
		return titledName(wuphfpb.ChatKind_CHAT_KIND_CHANNEL, n.newsletterName(ctx, chat))
	default:
		return n.personChatName(ctx, chat)
	}
}

// titledName is a chat named by its own title (a group, a channel); nil
// when the title is unknown.
func titledName(kind wuphfpb.ChatKind, title string) *wuphfpb.ChatName {
	title = strings.TrimSpace(title)
	if title == "" {
		return nil
	}
	return &wuphfpb.ChatName{Kind: kind, Title: title}
}

// fetchGroup reads a group's metadata now and keeps it; nil when it cannot
// be read.
func (n *chatNamer) fetchGroup(ctx context.Context, chat types.JID) *types.GroupInfo {
	info, err := n.client.GetGroupInfo(ctx, chat)
	if err != nil || info == nil {
		return nil
	}
	n.mu.Lock()
	n.groups[chat.String()] = info
	n.mu.Unlock()
	return info
}

// cachedGroupName names a group from its kept metadata, read when there is
// none: a community's name, looked up for each of its groups' titles.
func (n *chatNamer) cachedGroupName(ctx context.Context) groupNamer {
	return func(group types.JID) string {
		if info := n.GroupInfo(ctx, group); info != nil {
			return info.Name
		}
		return ""
	}
}

func (n *chatNamer) newsletterName(ctx context.Context, chat types.JID) string {
	info, err := n.client.GetNewsletterInfo(ctx, chat)
	if err != nil || info == nil {
		return ""
	}
	return info.ThreadMeta.Name.Text
}

// personChatName is a direct chat's name: its person's parts.
func (n *chatNamer) personChatName(ctx context.Context, chat types.JID) *wuphfpb.ChatName {
	number, contact := n.person(ctx, chat)
	return personParts(number, contact, "")
}

// PersonName resolves a person's display name for a mirror header (the sender
// of a group message). The pushHint is the freshest push name carried on the
// triggering message, preferred over the stored one.
func (n *chatNamer) PersonName(ctx context.Context, jid types.JID, pushHint string) string {
	number, contact := n.person(ctx, jid)
	return formatPersonName(number, contact, pushHint)
}

// person is who jid is: the address their number lives under and their
// contact. A LID-addressed person is mapped to its phone JID first, where the
// address-book contact and the real number live; without that step a saved
// contact would be shown as its raw LID id.
//
// The device is stripped first: a message from a contact's linked device carries
// a per-device address (e.g. 1234:5@...), but contacts and LID mappings are keyed
// by the device-less JID, so without this the saved name would be missed and the
// sender shown as a bare number.
func (n *chatNamer) person(ctx context.Context, jid types.JID) (types.JID, types.ContactInfo) {
	jid = jid.ToNonAD()
	number := jid
	if jid.Server == types.HiddenUserServer {
		if pn, err := n.client.Store.LIDs.GetPNForLID(ctx, jid); err == nil && !pn.IsEmpty() {
			number = pn
		}
	}
	contact, err := n.client.Store.Contacts.GetContact(ctx, number)
	if err != nil {
		contact = types.ContactInfo{}
	}
	return number, contact
}

// personParts is a person's name as parts (plan 099): what formatPersonName
// joins into one string, for the core to render. The number is the address's
// user part: the phone number, or the id WhatsApp shows when none is known.
func personParts(jid types.JID, contact types.ContactInfo, pushHint string) *wuphfpb.ChatName {
	push := strings.TrimSpace(pushHint)
	if push == "" {
		push = strings.TrimSpace(contact.PushName)
	}
	return &wuphfpb.ChatName{
		Kind:     wuphfpb.ChatKind_CHAT_KIND_DIRECT,
		Saved:    strings.TrimSpace(contact.FullName),
		Business: strings.TrimSpace(contact.BusinessName),
		Push:     push,
		Number:   jid.User,
	}
}

// formatPersonName renders a person by descending specificity: a saved contact
// shows its address-book name alone; a business shows its name tagged
// "(Business)" instead of an id; an unsaved contact shows its push name with
// the phone number / id in brackets, or just the number when no push name is
// known.
func formatPersonName(jid types.JID, contact types.ContactInfo, pushHint string) string {
	if full := strings.TrimSpace(contact.FullName); full != "" {
		return full
	}
	if business := strings.TrimSpace(contact.BusinessName); business != "" {
		return business + " (Business)"
	}
	push := strings.TrimSpace(pushHint)
	if push == "" {
		push = strings.TrimSpace(contact.PushName)
	}
	if push != "" {
		return push + " (" + jid.User + ")"
	}
	return jid.User
}
