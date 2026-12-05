package xconnector

import (
	"context"
	"errors"
	"fmt"
	"sync"

	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/methods"
)

// KeyStore is twittermeow's crypto.KeyStore on the session file: the
// account's own keys (recovered at setup) and the conversation keys and
// tokens twittermeow learns while running. Adapted from mautrix-twitter's
// pkg/connector/keystore.go (AGPL-3.0, Tulir Asokan), which keeps the same
// data in bridge metadata.
type KeyStore struct {
	store *Store
	// mu guards account, which the signing key methods read and replace.
	mu      sync.RWMutex
	account Account
}

var _ crypto.KeyStore = (*KeyStore)(nil)

// NewKeyStore is the key store of account on store.
func NewKeyStore(store *Store, account Account) *KeyStore {
	return &KeyStore{store: store, account: account}
}

func (k *KeyStore) signingKeyVersion() string {
	k.mu.RLock()
	defer k.mu.RUnlock()
	return k.account.SigningKeyVersion
}

func (k *KeyStore) GetConversationKey(ctx context.Context, conversationID, keyVersion string) (*crypto.ConversationKey, error) {
	key, err := k.store.ConversationKey(ctx, conversationID, keyVersion)
	if err != nil {
		return nil, err
	}
	if key == nil {
		// A key found earlier not to be for this account stays so while the
		// account's signing key is the same one.
		notForUs, err := k.store.KeyNotForUs(ctx, conversationID, keyVersion)
		if err != nil {
			return nil, err
		}
		if notForUs != "" && notForUs == k.signingKeyVersion() {
			return nil, crypto.ErrKeyNotForUs
		}
		return nil, crypto.ErrKeyNotFound
	}
	return toCryptoKey(*key), nil
}

func (k *KeyStore) PutConversationKey(ctx context.Context, key *crypto.ConversationKey) error {
	if key == nil {
		return errors.New("conversation key cannot be nil")
	}
	return k.store.PutConversationKey(ctx, ConversationKey{
		ConversationID: key.ConversationID,
		KeyVersion:     key.KeyVersion,
		Key:            key.Key,
		CreatedAt:      key.CreatedAt,
		ExpiresAt:      key.ExpiresAt,
	})
}

func (k *KeyStore) PutConversationKeyNotForUs(ctx context.Context, conversationID, keyVersion string) error {
	return k.store.PutKeyNotForUs(ctx, conversationID, keyVersion, k.signingKeyVersion())
}

func (k *KeyStore) DeleteConversationKey(ctx context.Context, conversationID, keyVersion string) error {
	return k.store.DeleteConversationKey(ctx, conversationID, keyVersion)
}

func (k *KeyStore) GetLatestConversationKey(ctx context.Context, conversationID string) (*crypto.ConversationKey, error) {
	keys, err := k.store.ConversationKeys(ctx, conversationID)
	if err != nil {
		return nil, err
	}
	if len(keys) == 0 {
		return nil, crypto.ErrKeyNotFound
	}
	latest := keys[0]
	for _, key := range keys[1:] {
		if methods.CompareSnowflake(key.KeyVersion, latest.KeyVersion) > 0 {
			latest = key
		}
	}
	return toCryptoKey(latest), nil
}

func (k *KeyStore) GetOwnSigningKey(context.Context) (*crypto.SigningKeyPair, error) {
	k.mu.RLock()
	account := k.account
	k.mu.RUnlock()
	if account.DecryptKey == "" && account.SigningKey == "" {
		return nil, crypto.ErrKeyNotFound
	}
	key, err := crypto.LoadSigningKeyPair(account.UserID, account.SigningKeyVersion, account.SigningKey, account.DecryptKey)
	if err != nil {
		return nil, fmt.Errorf("load the account's XChat keys: %w", err)
	}
	return key, nil
}

func (k *KeyStore) PutOwnSigningKey(ctx context.Context, key *crypto.SigningKeyPair) error {
	if key == nil {
		return errors.New("signing key cannot be nil")
	}
	k.mu.Lock()
	defer k.mu.Unlock()
	account := k.account
	account.DecryptKey = key.DecryptKeyB64
	account.SigningKey = key.SigningKeyB64
	account.SigningKeyVersion = key.KeyVersion
	if err := k.store.SetAccount(ctx, account); err != nil {
		return err
	}
	k.account = account
	return nil
}

// Public keys are not kept, as upstream does not keep them: twittermeow
// fetches a peer's key when it needs it.
func (k *KeyStore) GetPublicKey(context.Context, string, string) (*crypto.PublicKeyInfo, error) {
	return nil, crypto.ErrKeyNotFound
}

func (k *KeyStore) PutPublicKey(context.Context, *crypto.PublicKeyInfo) error { return nil }

func (k *KeyStore) GetConversationToken(ctx context.Context, conversationID string) (string, error) {
	token, err := k.store.ConversationToken(ctx, conversationID)
	if err != nil {
		return "", err
	}
	if token == "" {
		return "", crypto.ErrKeyNotFound
	}
	return token, nil
}

func (k *KeyStore) PutConversationToken(ctx context.Context, conversationID, token string) error {
	return k.store.PutConversationToken(ctx, conversationID, token)
}

func toCryptoKey(key ConversationKey) *crypto.ConversationKey {
	return &crypto.ConversationKey{
		ConversationID: key.ConversationID,
		KeyVersion:     key.KeyVersion,
		Key:            key.Key,
		CreatedAt:      key.CreatedAt,
		ExpiresAt:      key.ExpiresAt,
	}
}
