package xconnector

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strings"

	"github.com/rs/zerolog"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow"
	xcookies "go.mau.fi/mautrix-twitter/pkg/twittermeow/cookies"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
)

// requiredCookies are the cookies an X session cannot do without.
var requiredCookies = []string{"auth_token", "ct0"}

// newClient is a twittermeow client on cookies and keys (nil before the
// keys are recovered). With a proxy set, no request leaves without it: a bad
// proxy fails closed instead of exposing the host's address.
func newClient(cookies map[string]string, keys crypto.KeyStore, proxy string, logger zerolog.Logger) (*twittermeow.Client, error) {
	client := twittermeow.NewClient(xcookies.NewCookies(cookies), keys, logger)
	if proxy != "" {
		client.RequireProxy()
		if err := client.SetProxy(proxy); err != nil {
			return nil, fmt.Errorf("set the proxy: %w", err)
		}
	}
	return client, nil
}

// loadAccount loads x.com's messages page on the client's cookies: it checks
// the session and fills the client's own tokens. It names the cases the owner
// has to act on.
func loadAccount(ctx context.Context, client *twittermeow.Client) (twittermeow.CurrentUserProfile, error) {
	profile, err := client.LoadMessagesPage(ctx)
	switch {
	case errors.Is(err, twittermeow.ErrAccountAccessRequired):
		return profile, errors.New("X wants the account confirmed in a browser first: open x.com, finish its checks, export fresh cookies and link again")
	case err != nil && twittermeow.IsAuthError(err):
		return profile, fmt.Errorf("X refused the cookies (logged out, or expired): %w", err)
	case err != nil:
		return profile, fmt.Errorf("load x.com: %w", err)
	}
	if client.GetCurrentUserID() == "" {
		return profile, errors.New("x.com did not say which account the cookies belong to (is the twid cookie missing?)")
	}
	return profile, nil
}

// parseCookies reads cookies given at setup: a JSON map of names to values, a
// Cookie header ("auth_token=…; ct0=…"), or the path of a file holding
// either. auth_token and ct0 must be there.
func parseCookies(answer string) (map[string]string, error) {
	answer = strings.TrimSpace(answer)
	if answer == "" {
		return nil, errors.New("no cookies given")
	}
	if !strings.HasPrefix(answer, "{") && !strings.Contains(answer, "=") {
		data, err := os.ReadFile(answer)
		if err != nil {
			return nil, fmt.Errorf("read the cookies: %w", err)
		}
		answer = strings.TrimSpace(string(data))
	}
	var cookies map[string]string
	if strings.HasPrefix(answer, "{") {
		if err := json.Unmarshal([]byte(answer), &cookies); err != nil {
			return nil, fmt.Errorf("the cookies are not a JSON map of cookie names to values: %w", err)
		}
	} else {
		cookies = xcookies.NewCookiesFromString(strings.TrimSpace(strings.TrimPrefix(answer, "Cookie:"))).Map()
	}
	var missing []string
	for _, name := range requiredCookies {
		if strings.TrimSpace(cookies[name]) == "" {
			missing = append(missing, name)
		}
	}
	if len(missing) > 0 {
		return nil, fmt.Errorf("the cookies are missing %s (copy them from a logged-in x.com tab)", strings.Join(missing, " and "))
	}
	return cookies, nil
}
