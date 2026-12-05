package xconnector

import (
	"bytes"
	"context"
	"errors"
	"path/filepath"
	"testing"
	"time"

	"go.mau.fi/mautrix-twitter/pkg/twittermeow/crypto"
)

func openTestStore(t *testing.T) (*Store, string) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "x.session.db")
	store, err := OpenStore(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { store.Close() })
	return store, path
}

func TestStoreMigratesFromEmptyAndReopens(t *testing.T) {
	store, path := openTestStore(t)
	ctx := context.Background()
	if err := store.SetCookies(ctx, map[string]string{"auth_token": "a", "ct0": "c", "empty": ""}); err != nil {
		t.Fatal(err)
	}
	store.Close()

	reopened, err := OpenStore(path)
	if err != nil {
		t.Fatal(err)
	}
	defer reopened.Close()
	var version int
	if err := reopened.db.QueryRow(`SELECT version FROM schema_version`).Scan(&version); err != nil {
		t.Fatal(err)
	}
	if version != len(migrations) {
		t.Fatalf("schema version %d, want %d", version, len(migrations))
	}
	cookies, err := reopened.Cookies(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if len(cookies) != 2 || cookies["auth_token"] != "a" || cookies["ct0"] != "c" {
		t.Fatalf("cookies = %v (empty values are left out)", cookies)
	}
}

func TestStoreRefusesANewerSchema(t *testing.T) {
	store, path := openTestStore(t)
	if _, err := store.db.Exec(`UPDATE schema_version SET version = ?`, len(migrations)+1); err != nil {
		t.Fatal(err)
	}
	store.Close()
	if _, err := OpenStore(path); err == nil {
		t.Fatal("a session file from a newer wuphf-x must be refused")
	}
}

func TestLinkingAnotherAccountForgetsItsConversationKeys(t *testing.T) {
	store, _ := openTestStore(t)
	ctx := context.Background()
	alice := Account{UserID: "1", ScreenName: "alice", DecryptKey: "d", SigningKey: "s", SigningKeyVersion: "v1"}
	if err := store.SetAccount(ctx, alice); err != nil {
		t.Fatal(err)
	}
	if err := store.PutConversationKey(ctx, ConversationKey{ConversationID: "1-2", KeyVersion: "k", Key: []byte("key"), CreatedAt: time.UnixMilli(5)}); err != nil {
		t.Fatal(err)
	}
	if err := store.PutConversationToken(ctx, "1-2", "token"); err != nil {
		t.Fatal(err)
	}

	// The same account linked again keeps them.
	alice.SigningKeyVersion = "v2"
	if err := store.SetAccount(ctx, alice); err != nil {
		t.Fatal(err)
	}
	if key, _ := store.ConversationKey(ctx, "1-2", "k"); key == nil {
		t.Fatal("relinking the same account must keep its keys")
	}
	got, err := store.Account(ctx)
	if err != nil || got != alice {
		t.Fatalf("Account() = %+v, %v; want %+v", got, err, alice)
	}

	// Another account forgets them.
	if err := store.SetAccount(ctx, Account{UserID: "3", DecryptKey: "d3"}); err != nil {
		t.Fatal(err)
	}
	if key, _ := store.ConversationKey(ctx, "1-2", "k"); key != nil {
		t.Fatal("another account's link must forget the old conversation keys")
	}
	if token, _ := store.ConversationToken(ctx, "1-2"); token != "" {
		t.Fatal("another account's link must forget the old conversation tokens")
	}
}

func TestAccountLinked(t *testing.T) {
	for _, tc := range []struct {
		account Account
		want    bool
	}{
		{Account{}, false},
		{Account{UserID: "1"}, false},
		{Account{UserID: "1", DecryptKey: "d"}, true},
		{Account{DecryptKey: "d"}, false},
	} {
		if got := tc.account.Linked(); got != tc.want {
			t.Errorf("%+v.Linked() = %v", tc.account, got)
		}
	}
}

func TestKeyStoreConversationKeys(t *testing.T) {
	store, _ := openTestStore(t)
	ctx := context.Background()
	keys := NewKeyStore(store, Account{UserID: "1", SigningKeyVersion: "sig1"})

	if _, err := keys.GetConversationKey(ctx, "1-2", "100"); !errors.Is(err, crypto.ErrKeyNotFound) {
		t.Fatalf("missing key: %v", err)
	}
	if _, err := keys.GetLatestConversationKey(ctx, "1-2"); !errors.Is(err, crypto.ErrKeyNotFound) {
		t.Fatalf("missing latest key: %v", err)
	}
	expires := time.UnixMilli(9000)
	for _, version := range []string{"100", "1000", "999"} {
		if err := keys.PutConversationKey(ctx, &crypto.ConversationKey{
			ConversationID: "1-2", KeyVersion: version, Key: []byte("k" + version),
			CreatedAt: time.UnixMilli(1), ExpiresAt: &expires,
		}); err != nil {
			t.Fatal(err)
		}
	}
	key, err := keys.GetConversationKey(ctx, "1-2", "999")
	if err != nil || !bytes.Equal(key.Key, []byte("k999")) || key.ExpiresAt == nil || !key.ExpiresAt.Equal(expires) {
		t.Fatalf("GetConversationKey = %+v, %v", key, err)
	}
	// Versions are snowflakes: 1000 is newer than 999, though not as text.
	latest, err := keys.GetLatestConversationKey(ctx, "1-2")
	if err != nil || latest.KeyVersion != "1000" {
		t.Fatalf("latest = %+v, %v", latest, err)
	}
	if err := keys.DeleteConversationKey(ctx, "1-2", "1000"); err != nil {
		t.Fatal(err)
	}
	if latest, _ := keys.GetLatestConversationKey(ctx, "1-2"); latest.KeyVersion != "999" {
		t.Fatalf("after delete, latest = %s", latest.KeyVersion)
	}
}

func TestKeyStoreNotForUsHoldsOnlyForTheSameSigningKey(t *testing.T) {
	store, _ := openTestStore(t)
	ctx := context.Background()
	keys := NewKeyStore(store, Account{UserID: "1", SigningKeyVersion: "sig1"})
	if err := keys.PutConversationKeyNotForUs(ctx, "g1", "7"); err != nil {
		t.Fatal(err)
	}
	if _, err := keys.GetConversationKey(ctx, "g1", "7"); !errors.Is(err, crypto.ErrKeyNotForUs) {
		t.Fatalf("same signing key: %v, want ErrKeyNotForUs", err)
	}
	// After the keys are recovered under a new signing key, the key may be
	// for us again.
	rotated := NewKeyStore(store, Account{UserID: "1", SigningKeyVersion: "sig2"})
	if _, err := rotated.GetConversationKey(ctx, "g1", "7"); !errors.Is(err, crypto.ErrKeyNotFound) {
		t.Fatalf("new signing key: %v, want ErrKeyNotFound", err)
	}
}

func TestKeyStoreTokensAndOwnKeys(t *testing.T) {
	store, _ := openTestStore(t)
	ctx := context.Background()
	if err := store.SetAccount(ctx, Account{UserID: "1", ScreenName: "alice"}); err != nil {
		t.Fatal(err)
	}
	keys := NewKeyStore(store, Account{UserID: "1", ScreenName: "alice"})
	if _, err := keys.GetConversationToken(ctx, "1-2"); !errors.Is(err, crypto.ErrKeyNotFound) {
		t.Fatalf("missing token: %v", err)
	}
	if err := keys.PutConversationToken(ctx, "1-2", "tok"); err != nil {
		t.Fatal(err)
	}
	if token, err := keys.GetConversationToken(ctx, "1-2"); err != nil || token != "tok" {
		t.Fatalf("token = %q, %v", token, err)
	}
	if _, err := keys.GetOwnSigningKey(ctx); !errors.Is(err, crypto.ErrKeyNotFound) {
		t.Fatalf("no own keys: %v", err)
	}
	if err := keys.PutOwnSigningKey(ctx, &crypto.SigningKeyPair{KeyVersion: "sig9", SigningKeyB64: "s", DecryptKeyB64: "d"}); err != nil {
		t.Fatal(err)
	}
	stored, err := store.Account(ctx)
	if err != nil {
		t.Fatal(err)
	}
	want := Account{UserID: "1", ScreenName: "alice", DecryptKey: "d", SigningKey: "s", SigningKeyVersion: "sig9"}
	if stored != want {
		t.Fatalf("stored account = %+v, want %+v", stored, want)
	}
}
