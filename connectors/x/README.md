# X Connector

`wuphf-x` bridges X (Twitter) DMs. It uses
[`mautrix-twitter`](https://github.com/mautrix/twitter)'s `twittermeow` client
for X's encrypted chats (XChat), pinned to a `main` commit in `go.mod`. See
`plans/100-x-connector.md`.

**Licence.** This binary links mautrix-twitter, which is AGPL-3.0, so the
built `wuphf-x` is distributed under AGPL-3.0. Its source is this repository.
`pin.go` and `keystore.go` are adapted from mautrix-twitter's
`pkg/connector` and keep its attribution.

## Status: plan 100 steps 1–8

Text bridges both ways:

- **From X:** DMs and group DMs, with replies, edits, deletes for everyone,
  reactions, group renames, and calls as a line of text. Each copy names its
  author. The connector also reports chat names (plan 099) and the chat
  list (plan 088).
- **To X:** text with replies and sender labels (plan 098), edits, deletes
  for everyone, and your own reactions.
- **Catch-up:** what arrived while the connector was down, or while its
  websocket reconnected, is replayed from the newest sequence id bridged
  (`backfill_on_start`). The first run starts from now: older history is not
  replayed.
- **Media both ways:** photos, videos, GIFs, voice notes and files from X
  are decrypted into the mirror (a voice note arrives as M4A audio). Going
  to X, media rides with its text: a voice note (OGG/Opus) is converted to
  an X voice note and a Telegram GIF (MP4) to a real GIF by the core's
  `media.convert@1` (`providers/mediaconv`, which needs
  `functions_token_env` when the core sets an invoke token). Without it, a
  GIF goes as a video and a voice note as a note. A medium X refuses (too
  large) becomes a note.
- **Shared posts:** a post shared into a chat arrives with its author, its
  text and its photos, videos and GIFs, read from X's public embed
  endpoint (no cookies, through `proxy`). A protected or deleted post stays
  a link.
- **`x.fetch_post@1`:** with `[functions]` set, the connector serves the
  same fetch through the core's function broker (for wuphf-misc): a post
  link in, its author, text and media out. The core needs a matching
  `[[functions.providers]]` entry.

Copies are addressed by their XChat **sequence id**: the id X's edits,
deletes, reactions and replies name, and the id a send's echo carries.
That is how the core recognises the echo of a message it sent.

Still to come (later steps of the plan): owner notices (expired cookies,
missing keys) and packaging. Message requests are not bridged: accept them
in the X app.

## Link the account

```sh
cp config.example.toml config.local.toml   # set proxy here if you use one
go run ./cmd/wuphf-x setup --config config.local.toml   # then: Link account
```

Setup asks for:

1. **The cookies of a logged-in x.com tab**, at least `auth_token` and `ct0`
   (`twid` too, if the export has it). Paste them as a JSON map, as a
   `Cookie:` header, or give the path of a file holding either.
2. **Your X chat PIN.** It is used once, to recover your XChat keys from X's
   key backup, and it is never saved. Each wrong PIN costs one of X's
   guesses, and setup says how many are left. An account without a chat PIN
   has to set one in the X app first.

The cookies and keys go into `session_db` (`x.session.db`). Keep it as
private as the cookies themselves. If it is lost, link again with the PIN.

## Run

```sh
export WUPHF_CONNECTOR_X_MAIN_TOKEN=replace-me   # the core's [[connectors]].token_env
go run ./cmd/wuphf-x --config config.local.toml
```

The core needs a `[[connectors]]` entry with `id = "x-main"` and
`platform = "x"`, and rules using X conversation ids as chat ids
(`wuphf-x setup` → Chats writes them to the chat directory, so the panel
can pick them by name).

When X wants the account confirmed in a browser, the error says so: finish
the checks on x.com, export fresh cookies and link again.
