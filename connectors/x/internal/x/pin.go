package xconnector

// Recovering the account's XChat keys from X's Juicebox key backup with the
// chat PIN. Adapted from mautrix-twitter's pkg/connector/keybackup.go and
// login.go (AGPL-3.0, Tulir Asokan); only recovery is kept, since creating a
// first PIN is out of scope (plan 100).

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"slices"
	"strings"

	"github.com/rs/zerolog"
	"go.mau.fi/mautrix-twitter/pkg/juiceboxgo"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/methods"
)

// ErrNoChatPIN is the account having no XChat PIN registered: it has to be
// set in the X app first.
var ErrNoChatPIN = errors.New("this X account has no chat PIN yet: set one in the X app (Chat → settings), then link again")

// RecoveredKeys are the account's XChat keys, as base64 P-256 scalars, and
// the signing key version X lists them under.
type RecoveredKeys struct {
	DecryptKey        string
	SigningKey        string
	SigningKeyVersion string
}

// PINError is a wrong PIN; GuessesLeft is nil when Juicebox does not say.
type PINError struct {
	GuessesLeft *uint16
}

func (e *PINError) Error() string {
	if e.GuessesLeft == nil {
		return "wrong chat PIN"
	}
	if *e.GuessesLeft == 0 {
		return "wrong chat PIN, and no guesses are left: X has locked the key backup"
	}
	return fmt.Sprintf("wrong chat PIN (%d guesses left)", *e.GuessesLeft)
}

// juicebox is the Juicebox operations recovery needs, so tests can stand in
// for the network.
type juicebox interface {
	CheckRegistration(ctx context.Context, configJSON string, authTokens map[string]string) error
	Recover(ctx context.Context, configJSON string, authTokens map[string]string, pin string) ([]byte, error)
}

// networkJuicebox is Juicebox over HTTP.
type networkJuicebox struct {
	http   *http.Client
	logger zerolog.Logger
}

func (j networkJuicebox) client(configJSON string, authTokens map[string]string) (*juiceboxgo.Client, error) {
	config, err := juiceboxgo.ConfigurationFromJSON(configJSON)
	if err != nil {
		return nil, fmt.Errorf("parse the Juicebox configuration: %w", err)
	}
	tokens := make(map[string]juiceboxgo.AuthToken, len(authTokens))
	for realm, token := range authTokens {
		tokens[strings.ToLower(realm)] = juiceboxgo.AuthToken(token)
	}
	return juiceboxgo.NewClient(config, tokens, j.http, j.logger)
}

func (j networkJuicebox) CheckRegistration(ctx context.Context, configJSON string, authTokens map[string]string) error {
	client, err := j.client(configJSON, authTokens)
	if err != nil {
		return err
	}
	defer client.Close()
	return client.CheckRegistration(ctx)
}

func (j networkJuicebox) Recover(ctx context.Context, configJSON string, authTokens map[string]string, pin string) ([]byte, error) {
	client, err := j.client(configJSON, authTokens)
	if err != nil {
		return nil, err
	}
	defer client.Close()
	return client.Recover(ctx, []byte(pin), nil)
}

// RecoverKeys recovers the account's keys with pin from the registered key
// among the account's public keys (GetPublicKeys for the account's own id).
func RecoverKeys(ctx context.Context, jb juicebox, publicKeys *response.GetPublicKeysResponse, pin string) (RecoveredKeys, error) {
	candidate, err := registeredKey(ctx, jb, publicKeys)
	if err != nil {
		return RecoveredKeys{}, err
	}
	configJSON, authTokens := juiceboxConfig(candidate.TokenMap)
	secret, err := jb.Recover(ctx, configJSON, authTokens, pin)
	if err != nil {
		var recoverErr *juiceboxgo.RecoverError
		if errors.As(err, &recoverErr) {
			return RecoveredKeys{}, &PINError{GuessesLeft: recoverErr.GuessesRemaining}
		}
		if errors.Is(err, juiceboxgo.ErrNotRegistered) {
			return RecoveredKeys{}, ErrNoChatPIN
		}
		return RecoveredKeys{}, fmt.Errorf("recover the XChat keys: %w", err)
	}
	keys, err := parseSecret(secret)
	if err != nil {
		return RecoveredKeys{}, err
	}
	// The version comes from X's listing; the backup holds only key bytes.
	keys.SigningKeyVersion = candidate.PublicKeyWithMetadata.Version
	for name, key := range map[string]string{"decryption key": keys.DecryptKey, "signing key": keys.SigningKey} {
		if key == "" {
			continue
		}
		if _, err := crypto.ParsePrivateKeyScalar(key); err != nil {
			return RecoveredKeys{}, fmt.Errorf("the recovered %s is not a valid key: %w", name, err)
		}
	}
	return keys, nil
}

// registeredKey is the newest of the account's public keys that has a
// Juicebox registration; ErrNoChatPIN when none has one.
func registeredKey(ctx context.Context, jb juicebox, data *response.GetPublicKeysResponse) (response.PublicKeyWithTokenMap, error) {
	if data == nil || len(data.Data.UserResultsByRestIDs) == 0 {
		return response.PublicKeyWithTokenMap{}, ErrNoChatPIN
	}
	candidates := slices.Clone(data.Data.UserResultsByRestIDs[0].Result.GetPublicKeys.PublicKeysWithTokenMap)
	slices.SortStableFunc(candidates, func(a, b response.PublicKeyWithTokenMap) int {
		return methods.CompareSnowflake(b.PublicKeyWithMetadata.Version, a.PublicKeyWithMetadata.Version)
	})
	for _, candidate := range candidates {
		configJSON, authTokens := juiceboxConfig(candidate.TokenMap)
		if configJSON == "" || len(authTokens) == 0 {
			continue
		}
		switch err := jb.CheckRegistration(ctx, configJSON, authTokens); {
		case err == nil:
			return candidate, nil
		case errors.Is(err, juiceboxgo.ErrNotRegistered):
			continue
		default:
			return response.PublicKeyWithTokenMap{}, fmt.Errorf("check the chat PIN's registration: %w", err)
		}
	}
	return response.PublicKeyWithTokenMap{}, ErrNoChatPIN
}

// juiceboxConfig is a key's Juicebox configuration and its realms' auth
// tokens, by lowercase realm id.
func juiceboxConfig(tokenMap response.KeyStoreTokenMap) (string, map[string]string) {
	tokens := make(map[string]string, len(tokenMap.TokenMap))
	for _, entry := range tokenMap.TokenMap {
		realm := strings.ToLower(strings.TrimSpace(entry.Key))
		token := strings.TrimSpace(entry.Value.Token)
		if realm != "" && token != "" {
			tokens[realm] = token
		}
	}
	return strings.TrimSpace(tokenMap.KeyStoreTokenMapJSON), tokens
}

// parseSecret reads the recovered secret: JSON, or the raw key bytes
// (decryption key, then signing key).
func parseSecret(secret []byte) (RecoveredKeys, error) {
	if len(secret) > 0 && secret[0] == '{' {
		var data struct {
			SigningKey string `json:"signing_key"`
			SecretKey  string `json:"secret_key"`
		}
		if err := json.Unmarshal(secret, &data); err != nil {
			return RecoveredKeys{}, fmt.Errorf("read the recovered keys: %w", err)
		}
		return RecoveredKeys{DecryptKey: data.SecretKey, SigningKey: data.SigningKey}, nil
	}
	var decrypt, signing []byte
	switch {
	case len(secret) >= 64 && len(secret)%2 == 0:
		decrypt, signing = secret[:len(secret)/2], secret[len(secret)/2:]
	case len(secret) > 32:
		decrypt, signing = secret[:32], secret[32:]
	default:
		decrypt = secret
	}
	if len(decrypt) == 0 {
		return RecoveredKeys{}, errors.New("the recovered secret is empty")
	}
	keys := RecoveredKeys{DecryptKey: base64.StdEncoding.EncodeToString(decrypt)}
	if len(signing) > 0 {
		keys.SigningKey = base64.StdEncoding.EncodeToString(signing)
	}
	return keys, nil
}
