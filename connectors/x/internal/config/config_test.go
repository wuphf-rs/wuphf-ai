package config

import (
	"strings"
	"testing"

	"github.com/wuphf-rs/wuphf-ai/connectors/shared/setup"
)

// The checked-in example is the description's: WUPHF_WRITE_EXAMPLES=1 go
// test ./... rewrites it.
func TestTheExampleIsGeneratedFromTheConfigType(t *testing.T) {
	if err := setup.CheckExample(Description(), "../../config.example.toml"); err != nil {
		t.Fatal(err)
	}
}

func TestExampleConfigLoads(t *testing.T) {
	cfg, err := Load("../../config.example.toml")
	if err != nil {
		t.Fatal(err)
	}
	if cfg.ConnectorID != "x-main" || cfg.SessionPath() != "x.session.db" || !cfg.ShouldBackfill() {
		t.Fatalf("unexpected example config: %+v", cfg)
	}
}

func TestValidate(t *testing.T) {
	base := "core_address = \"127.0.0.1:50051\"\nconnector_id = \"x-main\"\ncore_token_env = \"T\"\n"
	cases := []struct {
		name  string
		extra string
		want  string // empty: valid
	}{
		{"minimal", "", ""},
		{"socks proxy", "proxy = \"socks5://127.0.0.1:1080\"\n", ""},
		{"http proxy", "proxy = \"http://user:pw@proxy:3128\"\n", ""},
		{"bad scheme", "proxy = \"ftp://proxy\"\n", "scheme"},
		{"no host", "proxy = \"socks5://\"\n", "no host"},
		{"threads", "supports_threads = true\n", "no threads"},
		{"functions without id", "[functions]\ntoken_env = \"P\"\n", "provider_id"},
		{"functions", "[functions]\nprovider_id = \"x-main\"\ntoken_env = \"P\"\n", ""},
		{"bad log level", "log_level = \"loud\"\n", "log"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			_, err := Parse([]byte(base + tc.extra))
			switch {
			case tc.want == "" && err != nil:
				t.Fatalf("unexpected error: %v", err)
			case tc.want != "" && (err == nil || !strings.Contains(err.Error(), tc.want)):
				t.Fatalf("error = %v, want one containing %q", err, tc.want)
			}
		})
	}
	if _, err := Parse([]byte("connector_id = \"x-main\"")); err == nil {
		t.Fatal("a config without core_address must be refused")
	}
}

func TestDefaults(t *testing.T) {
	disabled := false
	if (File{BackfillOnStart: &disabled}).ShouldBackfill() {
		t.Fatal("backfill_on_start = false must disable catch-up")
	}
	if got := (Functions{}).Concurrency(); got != DefaultFetchConcurrency {
		t.Fatalf("Concurrency() = %d", got)
	}
	if got := (Runtime{LogLevel: "DEBUG"}).WithDefaults().LogLevel; got != "debug" {
		t.Fatalf("WithDefaults lowercases the level, got %q", got)
	}
}
