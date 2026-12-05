package xconnector

import (
	"context"
	"errors"
	"fmt"
	"os"
	"time"

	"github.com/rs/zerolog"
	coreclient "github.com/wuphf-rs/wuphf-ai/connectors/shared/coreclient"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/functions"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/logging"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/sessionlock"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/settings"
	"github.com/wuphf-rs/wuphf-ai/connectors/x/internal/config"
	wuphfpb "github.com/wuphf-rs/wuphf-ai/proto/go/connector/v1"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/types"
)

// convertTimeout bounds one media.convert@1 call, waiting for a provider
// included.
const convertTimeout = 2 * time.Minute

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

	// Media goes through the core's store; voice notes and GIFs for X are
	// converted by the core's media.convert@1 (providers/mediaconv). Without
	// a provider the call fails and the medium is sent another way.
	media, err := coreclient.DialMedia(c.cfg.CoreAddress, coreToken)
	if err != nil {
		return err
	}
	defer media.Close()
	fns, err := functions.Dial(c.cfg.CoreAddress, os.Getenv(c.cfg.FunctionsTokenEnv), c.cfg.ConnectorID)
	if err != nil {
		return err
	}
	defer fns.Close()
	// Shared posts are read from X's public embed endpoint, through the proxy.
	posts, err := NewPostFetcher(c.cfg.Proxy, media, logger.With().Str("component", "posts").Logger())
	if err != nil {
		return err
	}
	codec := NewMediaCodec(client, media, functions.MediaConverter{Functions: fns, Media: media, Timeout: convertTimeout}, logger).
		WithPosts(posts)
	if c.cfg.Functions != nil {
		if err := c.serveFunctions(ctx, posts, logger); err != nil {
			return err
		}
	}

	inputs := make(chan *wuphfpb.ClientFrame, 128)
	dir := NewDirectory(account.UserID)
	normalizer := NewNormalizer(inputs, dir, account.UserID, store, logger).WithMedia(codec)
	// The legacy REST and stream handlers are unused (message requests are
	// out of scope), but twittermeow expects them set.
	client.SetEventHandler(func(types.TwitterEvent, *response.TwitterInboxData) bool { return true }, nil, nil)
	client.SetXChatEventHandler(normalizer.Handle)
	processor := client.GetXChatProcessor()
	processor.ResetSequenceState()
	// No checkpoint moves while the inbox is read: it replays nothing.
	processor.SetSequenceIDCallback(nil)
	newest, err := importInbox(ctx, client, dir, logger)
	if err != nil {
		return err
	}
	tracker, err := newSequenceTracker(ctx, store, logger)
	if err != nil {
		return err
	}
	switch {
	case tracker.Current() == "":
		// The first run: everything before now is history, not missed.
		tracker.Advance(newest)
		logger.Info().Str("sequence_id", newest).Msg("first run: bridging XChat from now on")
	case !c.cfg.ShouldBackfill():
		tracker.Advance(newest)
		logger.Info().Msg("backfill_on_start is off: what arrived while the connector was down is not replayed")
	}
	processor.SetSequenceIDCallback(tracker.Advance)
	// Before each websocket connection goes live (the first one, and every
	// reconnect), replay what came after the checkpoint. A failed catch-up is
	// logged and does not hold live bridging back.
	client.SetXChatConnectHandler(func(ctx context.Context, _ twittermeow.XChatLiveDrain) error {
		since := tracker.Current()
		if since == "" {
			return nil
		}
		reached, err := pullSince(ctx, client, processor, dir, since)
		tracker.Advance(reached)
		if err != nil && ctx.Err() == nil {
			logger.Warn().Err(err).Str("since", since).Msg("XChat catch-up incomplete")
		} else if reached != since {
			logger.Info().Str("since", since).Str("reached", reached).Msg("replayed the XChat events missed")
		}
		return nil
	})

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
		}, logger).Run(ctx, NewSender(client, store).WithMedia(codec), inputs)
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

// serveFunctions serves x.fetch_post@1 until ctx ends. The provider session
// is separate from the connector session: a provider the core rejects is
// logged, and bridging goes on without it.
func (c Connector) serveFunctions(ctx context.Context, posts postSource, logger zerolog.Logger) error {
	cfg := *c.cfg.Functions
	token, err := coreclient.TokenFromEnv(cfg.TokenEnv)
	if err != nil {
		return err
	}
	providerLogger := logger.With().Str("provider", cfg.ProviderID).Logger()
	go func() {
		err := functions.Serve(ctx, functions.ProviderOptions{
			Address:    c.cfg.CoreAddress,
			ProviderID: cfg.ProviderID,
			Token:      token,
			Functions:  []functions.Function{FetchPostFunction(posts, cfg.Concurrency(), providerLogger)},
		}, providerLogger)
		if err != nil && !errors.Is(err, context.Canceled) {
			providerLogger.Err(err).Msg("x.fetch_post@1 is not served")
		}
	}()
	providerLogger.Info().Msg("serving x.fetch_post@1")
	return nil
}
