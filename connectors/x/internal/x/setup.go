package xconnector

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/propheci/botconf/go/tui"
	"github.com/rs/zerolog"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/chatdir"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/setup"
	"github.com/wuphf-rs/wuphf-ai/connectors/x/internal/config"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

// SetupAccount is the connector's account for its setup's actions (see the
// shared setup package): linking asks for the session cookies of a
// logged-in browser and the chat PIN, recovers the XChat keys with it and
// stores both in the session file. The PIN is never stored.
func SetupAccount(cfg config.File) *setup.Account {
	account := &setupAccount{cfg: cfg}
	return &setup.Account{
		ConnectorID: cfg.ConnectorID,
		Platform:    "x",
		Session:     cfg.SessionPath(),
		Link:        account.link,
		Chats:       account.chats,
		Close:       account.close,
	}
}

type setupAccount struct {
	cfg   config.File
	store *Store
}

func (a *setupAccount) open() (*Store, error) {
	if a.store == nil {
		store, err := OpenStore(a.cfg.SessionPath())
		if err != nil {
			return nil, err
		}
		a.store = store
	}
	return a.store, nil
}

func (a *setupAccount) close() {
	if a.store != nil {
		a.store.Close()
		a.store = nil
	}
}

func (a *setupAccount) link(ctx context.Context, screen tui.Session) (string, error) {
	store, err := a.open()
	if err != nil {
		return "", err
	}
	cookies, err := a.askCookies(ctx, screen, store)
	if err != nil {
		return "", err
	}
	// The terminal is the setup screen.
	client, err := newClient(cookies, nil, a.cfg.Proxy, zerolog.Nop())
	if err != nil {
		return "", err
	}
	screen.Progress("Loading the X account…")
	profile, err := loadAccount(ctx, client)
	if err != nil {
		return "", err
	}
	userID := client.GetCurrentUserID()
	previous, err := store.Account(ctx)
	if err != nil {
		return "", err
	}
	handle := "@" + strings.TrimPrefix(profile.ScreenName, "@")

	keys := RecoveredKeys{DecryptKey: previous.DecryptKey, SigningKey: previous.SigningKey, SigningKeyVersion: previous.SigningKeyVersion}
	keep := previous.UserID == userID && previous.Linked()
	question := "Your X chat PIN (used once to recover the XChat keys; it is not saved):"
	if keep {
		question = "Your X chat PIN, to recover the keys again (Enter keeps the keys recovered before):"
	}
	for {
		pin, ok := screen.AskSecret(question)
		if !ok {
			return "", errors.New("stopped")
		}
		pin = strings.TrimSpace(pin)
		if pin == "" && keep {
			break
		}
		if pin == "" {
			continue
		}
		screen.Progress("Recovering the XChat keys…")
		publicKeys, err := client.GetPublicKeys(ctx, []string{userID})
		if err != nil {
			return "", fmt.Errorf("fetch the account's XChat keys: %w", err)
		}
		keys, err = RecoverKeys(ctx, networkJuicebox{http: client.HTTP, logger: zerolog.Nop()}, publicKeys, pin)
		var pinErr *PINError
		if errors.As(err, &pinErr) && (pinErr.GuessesLeft == nil || *pinErr.GuessesLeft > 0) {
			// Asking again is the owner's choice: each wrong PIN costs a
			// guess, so nothing is retried on its own.
			screen.Say(pinErr.Error() + ". Try again, or stop.")
			continue
		}
		if err != nil {
			return "", err
		}
		break
	}

	if err := store.SetCookies(ctx, client.GetCookies()); err != nil {
		return "", err
	}
	if err := store.SetAccount(ctx, Account{
		UserID:            userID,
		ScreenName:        profile.ScreenName,
		DecryptKey:        keys.DecryptKey,
		SigningKey:        keys.SigningKey,
		SigningKeyVersion: keys.SigningKeyVersion,
	}); err != nil {
		return "", err
	}
	return "Linked as " + handle + " (account " + userID + ")", nil
}

// chats are the inbox's conversations, read on the stored cookies.
func (a *setupAccount) chats(ctx context.Context, screen tui.Session) ([]chatdir.Chat, error) {
	store, err := a.open()
	if err != nil {
		return nil, err
	}
	account, err := store.Account(ctx)
	if err != nil {
		return nil, err
	}
	cookies, err := store.Cookies(ctx)
	if err != nil {
		return nil, err
	}
	if !account.Linked() || cookies["auth_token"] == "" {
		return nil, errors.New("not linked yet: run Link account first")
	}
	client, err := newClient(cookies, nil, a.cfg.Proxy, zerolog.Nop())
	if err != nil {
		return nil, err
	}
	client.SetCurrentUserID(account.UserID)
	screen.Progress("Loading the X account…")
	if _, err := loadAccount(ctx, client); err != nil {
		return nil, err
	}
	dir := NewDirectory(account.UserID)
	pages := 0
	err = walkInbox(ctx, client, func(page response.XChatInboxPage) error {
		pages++
		screen.Progress(fmt.Sprintf("Reading the X inbox… page %d", pages))
		for i := range page.Items {
			dir.RecordItem(&page.Items[i])
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if err := dir.FetchMissingUsers(ctx, client); err != nil {
		screen.Say("Some people's names could not be looked up: " + err.Error())
	}
	return dir.DirectoryChats(a.cfg.ConnectorID), nil
}

// askCookies asks for the session cookies; Enter keeps the stored ones.
func (a *setupAccount) askCookies(ctx context.Context, screen tui.Session, store *Store) (map[string]string, error) {
	stored, err := store.Cookies(ctx)
	if err != nil {
		return nil, err
	}
	question := "Paste the cookies of a logged-in x.com tab (at least auth_token and ct0): a JSON map, a Cookie header, or a file's path:"
	if stored["auth_token"] != "" {
		question = "Cookies are set already. Enter to check them, or paste new ones (JSON map, Cookie header, or a file's path):"
	}
	answer, ok := screen.Ask(question)
	if !ok {
		return nil, errors.New("stopped")
	}
	if strings.TrimSpace(answer) == "" {
		if stored["auth_token"] == "" {
			return nil, errors.New("no cookies given, and none saved yet")
		}
		return stored, nil
	}
	return parseCookies(answer)
}
