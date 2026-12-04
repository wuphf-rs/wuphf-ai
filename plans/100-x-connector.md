# Plan 100: An X connector on mautrix-twitter's XChat client

> **Executor instructions**: as plan 080. Read the whole plan before starting
> and honour the STOP conditions. Build in the milestone order under Steps:
> milestone 1 (one decrypted XChat message) decides whether the rest is
> worth building. Build limits: one build at a time, `CARGO_BUILD_JOBS=2`,
> `nice`; never build on battery (`/sys/class/power_supply/AC/online` = 0).
> Do not rebuild the dev binaries unless the owner asks. No local
> `nix build` of packages: the pre-commit hook checks the vendor hashes, and
> CI builds.

## Status

- **Priority**: P2
- **Effort**: XL (one plan by the owner's choice; milestones below)
- **Depends on**: — (plans 088, 098 and 099 are done and are used here)
- **Planned at**: `68e9152`, 2026-12-05
- **Category**: proto, core (platform only), new connector `connectors/x`,
  `providers/mediaconv`, `connectors/shared/functions`, packaging, docs

## Why

The owner wants their X (Twitter) DMs bridged like their WhatsApp and
Instagram chats: mirrored into Telegram topics, with replies from the mirror
going back to X.

X DMs are now mostly **XChat**: end-to-end encrypted conversations over a
websocket. The keys are recovered from X's Juicebox key backup with the
user's chat PIN. The official X API cannot read XChat, and it charges per
call. The only workable client is mautrix-twitter's `pkg/twittermeow`
(Go, AGPL-3.0, actively maintained, with XChat since March 2026).
`twittermeow` covers the protocol. The bridge glue upstream (PIN recovery,
the persistent key store, gap repair) lives in `pkg/connector`, which
imports `bridgev2`. This plan ports only the parts a wuphf connector needs.
Routing, deduplication, echo suppression and reply mapping stay in the core.

## Owner decisions (grilling, 2026-12-05)

| # | Decision |
|---|---|
| 1 | **Name `x` everywhere**: `Platform::X`, `platform = "x"`, connector id `x-main`, `connectors/x`, binary `wuphf-x`, `WUPHF_CONNECTOR_X_MAIN_TOKEN`. |
| 2 | **Login with cookies only** (`auth_token`, `ct0`), pasted in setup or read from a file. There is no password login: X's Jetfuel flow needs a Castle token that only X's JavaScript in a real browser produces (`ErrJetfuelCastleTokenRequired`), and SMS 2FA needs the same browser. |
| 3 | **The PIN is entered once at setup.** The keys recovered through Juicebox are stored in the connector's SQLite store, and the PIN is never saved. The account must already have a chat PIN (set in the X app); creating a first PIN is out of scope. |
| 4 | **Scope**: text and native replies both ways, group DMs, edits, deletes, reactions, catch-up after downtime, media both ways, and shared posts with their media. |
| 5 | **Shared posts** are resolved through X's public embed endpoint (no account requests). The same routine is served as **`x.fetch_post@1`** for a later wuphf-misc downloader. |
| 6 | **Outbound voice notes and GIFs** are converted by `providers/mediaconv` (`media.convert@1` gains OGG/Opus→M4A and MP4→GIF). The connector carries no ffmpeg. |
| 7 | **Pin mautrix-twitter to the latest `main` commit** (a pseudo-version). The last tag, v0.2609.0, is from September and predates the XChat fixes. Bump deliberately afterwards. |
| 8 | **Message requests are skipped.** They need upstream's REST polling. A request bridges once the owner accepts it in the X app. |
| 9 | **Catch-up is in this plan**: what arrived while the connector was down is replayed on start. |
| 10 | **Group DMs are in**, with participant labels (plan 098) and title renames. |
| 11 | **An optional `proxy`** (http/https/socks5) carries all X traffic, the XChat websocket included. |
| 12 | **One plan**, shipped through every deployment path from the first merge. |
| 13 | **AGPL notices** for both the X and the Instagram connector. |

Planner defaults, confirmed by the owner as a whole:

| # | Default |
|---|---|
| P1 | **One session file**, `x.session.db` (SQLite through `mattn/go-sqlite3`, as the Go WhatsApp connector uses), holding the cookies, the XChat key store and the catch-up positions, under `connectors/shared/sessionlock`. Changing accounts means running setup again. |
| P2 | **Chat ids are X's conversation ids**, unchanged: a one-to-one chat is `"<lowId>-<highId>"`, and a group has its own id. |
| P3 | **Registration** declares no threads, no topic creation, no disappearing timers and no topic icons. X is a source, never a mirror. |
| P4 | **Own-account messages are submitted**, so the core decides echo suppression, as with Instagram. Copies to X carry sender labels from `connectors/shared/rendering`, and the owner's own copies are unlabelled because the account is the owner's. |
| P5 | **X's refusals are reported as failures**, never worked around: an edit past X's limits (10 edits within 15 minutes), an emoji X refuses, an oversized file. |

## Design

### 1. Core: `Platform::X`

- `crates/wuphf-proto/common.proto`: `PLATFORM_X = 8;`. Regenerate
  `proto/go`; the pre-commit hook checks that it was staged.
- `crates/wuphf-model/src/routing.rs`: the `X` variant, `Display` `"x"`,
  `FromStr` `"x"`, and a row in the round-trip test table (`:588`).
- `crates/wuphf-runtime/src/grpc.rs` (`pb::Platform::X => Platform::X`) and
  `observer_service.rs` (the reverse).
- `crates/wuphf-tui/src/ui.rs`: label `"X"`.
- `crates/wuphf-settings/src/config.rs`: add `x` to the platform list in
  the doc comment (`:757`), plus a commented `x-main` connector and an `x-main`
  function provider in the generated `config/example.toml`.
- `crates/wuphf-cli/src/setup.rs`: the "No chats known yet" hint names
  `wuphf-x setup` too.
- No migration is expected: platforms are configuration, not stored rows.
  **STOP** if a table stores platforms as integers.

### 2. Connector layout (`connectors/x`, Go)

Module `github.com/wuphf-rs/wuphf-ai/connectors/x`, shaped like
`connectors/instagram`:

```
cmd/wuphf-x/main.go          run + setup subcommands
internal/config/             config type with tags → config.example.toml
internal/x/
  connector.go               session lifecycle, coreclient wiring, notices
  store.go                   x.session.db: schema, versioned migrations
  keystore.go                twittermeow crypto.KeyStore on store.go
  pin.go                     Juicebox key recovery (port of upstream keybackup.go)
  setup.go                   shared/setup Account: Link + Chats
  chats.go                   inbox → ChatName parts, ChatListEvent, renames
  updates.go                 XChat events → client frames
  sender.go                  dispatches → XChat sends, edits, deletes, reactions
  media.go                   XChat media in/out, media.convert calls
  shares.go                  shared posts → text, link and media
  postfetch.go               the public post fetch, x.fetch_post@1
  catchup.go                 positions and gap replay
  probe.go                   ProbeChats answers
```

Config keys: `core_address`, `connector_id`, `core_token_env`, `session_db`
(default `x.session.db`), `proxy` (empty: direct), `backfill_on_start`
(default true), `log_level` (runtime), `functions_token_env`, a
`[functions]` table (`provider_id`, `token_env`), and the capability keys,
documented as "leave false". Add the module to the pre-commit hook's
example-config loop (`scripts/git-hooks/pre-commit:74`).

### 3. Session store (`x.session.db`)

The tables are `schema_version`, `cookies(name, value)`,
`conversation_keys(conversation_id, key_version, key, not_for_us)`,
`own_signing_key`, `public_keys(user_id, key_version, …)`,
`conversation_tokens(conversation_id, token)` and
`positions(conversation_id, sequence_id)`. `keystore.go` implements every
method of `twittermeow/crypto.KeyStore` over them. Schema changes go
through numbered migrations inside the connector, in the spirit of
AGENTS.md. Refreshed cookies (`Client.GetCookies`) are written back on
change and on shutdown.

### 4. Setup: cookies, then PIN

`wuphf-x setup` → "Link account" (`connectors/shared/setup`):

1. Ask for the cookies: a JSON map, a `Cookie:` header string
   (`auth_token=…; ct0=…`), or a path to either. Validate with
   `LoadMessagesPage`, which gives "Linked as @handle".
2. Get the XChat token and the account's Juicebox configuration. If the
   account has no chat PIN, refuse with "Set a chat PIN in the X app, then
   link again".
3. Ask for the PIN, masked. `RecoverKeysFromJuicebox`, then store the
   signing and decryption keys. Keep the PIN only in memory while recovery
   runs. On a wrong PIN, show the guesses left and never retry on our own.
4. "Chats" lists the inbox (`chatdir`), with ids as in P2.

At run time, missing keys or rejected cookies leave the session unable to
bridge. The connector logs it and sends an owner notice ("X: run `wuphf-x
setup`"), as Instagram's `session.go` does, and keeps its core session
open so probes still answer.

### 5. From X to the core (`updates.go`, `chats.go`, `shares.go`, `media.go`)

- `MessageCreateEvent`:
  - `chat_id` is the conversation id, `platform_message_id` is XChat's
    message id (see the STOP on echo matching), `sender` is the X user id,
    and `sender_name` is the display name.
  - In a group, `participant` is the author (plan 098).
  - The reply target is `reply_to_platform_message_id`.
  - The text, and attachments downloaded and decrypted with
    `DownloadXChatMedia`, uploaded through `MediaTransport` (64 MiB cap, as
    Instagram).
- **Chat names** (plan 099): a direct chat is `ChatName{kind: DIRECT, title:
  display name, username: handle}`, and a group is `{kind: GROUP, title}`. A
  group title change is a `ChatUpdateEvent`. The inbox is sent as a
  `ChatListEvent` on connect (plan 088).
- Edits are `MessageEditEvent`, deletes for everyone are
  `MessageDeleteEvent`, and a reaction set or cleared is `ReactionEvent`.
- **Shared posts**: always the post's link, plus its text and author when
  the event carries them. The media comes from `postfetch.go`, attached in
  item order. A protected or failed fetch leaves text and link only, and the
  failure is logged.
- **Untouched for now**: member joins and leaves, read receipts, typing,
  disappearing timers. A disappearing message is bridged as an ordinary
  message, as for any connector that does not declare the capability.

### 6. From the core to X (`sender.go`, `media.go`)

- `MessageCreateDispatch`: `SendEncryptedMessage`, with the text (and its
  label per P4), a reply target, and attachments through `UploadXChatMedia`,
  within upstream's limits (5 MiB images, 15 MiB GIFs, 100 MiB files). The
  ack carries the id that the websocket echo will carry.
- **Conversions** through `media.convert@1`:
  - An OGG/Opus voice note becomes `audio/mp4` and is sent as an X voice
    note.
  - An MP4 animation (Telegram GIF) becomes `image/gif`.
  - When mediaconv is unavailable, the GIF goes as a video and the voice
    note as a text notice ("🎤 voice note, open on <source>").
- `MessageEditDispatch` → `SendEncryptedEdit`. `MessageDeleteDispatch` →
  `DeleteXChatMessage`. `ReactionDispatch` → `SendXChatReaction`, for the
  owner's reactions only; anyone else's are not set on the owner's account,
  as on Instagram.
- `MarkReadDispatch` and `ChatStateDispatch` are acknowledged without action
  for now.

### 7. Catch-up (`catchup.go`)

- After each event the core accepts, store the conversation's last
  sequence id.
- On start, with `backfill_on_start`, use `twittermeow`'s
  `XChatConnectHandler`, which runs before live dispatch. For every
  conversation with a stored position, page the events after it, oldest
  first. For a conversation new since the last run, replay at most 200
  messages since the last run's time.
- The core dedups by native id, so overlap is harmless. Port the paging
  logic from upstream `pkg/connector/xchat_gap.go` and `xchat_reconnect.go`
  with attribution.

### 8. `x.fetch_post@1` (`postfetch.go`, `connectors/shared/functions/x.go`)

- **Contract**, beside `instagram.go`: `XFetchPostName = "x.fetch_post"`,
  major 1. The args are `{"url"}`. The result is `{"items": [{"kind":
  "image"|"video"}], "author", "text", "skipped"}`, with media ids in item
  order. `ParseXPostLink` accepts `x.com`, `twitter.com` and `mobile.`
  hosts, `/<user>/status/<id>` and `/i/status/<id>`.
- **Fetch**: `GET
  https://cdn.syndication.twimg.com/tweet-result?id=<id>&token=<t>`, with
  `t` from the embed widget's formula (`(id / 1e15 * π)` in base 36, zeros
  and the dot removed). Photos use `media_url_https` with `?name=orig`.
  Videos and animated GIFs use the highest-bitrate `video/mp4` variant.
- No cookies are sent, but the request goes through `proxy`. Checked
  2026-12-05: HTTP 200 with text, author and `mediaDetails` for public
  posts, no login. Video variants were not checked.
- The function is served only when `[functions]` is configured. The core
  needs a matching `[[functions.providers]]` entry.

### 9. mediaconv (`providers/mediaconv/internal/convert/handler.go`)

- `target_mime_type` gains `audio/mp4` and `image/gif`.
  - `pick` sends `.ogg`/`.oga`/`.opus` (and any ffmpeg-decodable audio) →
    `audio/mp4` (ffmpeg `-vn -c:a aac`, `.m4a`).
  - `.mp4`/`.webm` → `image/gif` (palettegen/paletteuse, `-loop 0`, scaled
    down to fit 15 MiB).
- Update the schema enum, the README's table and the tests.

### 10. Proxy, probes, settings

- `proxy` goes to `Client.SetProxy` before any request.
  `Client.RequireProxy` is used when the key is set, so a bad proxy URL
  fails closed instead of leaking the host's IP.
- `ProbeChats`: `exists`, `member` and `can_send` from the inbox. `tools`
  is empty, because the connector runs no external program.
- Runtime settings: `log_level` only, declared like Instagram's. There are
  no commands.

### 11. Packaging and docs

- **Nix**: `nix/packages.nix` (module list, `wuphf-x = go { … }`, vendor
  hash via `scripts/update-vendor-hashes.sh`) and `nix/module.nix` (service
  options mirroring Instagram's).
- **Scripts**: `scripts/build-release.sh` (`ALL`, module path),
  `scripts/dev-bin/wuphf-x`, `scripts/dev-aliases.sh`,
  `scripts/dev-layout.kdl`.
- **Deploy**: `deploy/systemd/wuphf-x.service`,
  `deploy/systemd/env/x.env.example`, and the systemd README; in
  `deploy/docker`, the Dockerfile, `compose.yaml`, `.env.example` and README.
- **Docs**: `connectors/x/README.md`, `docs/connector-protocol.md`
  (Connectors), `docs/architecture.md`, wiki Components / Home /
  Configuration, top-level README.
- **AGPL notice**, one line each in the top-level README, `connectors/x`
  and `connectors/instagram`: the binary links AGPL-3.0 mautrix code, so it
  is distributed under AGPL-3.0, and its source is this repository. Upstream
  code that is ported keeps its copyright header.
- **Release notes**: `release/notes/0.6.0.md` while 0.6.0 is untagged
  (otherwise the next version). Mark the X connector experimental there.

## Steps

1. **Core platform** (§1), with its tests. Commit.
2. **Milestone 1, one decrypted message**: the skeleton, `store.go`,
   `keystore.go`, `pin.go`, setup's cookies and PIN, websocket connect, and
   one inbound XChat message decrypted and logged. **STOP gate**, below.
3. Inbound text, replies, groups, chat names and the chat list (§5).
4. Outbound text, replies, labels and echo matching (§6).
5. Edits, deletes and reactions both ways.
6. Catch-up (§7).
7. mediaconv (§9), then media both ways.
8. Shared posts and `x.fetch_post@1` (§8).
9. Proxy, probes, settings and notices (§10).
10. Packaging, docs, notices and release notes (§11). Update this plan's
    README row.

Commit at each step on `main`.

## Tests

- **core**: the `Platform::X` round trip (`routing.rs`); the proto mapping
  in both directions; the settings example regenerated.
- **connector**:
  - `keystore.go` against the `KeyStore` contract, including "not for us"
    keys and key-version lookups.
  - Store migrations from empty, and from each earlier version.
  - Cookie parsing in all three input forms.
  - Normalisation from recorded, redacted XChat payloads: a text, a reply, a
    group message carrying `participant`, an edit, a delete, a reaction, a
    shared post, a photo.
  - Chat names for direct chats and groups.
  - Catch-up: positions are stored only after the core accepts, replay is
    in order, and a new conversation is capped.
  - Dispatch → send arguments, including labels and conversion fallbacks.
  - Config example generation.
- **postfetch**: `ParseXPostLink` cases, the token formula against known
  pairs, and parsing a recorded `tweet-result` body (photo, video, GIF).
- **mediaconv**: both new pairs, skipped when ffmpeg lacks the encoder,
  as the existing tests do.

## Done criteria

- A fresh setup links with cookies and a PIN. The connector restarts
  without asking again.
- X → Telegram mirror: a DM, a group message (named author), a reply, an
  edit, a delete, a reaction, a photo, a video, a voice note, a shared
  public post (with media) and a shared protected post (link only).
- Telegram mirror → X: the same set, with a voice note arriving as an X
  voice note and a Telegram GIF as a GIF.
- Messages sent while the connector was down arrive on the next start, and
  none arrives twice.
- `x.fetch_post@1` answers a public post link through the core's broker.
- `go test ./...` passes in `connectors/x`, `connectors/shared` and
  `providers/mediaconv`. The core tests pass. The pre-commit hook passes
  (vendor hashes, example configs, proto).

## STOP conditions

- **Milestone 1 fails**: the PIN recovery or decryption cannot be made to
  work without upstream's `bridgev2` package, or Juicebox refuses. Stop,
  report what failed, and do not build further.
- **Echo matching**: the id a send returns cannot be matched with the id
  its websocket echo carries. The core's sent-copy loop prevention depends
  on it, so stop and report.
- **Unstable chat ids**: the same chat has different ids in the inbox, in
  XChat events and in the legacy endpoints. Stop and design a mapping with
  the owner.
- **Dependency conflict**: the upstream pin needs a newer Go than the
  repo's, or conflicts with a shared dependency (botconf, `go.mau.fi/util`).
  Stop and report the versions.
- **Public endpoint gone**: the endpoint no longer answers when step 8
  starts. Ship shares as text and link, make the function fail
  `UNAVAILABLE`, and record it in the notes. Do not switch to a logged-in
  fetch without asking.

## Rollback

Remove `connectors/x`, its packaging and its docs entries. `Platform::X`
and mediaconv's new conversions can stay, because neither changes
behaviour for other connectors.

## Not now

- Message requests (REST polling), read receipts either way, typing,
  disappearing timers, group admin actions, member join and leave notes,
  pin/mute/archive sync.
- Password login (needs a browser for Castle), and creating a first chat
  PIN.
- A wuphf-misc X downloader. It belongs in a generic link downloader
  (pattern → function) rather than a copy of the Instagram feature.
- A logged-in post fetch for protected posts.
- Converting inbound X voice notes (M4A) to OGG/Opus, so they show as voice
  notes on Telegram and WhatsApp.
