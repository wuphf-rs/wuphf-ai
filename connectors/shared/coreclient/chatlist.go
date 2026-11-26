package coreclient

import (
	"context"
	"strconv"
	"time"

	"github.com/rs/zerolog"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
)

// ChatLister lists every chat the connector's account can see, mirrored or
// not (plan 088), so the settings panel's pickers offer them all. The session
// client asks after each registration and sends the list as ChatListEvent
// pages; the core keeps it and forgets the chats a new list leaves out.
type ChatLister interface {
	// ListChats returns the account's chats. Return an error while the
	// account cannot be read yet (not connected, not logged in): the client
	// asks again later. An empty list means the account has no chats, and
	// the core forgets every chat it knew.
	ListChats(ctx context.Context) ([]*wuphfpb.ListedChat, error)
}

// chatListPageSize is how many chats one ChatListEvent carries, so a large
// account's list stays well under a frame's size limit.
const chatListPageSize = 500

// chatListRetry is the first wait before asking a ChatLister again after an
// error; it doubles up to chatListMaxRetry.
const (
	chatListRetry    = 30 * time.Second
	chatListMaxRetry = 10 * time.Minute
)

// ChatsAdded is the frame reporting chats the account gained since its last
// full list (a group joined, a new direct chat); it forgets nothing.
func ChatsAdded(chats ...*wuphfpb.ListedChat) *wuphfpb.ClientFrame {
	return &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ChatList{ChatList: &wuphfpb.ChatListEvent{Chats: chats}}}
}

// chatListFrames pages a full list into ChatListEvents sharing listID; the
// last page is marked last. No chats is one empty last page.
func chatListFrames(chats []*wuphfpb.ListedChat, listID string) []*wuphfpb.ClientFrame {
	frames := make([]*wuphfpb.ClientFrame, 0, len(chats)/chatListPageSize+1)
	for start := 0; ; start += chatListPageSize {
		end := min(start+chatListPageSize, len(chats))
		frames = append(frames, &wuphfpb.ClientFrame{Body: &wuphfpb.ClientFrame_ChatList{ChatList: &wuphfpb.ChatListEvent{
			Chats:  chats[start:end],
			ListId: listID,
			Last:   end == len(chats),
		}}})
		if end == len(chats) {
			return frames
		}
	}
}

// sendChatList asks lister for the account's chats until it answers or ctx
// (the session) ends, and writes the pages to out. After an error it waits
// `wait`, doubling up to chatListMaxRetry. A nil lister lists none.
func sendChatList(ctx context.Context, lister ChatLister, out chan<- *wuphfpb.ClientFrame, logger zerolog.Logger, wait time.Duration) {
	if lister == nil {
		return
	}
	for {
		chats, err := lister.ListChats(ctx)
		if err == nil {
			listID := strconv.FormatInt(time.Now().UnixNano(), 36)
			for _, frame := range chatListFrames(chats, listID) {
				select {
				case out <- frame:
				case <-ctx.Done():
					return
				}
			}
			logger.Info().Int("chats", len(chats)).Msg("chat list sent to core")
			return
		}
		logger.Warn().Err(err).Dur("retry_in", wait).Msg("could not list the account's chats")
		select {
		case <-time.After(wait):
		case <-ctx.Done():
			return
		}
		wait = min(wait*2, chatListMaxRetry)
	}
}
