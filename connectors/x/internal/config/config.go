package config

import (
	"errors"
	"fmt"
	"net/url"
	"os"
	"strings"

	"github.com/pelletier/go-toml/v2"
	"github.com/propheci/botconf/go/describe"
	"github.com/wuphf-rs/wuphf-ai/connectors/shared/logging"
)

// File is the connector's config file. Each option is described once, in its
// tags (see the shared setup package); config.example.toml is generated from
// them.
type File struct {
	CoreAddress string `toml:"core_address" required:"true" example:"127.0.0.1:50051" doc:"The core's gRPC address."`
	ConnectorID string `toml:"connector_id" required:"true" example:"x-main" doc:"Must match a [[connectors]] entry in the core's configuration."`
	// CoreTokenEnv names the variable; the token itself is read from the
	// environment at startup.
	CoreTokenEnv string `toml:"core_token_env" required:"true" env:"token" example:"WUPHF_CONNECTOR_X_MAIN_TOKEN" doc:"Environment variable holding this connector's core token; must match the core's [[connectors]].token_env for this connector id."`
	// Empty means DefaultSessionDB.
	SessionDB string `toml:"session_db" default:"x.session.db" example:"x.session.db" doc:"The connector's own SQLite file: the X session cookies, the XChat keys recovered with your chat PIN, and how far each chat has been bridged. Written by \"wuphf-x setup\" (Link account); to change accounts, link again."`
	// Empty connects directly.
	Proxy string `toml:"proxy" hint:"socks5://127.0.0.1:1080" doc:"Send all X traffic, the XChat websocket included, through this proxy (http://, https:// or socks5:// URL)\n\nX may lock an account whose cookies suddenly appear from a datacenter address. Empty connects directly."`
	// X DMs have no topics; these stay false but are surfaced so the core's
	// capability gate is configured from one place.
	SupportsThreads     bool `toml:"supports_threads" doc:"X has no threads: leave false. The core may only use this connector as a single target or an identity source, never as a threaded mirror."`
	SupportsTopicCreate bool `toml:"supports_topic_create" doc:"X has no threads: leave false."`
	// Runtime holds the settings that may change while the connector runs.
	// Embedded, so the file keeps its layout (`log_level`).
	Runtime
	// Nil means enabled.
	BackfillOnStart *bool `toml:"backfill_on_start" default:"true" example:"true" doc:"Replay the XChat messages that arrived while the connector was down, from how far each chat had been bridged. The core dedups by native id, so nothing already bridged is repeated. Set it to false to bridge only what arrives from now on."`
	// FunctionsTokenEnv names the core's invoke token variable.
	FunctionsTokenEnv string `toml:"functions_token_env" env:"token" hint:"WUPHF_INVOKE_TOKEN" doc:"Environment variable holding the core's invoke token, when the core sets [functions] invoke_token_env.\n\nVoice notes and GIFs sent to X are converted by the core's media.convert function, which the providers/mediaconv process serves."`
	// Nil serves no function.
	Functions *Functions `toml:"functions" doc:"Serve x.fetch_post@1 (download a public post's media by link, for wuphf-misc) through the core's function broker. Needs a matching [[functions.providers]] entry in the core's config. Fetches use X's public embed endpoint, not this account."`
}

// Functions configures the provider session the connector opens next to its
// connector session.
type Functions struct {
	ProviderID string `toml:"provider_id" required:"true" hint:"x-main" doc:"The core's [[functions.providers]] id for this connector."`
	TokenEnv   string `toml:"token_env" required:"true" env:"token" hint:"WUPHF_PROVIDER_X_TOKEN" doc:"Environment variable holding the provider token; must match that provider entry's token_env."`
	// 0 means DefaultFetchConcurrency.
	MaxConcurrency uint32 `toml:"max_concurrency" default:"2" doc:"Caps the fetches that run at once."`
}

// Description is the config file's description, from File's tags.
func Description() *describe.Description {
	return describe.MustOf("wuphf X connector", fileDescription, File{})
}

const fileDescription = "Runtime settings (log_level) can also change while the connector runs: " +
	"the connector declares them to the core, which keeps any change (made from its settings panel " +
	"or `wuphf-server settings`, under `connector_settings.<connector id>`) and pushes it back here. " +
	"The values in this file are the base; unsetting a change returns to them.\n\n" +
	"Link the account with `wuphf-x setup` (Link account): it asks for the cookies of a logged-in " +
	"browser (auth_token and ct0) and your X chat PIN, which is used once and never saved.\n\n" +
	"Routing is owned entirely by the core: configure [rules.<id>] entries there, using X " +
	"conversation ids as chat ids (a one-to-one chat is \"<lower user id>-<higher user id>\")."

// DefaultFetchConcurrency is the fetch concurrency when max_concurrency is unset.
const DefaultFetchConcurrency = 2

// Concurrency returns the configured fetch concurrency, or the default.
func (f Functions) Concurrency() uint32 {
	if f.MaxConcurrency == 0 {
		return DefaultFetchConcurrency
	}
	return f.MaxConcurrency
}

// DefaultSessionDB is the session file used when session_db is unset.
const DefaultSessionDB = "x.session.db"

// SessionPath returns the configured session file, or the default.
func (c File) SessionPath() string {
	if c.SessionDB == "" {
		return DefaultSessionDB
	}
	return c.SessionDB
}

// Runtime holds the settings that can change while the connector runs. The
// connector declares them to the core (the `botconf` tags, see the shared
// settings package), which stores, validates and pushes every change; the
// values in the file are the base. Everything else in File is read once.
type Runtime struct {
	// LogLevel sets log verbosity (trace, debug, info, warn, error). Empty
	// means info; the WUPHF_LOG_LEVEL environment variable overrides it.
	LogLevel string `toml:"log_level" botconf:"Log level" example:"info" doc:"How much the connector logs (WUPHF_LOG_LEVEL wins)\n\nAny case; anything else is refused. Empty means info." jsonschema:"enum=trace,enum=debug,enum=info,enum=warn,enum=error"`
}

// WithDefaults fills in what an empty setting stands for, so the values
// declared to the core are explicit.
func (c Runtime) WithDefaults() Runtime {
	c.LogLevel = strings.ToLower(c.LogLevel)
	if c.LogLevel == "" {
		c.LogLevel = "info"
	}
	return c
}

// ShouldBackfill reports whether the connector replays what it missed,
// defaulting to true when the option is unset.
func (c File) ShouldBackfill() bool {
	return c.BackfillOnStart == nil || *c.BackfillOnStart
}

func Load(path string) (File, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return File{}, fmt.Errorf("read configuration: %w", err)
	}
	return Parse(data)
}

// Parse reads and checks a configuration's text.
func Parse(data []byte) (File, error) {
	var cfg File
	if err := toml.Unmarshal(data, &cfg); err != nil {
		return File{}, fmt.Errorf("decode configuration: %w", err)
	}
	if err := cfg.Validate(); err != nil {
		return File{}, err
	}
	return cfg, nil
}

func (c File) Validate() error {
	if err := logging.CheckLevel(c.LogLevel); err != nil {
		return err
	}
	if c.CoreAddress == "" || c.ConnectorID == "" || c.CoreTokenEnv == "" {
		return errors.New("core_address, connector_id, and core_token_env are required")
	}
	if c.SupportsThreads || c.SupportsTopicCreate {
		return errors.New("X has no threads: supports_threads and supports_topic_create must stay false")
	}
	if err := checkProxy(c.Proxy); err != nil {
		return err
	}
	if c.Functions != nil && (c.Functions.ProviderID == "" || c.Functions.TokenEnv == "") {
		return errors.New("[functions] needs provider_id and token_env")
	}
	return nil
}

// checkProxy refuses a proxy URL twittermeow cannot use, so a typo fails at
// startup instead of on the first request.
func checkProxy(proxy string) error {
	if proxy == "" {
		return nil
	}
	parsed, err := url.Parse(proxy)
	if err != nil {
		return fmt.Errorf("proxy: %w", err)
	}
	switch parsed.Scheme {
	case "http", "https", "socks5":
	default:
		return fmt.Errorf("proxy: scheme %q is not http, https or socks5", parsed.Scheme)
	}
	if parsed.Host == "" {
		return errors.New("proxy: no host")
	}
	return nil
}
