package instagramconnector

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"sync"

	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-meta/pkg/instameow"
	"go.mau.fi/mautrix-meta/pkg/instameow/slidetypes"
)

// ThreadFetcher is the subset of the instameow client the directory uses to
// fill a cache miss. *instameow.Client satisfies it.
type ThreadFetcher interface {
	GetThread(context.Context, *slidetypes.GetThreadInfoRequest) (*slidetypes.ThreadInfoResponse, error)
	FetchThreadID(ctx context.Context, threadFBID int64) (*instameow.ThreadIGIDs, error)
}

// ErrThreadUnknown is returned when a thread cannot be resolved even after
// asking Instagram, so retrying will not help.
var ErrThreadUnknown = errors.New("instagram thread unknown")

// ThreadDirectory translates between Instagram's three thread ids and remembers
// what a chat title is built from. Instagram addresses one thread three ways:
//
//   - the FB thread key (int64), stable and the connector's chat id, so the
//     core's routing rules and copy mappings survive the protocol change;
//   - the short IG id, which deltas carry and text sends, edits and
//     reactions address;
//   - the long IG id, which unsends address.
//
// Messages carry neither thread names nor the peer's name, while the core only
// learns a chat's name through MessageCreateEvent.chat_name, so the directory
// also keeps each thread's name ready for every create event.
type ThreadDirectory struct {
	fetcher   ThreadFetcher
	ownUserID int64

	mu      sync.Mutex
	byShort map[string]int64
	threads map[int64]*threadEntry
	users   map[int64]string
	// handles are users' Instagram handles, by user.
	handles map[int64]string
}

type threadEntry struct {
	shortID string
	longID  string
	title   string
	isGroup bool
	// username is a one-to-one thread's peer's handle, when known.
	username string
}

func NewThreadDirectory(fetcher ThreadFetcher, ownUserID int64) *ThreadDirectory {
	return &ThreadDirectory{
		fetcher:   fetcher,
		ownUserID: ownUserID,
		byShort:   map[string]int64{},
		threads:   map[int64]*threadEntry{},
		users:     map[int64]string{},
		handles:   map[int64]string{},
	}
}

// RecordMailbox primes the directory from the inbox listing so the threads
// people are active in resolve without a round trip.
func (d *ThreadDirectory) RecordMailbox(mailbox *slidetypes.Mailbox) {
	if mailbox == nil {
		return
	}
	for _, edge := range mailbox.ThreadsByFolder.Edges {
		d.RecordThread(edge.Node.AsIGDirectThread)
	}
	for _, pinned := range mailbox.PinnedThreadsV2 {
		d.RecordThread(pinned.AsIGDirectThread)
	}
}

// RecordThread stores everything a full thread object says about ids, title
// and participants.
func (d *ThreadDirectory) RecordThread(info *slidetypes.ThreadInfo) {
	if info == nil || info.ThreadKey == 0 {
		return
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	entry := d.entryLocked(info.ThreadKey)
	entry.isGroup = info.IsGroup
	if info.ID != "" {
		entry.shortID = info.ID
		d.byShort[info.ID] = info.ThreadKey
	}
	if info.ThreadID != "" {
		entry.longID = info.ThreadID
	}
	for _, user := range info.Users {
		d.recordUserLocked(user)
	}
	entry.title = cmp.Or(info.ThreadTitle, d.peerNameLocked(info), entry.title)
	entry.username = cmp.Or(d.peerHandleLocked(info), entry.username)
}

// RecordTitle applies a rename (or a member change that carries the current
// name) to a thread already known by its short id.
func (d *ThreadDirectory) RecordTitle(shortID, title string) {
	if title == "" {
		return
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	if threadKey, ok := d.byShort[shortID]; ok {
		d.threads[threadKey].title = title
	}
}

// RecordUser remembers a user's display name from any user object an event
// carries.
func (d *ThreadDirectory) RecordUser(user *slidetypes.User) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.recordUserLocked(user)
}

// ResolveShort maps a delta's short thread id to the thread key, asking
// Instagram for the thread when it has not been seen yet.
func (d *ThreadDirectory) ResolveShort(ctx context.Context, shortID string) (int64, error) {
	if shortID == "" {
		return 0, fmt.Errorf("%w: empty thread id", ErrThreadUnknown)
	}
	d.mu.Lock()
	threadKey, ok := d.byShort[shortID]
	d.mu.Unlock()
	if ok {
		return threadKey, nil
	}
	resp, err := d.fetcher.GetThread(ctx, slidetypes.MakeGetThreadInfoRequest(shortID))
	if err != nil {
		return 0, fmt.Errorf("fetch Instagram thread %s: %w", shortID, err)
	}
	info := resp.ThreadInfo.AsIGDirectThread
	if info == nil || info.ThreadKey == 0 {
		return 0, fmt.Errorf("%w: %s", ErrThreadUnknown, shortID)
	}
	// The listing may omit the short id; the one asked for is authoritative.
	if info.ID == "" {
		info.ID = shortID
	}
	d.RecordThread(info)
	return info.ThreadKey, nil
}

// ShortID returns the short id a send, edit or reaction addresses.
func (d *ThreadDirectory) ShortID(ctx context.Context, threadKey int64) (string, error) {
	entry, err := d.addressable(ctx, threadKey)
	if err != nil {
		return "", err
	}
	return entry.shortID, nil
}

// LongID returns the long id an unsend addresses.
func (d *ThreadDirectory) LongID(ctx context.Context, threadKey int64) (string, error) {
	entry, err := d.addressable(ctx, threadKey)
	if err != nil {
		return "", err
	}
	return entry.longID, nil
}

// addressable returns a snapshot of the thread's ids, fetching both string ids
// when either is missing (the mailbox listing does not always carry the long
// id).
func (d *ThreadDirectory) addressable(ctx context.Context, threadKey int64) (threadEntry, error) {
	d.mu.Lock()
	if entry, ok := d.threads[threadKey]; ok && entry.shortID != "" && entry.longID != "" {
		snapshot := *entry
		d.mu.Unlock()
		return snapshot, nil
	}
	d.mu.Unlock()
	ids, err := d.fetcher.FetchThreadID(ctx, threadKey)
	if errors.Is(err, instameow.ErrThreadNotFound) {
		return threadEntry{}, fmt.Errorf("%w: %d: %w", ErrThreadUnknown, threadKey, err)
	} else if err != nil {
		return threadEntry{}, fmt.Errorf("fetch Instagram thread ids for %d: %w", threadKey, err)
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	entry := d.entryLocked(threadKey)
	entry.shortID, entry.longID = ids.ShortID, ids.LongID
	d.byShort[ids.ShortID] = threadKey
	return *entry, nil
}

// Refresh asks Instagram for the thread again and records what it says, so
// a rename or a peer's new name since is known (plan 099: the core asks
// before a /resync).
func (d *ThreadDirectory) Refresh(ctx context.Context, threadKey int64) error {
	entry, err := d.addressable(ctx, threadKey)
	if err != nil {
		return err
	}
	resp, err := d.fetcher.GetThread(ctx, slidetypes.MakeGetThreadInfoRequest(entry.shortID))
	if err != nil {
		return fmt.Errorf("fetch Instagram thread %d: %w", threadKey, err)
	}
	info := resp.ThreadInfo.AsIGDirectThread
	if info == nil || info.ThreadKey != threadKey {
		return fmt.Errorf("%w: %d", ErrThreadUnknown, threadKey)
	}
	if info.ID == "" {
		info.ID = entry.shortID
	}
	d.RecordThread(info)
	return nil
}

// ChatName is the thread's name as parts (plan 099): its title (a
// one-to-one thread's, its peer's name), its kind, and the peer's handle.
// Nil when unknown.
func (d *ThreadDirectory) ChatName(threadKey int64) *wuphfpb.ChatName {
	d.mu.Lock()
	defer d.mu.Unlock()
	entry, ok := d.threads[threadKey]
	if !ok || strings.TrimSpace(entry.title) == "" {
		return nil
	}
	return threadName(strings.TrimSpace(entry.title), entry.isGroup, entry.username)
}

// threadName is a thread's name as parts.
func threadName(title string, isGroup bool, username string) *wuphfpb.ChatName {
	kind := wuphfpb.ChatKind_CHAT_KIND_DIRECT
	if isGroup {
		kind = wuphfpb.ChatKind_CHAT_KIND_GROUP
		username = ""
	}
	return &wuphfpb.ChatName{Kind: kind, Title: title, Username: username}
}

// ListedThread is a thread the directory knows, for setup's chat list.
type ListedThread struct {
	// ChatID is the connector's chat id (the thread key).
	ChatID  string
	Title   string
	IsGroup bool
	// Username is a one-to-one thread's peer's handle, when known.
	Username string
}

// Threads are the threads the directory knows, ordered by chat id; an
// untitled one has an empty title.
func (d *ThreadDirectory) Threads() []ListedThread {
	d.mu.Lock()
	defer d.mu.Unlock()
	out := make([]ListedThread, 0, len(d.threads))
	for threadKey, entry := range d.threads {
		out = append(out, ListedThread{ChatID: formatThreadKey(threadKey), Title: entry.title, IsGroup: entry.isGroup, Username: entry.username})
	}
	slices.SortFunc(out, func(a, b ListedThread) int { return cmp.Compare(a.ChatID, b.ChatID) })
	return out
}

// UserName returns the display name recorded for a user, or "" when unknown.
func (d *ThreadDirectory) UserName(userID int64) string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.users[userID]
}

func (d *ThreadDirectory) entryLocked(threadKey int64) *threadEntry {
	entry, ok := d.threads[threadKey]
	if !ok {
		entry = &threadEntry{}
		d.threads[threadKey] = entry
	}
	return entry
}

func (d *ThreadDirectory) recordUserLocked(user *slidetypes.User) {
	if user == nil || user.InteropMessagingUserFBID == 0 {
		return
	}
	if name := cmp.Or(user.FullName, user.Username); name != "" {
		d.users[user.InteropMessagingUserFBID] = name
	}
	if user.Username != "" {
		d.handles[user.InteropMessagingUserFBID] = user.Username
	}
}

// peerNameLocked names a one-to-one thread after the participant who is not
// the account owner; Instagram leaves such threads untitled.
func (d *ThreadDirectory) peerNameLocked(info *slidetypes.ThreadInfo) string {
	if info.IsGroup {
		return ""
	}
	for _, user := range info.Users {
		if user != nil && user.InteropMessagingUserFBID != d.ownUserID {
			if name := d.users[user.InteropMessagingUserFBID]; name != "" {
				return name
			}
		}
	}
	return ""
}

// peerHandleLocked is a one-to-one thread's peer's handle, "" when unknown.
func (d *ThreadDirectory) peerHandleLocked(info *slidetypes.ThreadInfo) string {
	if info.IsGroup {
		return ""
	}
	for _, user := range info.Users {
		if user != nil && user.InteropMessagingUserFBID != d.ownUserID {
			return d.handles[user.InteropMessagingUserFBID]
		}
	}
	return ""
}

func formatThreadKey(threadKey int64) string {
	return strconv.FormatInt(threadKey, 10)
}
