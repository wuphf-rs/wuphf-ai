package xconnector

// Catch-up: replaying the XChat events that arrived while the connector was
// down or its websocket was reconnecting. One account-wide checkpoint, the
// newest sequence id bridged, as mautrix-twitter's pkg/connector does
// (xchat_reconnect.go, AGPL-3.0, Tulir Asokan): asked for what came after
// it, X answers with pages of message events, or with a fresh inbox snapshot
// when the gap is too old. The core dedups by native id, so overlap is
// harmless.

import (
	"context"
	"errors"
	"fmt"
	"sync"
	"time"

	"github.com/rs/zerolog"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/methods"
)

// maxCatchupPages bounds one catch-up: a gap past it is left unreplayed.
const maxCatchupPages = 200

// eventProcessor is the part of twittermeow's XChat processor catch-up feeds;
// *twittermeow.XChatEventProcessor is one. Processed events reach the
// normalizer through the client's XChat event handler.
type eventProcessor interface {
	ProcessEncodedMessageEvents(ctx context.Context, encodedEvents []string) error
	ProcessKeyChangeEvents(ctx context.Context, item *response.XChatInboxItem) error
	ProcessMessageAndReadEvents(ctx context.Context, item *response.XChatInboxItem, afterMessageTS time.Time, afterSequenceID string) error
	MaxHandledSequenceID() string
}

// pullSince replays every XChat event after the sequence id since, page by
// page, and returns the newest sequence id it reached (since when nothing
// came).
func pullSince(ctx context.Context, reader inboxReader, processor eventProcessor, dir *Directory, since string) (string, error) {
	if since == "" {
		return "", errors.New("catch-up needs a sequence id to start after")
	}
	newest := since
	first, err := reader.GetInitialXChatPage(ctx, payload.NewInitialXChatPageQueryVariables(since))
	if err != nil {
		return newest, fmt.Errorf("fetch the XChat events since %s: %w", since, err)
	}
	page := first.Data.GetInboxPage
	for pages := 1; ; pages++ {
		if len(page.Errors) > 0 {
			return newest, fmt.Errorf("X returned %d errors for the XChat events since %s", len(page.Errors), since)
		}
		if err := replayPage(ctx, processor, dir, page, since); err != nil {
			return newest, err
		}
		newest = newestSequence(newest, processor.MaxHandledSequenceID())
		if page.MaxUserSequenceID != nil {
			newest = newestSequence(newest, *page.MaxUserSequenceID)
		}
		cursor, err := nextCatchupCursor(page)
		if err != nil {
			return newest, err
		}
		if cursor == nil {
			return newest, nil
		}
		if pages >= maxCatchupPages {
			return newest, fmt.Errorf("the XChat catch-up passed %d pages; the rest is not replayed", maxCatchupPages)
		}
		next, err := reader.GetInboxPageRequest(ctx, payload.NewInboxPageRequestQueryVariables(cursor))
		if err != nil {
			return newest, fmt.Errorf("fetch the XChat events' page %d: %w", pages+1, err)
		}
		if stalled(cursor, next.Data.GetInboxPage) {
			return newest, errors.New("the XChat catch-up cursor did not move")
		}
		page = next.Data.GetInboxPage
	}
}

// replayPage replays one catch-up page: a page of message events as is, or a
// snapshot's conversations from after since.
func replayPage(ctx context.Context, processor eventProcessor, dir *Directory, page response.XChatInboxPage, since string) error {
	if page.MessageEventsCursor != nil {
		return processor.ProcessEncodedMessageEvents(ctx, page.EncodedMessageEvents)
	}
	for i := range page.Items {
		item := &page.Items[i]
		if item.ConversationUnavailable || item.ConversationDetail.ConversationID == "" {
			continue
		}
		dir.RecordItem(item)
		if err := processor.ProcessKeyChangeEvents(ctx, item); err != nil && ctx.Err() != nil {
			return ctx.Err()
		}
		if err := processor.ProcessMessageAndReadEvents(ctx, item, time.Time{}, since); err != nil && ctx.Err() != nil {
			return ctx.Err()
		}
	}
	return nil
}

// nextCatchupCursor is where the next catch-up page starts; nil after the
// last. As upstream's validatedNextXChatInboxCursor.
func nextCatchupCursor(page response.XChatInboxPage) (*payload.XChatCursor, error) {
	if events := page.MessageEventsCursor; events != nil {
		if events.PullFinished {
			return nil, nil
		}
		if events.MaxLocalSequenceID == "" {
			return nil, errors.New("an XChat events page has an incomplete cursor")
		}
		return &payload.XChatCursor{MaxLocalSequenceID: events.MaxLocalSequenceID}, nil
	}
	if page.InboxCursor.PullFinished || page.InboxCursor.CursorID == "" {
		return nil, nil
	}
	cursor := nextInboxCursor(page)
	if cursor == nil {
		return nil, errors.New("an unfinished XChat inbox page has an incomplete cursor")
	}
	return cursor, nil
}

// stalled reports a page whose cursor is where the request started.
func stalled(requested *payload.XChatCursor, page response.XChatInboxPage) bool {
	next, err := nextCatchupCursor(page)
	if err != nil || next == nil {
		return false
	}
	if next.CursorId != "" && next.CursorId == requested.CursorId {
		return true
	}
	return next.MaxLocalSequenceID != "" && methods.CompareSnowflake(next.MaxLocalSequenceID, requested.MaxLocalSequenceID) <= 0
}

func newestSequence(current, candidate string) string {
	if candidate != "" && methods.CompareSnowflake(candidate, current) > 0 {
		return candidate
	}
	return current
}

// checkpointStore keeps the catch-up checkpoint; *Store is one.
type checkpointStore interface {
	MaxSequenceID(ctx context.Context) (string, error)
	SetMaxSequenceID(ctx context.Context, sequenceID string) error
}

// sequenceTracker holds the newest sequence id bridged and keeps it in the
// session file. It only moves forward. Events count as bridged once handed to
// the core client, as the Instagram connector's stream position does.
type sequenceTracker struct {
	store  checkpointStore
	logger zerolog.Logger

	mu      sync.Mutex
	current string
}

func newSequenceTracker(ctx context.Context, store checkpointStore, logger zerolog.Logger) (*sequenceTracker, error) {
	current, err := store.MaxSequenceID(ctx)
	if err != nil {
		return nil, err
	}
	return &sequenceTracker{store: store, logger: logger, current: current}, nil
}

// Current is the newest sequence id bridged; empty before the first run.
func (t *sequenceTracker) Current() string {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.current
}

// Advance records sequenceID when it is newer. It is twittermeow's sequence
// callback, so it never fails: a write error is logged, and the next event
// writes again.
func (t *sequenceTracker) Advance(sequenceID string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	next := newestSequence(t.current, sequenceID)
	if next == t.current {
		return
	}
	if err := t.store.SetMaxSequenceID(context.Background(), next); err != nil {
		t.logger.Warn().Err(err).Msg("could not save the XChat catch-up checkpoint")
		return
	}
	t.current = next
}
