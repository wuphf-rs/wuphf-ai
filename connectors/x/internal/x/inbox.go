package xconnector

import (
	"context"
	"errors"
	"fmt"

	"github.com/rs/zerolog"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

// maxInboxPages bounds the inbox walk: a large inbox ends there.
const maxInboxPages = 40

// inboxReader is the client's inbox paging; *twittermeow.Client is one.
type inboxReader interface {
	GetInitialXChatPage(ctx context.Context, variables *payload.GetInitialXChatPageQueryVariables) (*response.GetInitialXChatPageQueryResponse, error)
	GetInboxPageRequest(ctx context.Context, variables *payload.GetInboxPageRequestQueryVariables) (*response.GetInboxPageRequestQueryResponse, error)
}

// walkInbox calls visit with each inbox page, newest first, until the last
// or maxInboxPages.
func walkInbox(ctx context.Context, reader inboxReader, visit func(response.XChatInboxPage) error) error {
	first, err := reader.GetInitialXChatPage(ctx, payload.NewInitialXChatPageQueryVariables(""))
	if err != nil {
		return fmt.Errorf("fetch the XChat inbox: %w", err)
	}
	page := first.Data.GetInboxPage
	for pages := 1; ; pages++ {
		if err := visit(page); err != nil {
			return err
		}
		cursor := nextInboxCursor(page)
		if cursor == nil || pages >= maxInboxPages {
			return nil
		}
		next, err := reader.GetInboxPageRequest(ctx, payload.NewInboxPageRequestQueryVariables(cursor))
		if err != nil {
			return fmt.Errorf("fetch the XChat inbox's page %d: %w", pages+1, err)
		}
		page = next.Data.GetInboxPage
	}
}

// nextInboxCursor is where the next inbox page starts; nil after the last.
// As upstream's nextXChatInboxCursor: a terminal page may omit the cursor
// without setting pull_finished.
func nextInboxCursor(page response.XChatInboxPage) *payload.XChatCursor {
	cursor := page.InboxCursor
	if cursor.PullFinished || cursor.CursorID == "" || cursor.GraphSnapshotID == "" {
		return nil
	}
	return &payload.XChatCursor{CursorId: cursor.CursorID, GraphSnapshotId: cursor.GraphSnapshotID}
}

// importInbox records every inbox conversation in dir and reads its key
// changes, so its messages can be decrypted, and returns the newest sequence
// id X reports. It replays no message: what arrived while the connector was
// down is catch-up's (catchup.go).
func importInbox(ctx context.Context, client *twittermeow.Client, dir *Directory, logger zerolog.Logger) (string, error) {
	processor := client.GetXChatProcessor()
	conversations, keyFailures := 0, 0
	newest := ""
	err := walkInbox(ctx, client, func(page response.XChatInboxPage) error {
		if page.MaxUserSequenceID != nil {
			newest = newestSequence(newest, *page.MaxUserSequenceID)
		}
		for i := range page.Items {
			item := &page.Items[i]
			if item.ConversationUnavailable || item.ConversationDetail.ConversationID == "" {
				continue
			}
			dir.RecordItem(item)
			conversations++
			if err := processor.ProcessKeyChangeEvents(ctx, item); err != nil {
				if errors.Is(err, context.Canceled) {
					return err
				}
				keyFailures++
				logger.Warn().Err(err).Str("conversation_id", item.ConversationDetail.ConversationID).
					Msg("could not read the conversation's keys; its messages may not decrypt")
			}
		}
		return nil
	})
	if err != nil {
		return "", err
	}
	if err := dir.FetchMissingUsers(ctx, client); err != nil {
		logger.Warn().Err(err).Msg("could not look up some people's names; their chats are named by id")
	}
	logger.Info().Int("conversations", conversations).Int("key_failures", keyFailures).Msg("imported the XChat inbox")
	return newestSequence(newest, processor.MaxHandledSequenceID()), nil
}
