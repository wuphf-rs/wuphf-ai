package xconnector

import (
	"context"
	"crypto/ecdh"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"go.mau.fi/mautrix-twitter/pkg/juiceboxgo"
	"go.mau.fi/mautrix-twitter/pkg/twittermeow/data/response"
)

// fakeJuicebox stands in for Juicebox: registered lists the configs with a
// registration, secret is what Recover gives for the right pin.
type fakeJuicebox struct {
	registered map[string]bool
	pin        string
	secret     []byte
	guesses    uint16
	recovered  []string
}

func (f *fakeJuicebox) CheckRegistration(_ context.Context, configJSON string, _ map[string]string) error {
	if f.registered[configJSON] {
		return nil
	}
	return juiceboxgo.ErrNotRegistered
}

func (f *fakeJuicebox) Recover(_ context.Context, configJSON string, _ map[string]string, pin string) ([]byte, error) {
	f.recovered = append(f.recovered, configJSON)
	if pin != f.pin {
		f.guesses--
		return nil, juiceboxgo.ErrInvalidPin(f.guesses)
	}
	return f.secret, nil
}

func publicKeys(versions ...string) *response.GetPublicKeysResponse {
	var resp response.GetPublicKeysResponse
	resp.Data.UserResultsByRestIDs = make([]response.UserResultsWithPublicKeys, 1)
	keys := &resp.Data.UserResultsByRestIDs[0].Result.GetPublicKeys.PublicKeysWithTokenMap
	for _, version := range versions {
		var key response.PublicKeyWithTokenMap
		key.PublicKeyWithMetadata.Version = version
		key.TokenMap.KeyStoreTokenMapJSON = "config-" + version
		key.TokenMap.TokenMap = []response.KeyStoreTokenEntry{{Key: "ABCD"}}
		key.TokenMap.TokenMap[0].Value.Token = "jwt-" + version
		*keys = append(*keys, key)
	}
	return &resp
}

// scalar is a valid base64 P-256 private scalar's raw bytes.
func scalar(t *testing.T) []byte {
	t.Helper()
	key, err := ecdh.P256().GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	return key.Bytes()
}

func TestRecoverKeysUsesTheNewestRegisteredKey(t *testing.T) {
	decrypt, signing := scalar(t), scalar(t)
	jb := &fakeJuicebox{
		// 900 is registered, 1000 (newer) is not, 10 (older) is.
		registered: map[string]bool{"config-900": true, "config-10": true},
		pin:        "1234",
		secret:     append(append([]byte{}, decrypt...), signing...),
		guesses:    10,
	}
	keys, err := RecoverKeys(context.Background(), jb, publicKeys("10", "1000", "900"), "1234")
	if err != nil {
		t.Fatal(err)
	}
	if keys.SigningKeyVersion != "900" || len(jb.recovered) != 1 || jb.recovered[0] != "config-900" {
		t.Fatalf("recovered %+v from %v, want version 900", keys, jb.recovered)
	}
	if keys.DecryptKey != base64.StdEncoding.EncodeToString(decrypt) || keys.SigningKey != base64.StdEncoding.EncodeToString(signing) {
		t.Fatal("the secret splits into the decryption key, then the signing key")
	}
}

func TestRecoverKeysWrongPINSaysTheGuessesLeft(t *testing.T) {
	jb := &fakeJuicebox{registered: map[string]bool{"config-1": true}, pin: "1234", guesses: 5}
	_, err := RecoverKeys(context.Background(), jb, publicKeys("1"), "0000")
	var pinErr *PINError
	if !errors.As(err, &pinErr) || pinErr.GuessesLeft == nil || *pinErr.GuessesLeft != 4 {
		t.Fatalf("err = %v, want a PINError with 4 guesses left", err)
	}
	if !strings.Contains(err.Error(), "4 guesses left") {
		t.Fatalf("message %q", err)
	}
}

func TestRecoverKeysWithoutAPINSaysToSetOne(t *testing.T) {
	jb := &fakeJuicebox{registered: map[string]bool{}}
	for name, keys := range map[string]*response.GetPublicKeysResponse{
		"no response":     nil,
		"no keys":         publicKeys(),
		"none registered": publicKeys("1", "2"),
	} {
		if _, err := RecoverKeys(context.Background(), jb, keys, "1234"); !errors.Is(err, ErrNoChatPIN) {
			t.Errorf("%s: err = %v, want ErrNoChatPIN", name, err)
		}
	}
	if len(jb.recovered) != 0 {
		t.Fatal("no PIN guess may be spent without a registration")
	}
}

func TestRecoverKeysRefusesAnInvalidKey(t *testing.T) {
	jb := &fakeJuicebox{registered: map[string]bool{"config-1": true}, pin: "1", secret: make([]byte, 64)}
	if _, err := RecoverKeys(context.Background(), jb, publicKeys("1"), "1"); err == nil {
		t.Fatal("an all-zero scalar is not a key")
	}
}

func TestParseSecret(t *testing.T) {
	keys, err := parseSecret([]byte(`{"secret_key":"d","signing_key":"s"}`))
	if err != nil || keys.DecryptKey != "d" || keys.SigningKey != "s" {
		t.Fatalf("JSON secret: %+v, %v", keys, err)
	}
	keys, err = parseSecret(make([]byte, 32))
	if err != nil || keys.SigningKey != "" || keys.DecryptKey == "" {
		t.Fatalf("32-byte secret is the decryption key alone: %+v, %v", keys, err)
	}
	keys, err = parseSecret(make([]byte, 40))
	if err != nil || len(mustDecode(t, keys.DecryptKey)) != 32 || len(mustDecode(t, keys.SigningKey)) != 8 {
		t.Fatalf("40-byte secret: %+v, %v", keys, err)
	}
	if _, err := parseSecret(nil); err == nil {
		t.Fatal("an empty secret must be refused")
	}
}

func mustDecode(t *testing.T, value string) []byte {
	t.Helper()
	data, err := base64.StdEncoding.DecodeString(value)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func TestParseCookies(t *testing.T) {
	file := filepath.Join(t.TempDir(), "cookies.json")
	if err := os.WriteFile(file, []byte(`{"auth_token":"a","ct0":"c","twid":"u%3D1"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	for name, answer := range map[string]string{
		"json":          `{"auth_token":"a","ct0":"c","twid":"u%3D1"}`,
		"header":        "auth_token=a; ct0=c; twid=u%3D1",
		"header prefix": "Cookie: auth_token=a; ct0=c; twid=u%3D1",
		"file":          file,
	} {
		cookies, err := parseCookies(answer)
		if err != nil {
			t.Errorf("%s: %v", name, err)
			continue
		}
		if cookies["auth_token"] != "a" || cookies["ct0"] != "c" || cookies["twid"] != "u%3D1" {
			t.Errorf("%s: cookies = %v", name, cookies)
		}
	}
	for name, answer := range map[string]string{
		"empty":        "  ",
		"no ct0":       "auth_token=a",
		"bad json":     `{"auth_token":`,
		"missing file": filepath.Join(t.TempDir(), "none.json"),
	} {
		if _, err := parseCookies(answer); err == nil {
			t.Errorf("%s: must be refused", name)
		}
	}
}
