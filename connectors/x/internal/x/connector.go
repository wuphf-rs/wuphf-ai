package xconnector

import (
	"context"
	"errors"
	"fmt"

	"github.com/rs/zerolog"
	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/logging"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/sessionlock"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/settings"
	"github.com/wuphf-rs/wuphf-ai/connectors/x/internal/config"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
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

// Run bridges the linked account until ctx ends: it loads the account,
// imports the inbox (names and keys), registers with the core, and follows
// the XChat websocket. The connector is a raw pipe: it reports X events by
// their native ids and executes the core's dispatches.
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

	coreToken, err := coreclient.TokenFromEnv(c.cfg.CoreTokenEnv)
	if err != nil {
		return err
	}
	// The runtime settings: declared to the core when registering, then
	// followed as the core pushes changes.
	runtime, err := settings.Connect(c.cfg.CoreAddress, coreToken, c.cfg.ConnectorID, c.cfg.Runtime.WithDefaults(), logger)
	if err != nil {
		return err
	}
	defer runtime.Close()
	go runtime.Follow(ctx, func(old, new config.Runtime) {
		if old.LogLevel != new.LogLevel {
			logging.SetLevel(new.LogLevel)
		}
	})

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
	logger.Info().Str("screen_name", account.ScreenName).Msg("X account loaded")

	inputs := make(chan *wuphfpb.ClientFrame, 128)
	dir := NewDirectory(account.UserID)
	normalizer := NewNormalizer(inputs, dir, account.UserID, store, logger)
	// The legacy REST and stream handlers are unused (message requests are
	// out of scope), but twittermeow expects them set.
	client.SetEventHandler(func(types.TwitterEvent, *response.TwitterInboxData) bool { return true }, nil, nil)
	client.SetXChatEventHandler(normalizer.Handle)
	if err := importInbox(ctx, client, dir, logger); err != nil {
		return err
	}

	runResult := make(chan error, 1)
	go func() {
		runResult <- coreclient.New(coreclient.Options{
			CoreAddress: c.cfg.CoreAddress,
			Token:       coreToken,
			ConnectorID: c.cfg.ConnectorID,
			Platform:    wuphfpb.Platform_PLATFORM_X,
			Settings:    runtime.Declaration,
			Prober:      prober{dir: dir},
			Chats:       chatLister{dir: dir},
			// Chat names as parts, when the core asks (plan 099).
			Describer: describer{dir: dir},
		}, logger).Run(ctx, NewSender(client, store), inputs)
	}()
	// The websocket starts after the core consumer, so events do not wait on
	// the input channel before anything drains it.
	if err := client.StartXChatWebsocket(ctx); err != nil {
		return fmt.Errorf("start the XChat websocket: %w", err)
	}
	logger.Info().Msg("following XChat")

	select {
	case <-ctx.Done():
		return ctx.Err()
	case err := <-runResult:
		return err
	}
}
