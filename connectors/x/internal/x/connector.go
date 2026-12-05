package xconnector

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/rs/zerolog"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/sessionlock"
	"github.com/wuphf-rs/wuphf-ai/connectors/x/internal/config"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/payload"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

type Connector struct {
	cfg    config.File
	logger zerolog.Logger
}

func New(cfg config.File, logger zerolog.Logger) Connector {
	return Connector{cfg: cfg, logger: logger}
}

// Run connects the linked account to X and follows its XChat events until
// ctx ends.
//
// Milestone 1 of plan 100: it imports the first inbox page (the
// conversations' keys and latest messages), starts the XChat websocket, and
// logs every message it decrypts. Nothing reaches the core yet; step 3
// replaces the logging with the core session.
func (c Connector) Run(ctx context.Context) error {
	// Held while the connector runs, so setup's actions never use the session
	// at the same time.
	lock, err := sessionlock.Acquire(c.cfg.SessionPath())
	if err != nil {
		return fmt.Errorf("lock the X session (is another wuphf-x, or its setup, using it?): %w", err)
	}
	defer lock.Release()
	store, err := OpenStore(c.cfg.SessionPath())
	if err != nil {
		return err
	}
	defer store.Close()
	account, err := store.Account(ctx)
	if err != nil {
		return err
	}
	if !account.Linked() {
		return errors.New("no X account linked: run `wuphf-x setup` and choose Link account")
	}
	cookies, err := store.Cookies(ctx)
	if err != nil {
		return err
	}
	logger := c.logger.With().Str("account", account.UserID).Logger()
	client, err := newClient(cookies, NewKeyStore(store, account), c.cfg.Proxy,
		logger.With().Str("component", "twittermeow").Logger())
	if err != nil {
		return err
	}
	client.SetCurrentUserID(account.UserID)
	defer func() {
		client.Disconnect()
		// Refreshed cookies, so a restart does not need a fresh export.
		if err := store.SetCookies(context.Background(), client.GetCookies()); err != nil {
			logger.Err(err).Msg("failed to keep the refreshed X cookies")
		}
	}()

	if _, err := loadAccount(ctx, client); err != nil {
		return err
	}
	// The legacy REST and stream handlers are unused (message requests are
	// out of scope), but twittermeow expects them set.
	client.SetEventHandler(func(types.TwitterEvent, *response.TwitterInboxData) bool { return true }, nil, nil)
	client.SetXChatEventHandler(func(ctx context.Context, evt types.TwitterEvent) bool {
		logEvent(logger, evt)
		return true
	})
	logger.Info().Str("screen_name", account.ScreenName).Msg("X account loaded")

	if err := importFirstInboxPage(ctx, client, logger); err != nil {
		return err
	}
	if err := client.StartXChatWebsocket(ctx); err != nil {
		return fmt.Errorf("start the XChat websocket: %w", err)
	}
	logger.Info().Msg("following XChat; send the account a DM to see it decrypted")
	<-ctx.Done()
	return ctx.Err()
}

// importFirstInboxPage imports the newest conversations: their key changes
// (so their messages can be decrypted) and their latest messages, which the
// event handler receives.
func importFirstInboxPage(ctx context.Context, client *twittermeow.Client, logger zerolog.Logger) error {
	resp, err := client.GetInitialXChatPage(ctx, payload.NewInitialXChatPageQueryVariables(""))
	if err != nil {
		return fmt.Errorf("fetch the XChat inbox: %w", err)
	}
	page := resp.Data.GetInboxPage
	processor := client.GetXChatProcessor()
	imported := 0
	for i := range page.Items {
		item := &page.Items[i]
		conversationID := item.ConversationDetail.ConversationID
		if item.ConversationUnavailable || conversationID == "" {
			continue
		}
		if err := processor.ProcessKeyChangeEvents(ctx, item); err != nil {
			logger.Warn().Err(err).Str("conversation_id", conversationID).Msg("could not read the conversation's keys")
			continue
		}
		if err := processor.ProcessMessageAndReadEvents(ctx, item, time.Time{}, ""); err != nil {
			logger.Warn().Err(err).Str("conversation_id", conversationID).Msg("could not read the conversation's latest messages")
			continue
		}
		imported++
	}
	logger.Info().Int("conversations", len(page.Items)).Int("imported", imported).Msg("imported the first XChat inbox page")
	return nil
}

// logEvent logs a processed XChat event: a message's ids and sizes at info,
// its text only at debug.
func logEvent(logger zerolog.Logger, evt types.TwitterEvent) {
	switch e := evt.(type) {
	case *types.Message:
		attachments := len(e.MessageData.Attachments)
		if attachments == 0 && e.MessageData.Attachment != nil {
			attachments = 1
		}
		logger.Info().
			Str("conversation_id", e.ConversationID).
			Str("message_id", e.ID).
			Str("sequence_id", e.SequenceID).
			Str("sender_id", e.MessageData.SenderID).
			Str("reply_to", e.MessageData.ReplyData.ID).
			Int("text_chars", len([]rune(e.MessageData.Text))).
			Int("attachments", attachments).
			Msg("decrypted an XChat message")
		logger.Debug().Str("message_id", e.ID).Str("text", e.MessageData.Text).Msg("message text")
	default:
		logger.Debug().Str("type", fmt.Sprintf("%T", evt)).Msg("XChat event")
	}
}
