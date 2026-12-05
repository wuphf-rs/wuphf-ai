# X Connector

`wuphf-x` bridges X (Twitter) DMs. It uses
[`mautrix-twitter`](https://github.com/mautrix/twitter)'s `twittermeow` client
for X's encrypted chats (XChat), pinned to a `main` commit in `go.mod`. See
`plans/100-x-connector.md`.

**Licence.** This binary links mautrix-twitter, which is AGPL-3.0, so the
built `wuphf-x` is distributed under AGPL-3.0. Its source is this repository.
`pin.go` and `keystore.go` are adapted from mautrix-twitter's
`pkg/connector` and keep its attribution.

## Status: milestone 1

The connector links an account and decrypts XChat. It **does not talk to
the core yet**: `wuphf-x` loads the account, imports the newest inbox page
(the conversations' keys and latest messages), follows the XChat websocket,
and logs each message it decrypts. Bridging comes in the plan's next steps.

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

## Milestone 1 check

```sh
WUPHF_LOG_LEVEL=debug go run ./cmd/wuphf-x --config config.local.toml
```

Expected: `X account loaded`, `imported the first XChat inbox page` with
`imported` > 0, a `decrypted an XChat message` line for each recent message,
and new DMs logged as they arrive. At `debug` level the text is logged too.

When X wants the account confirmed in a browser, the error says so: finish
the checks on x.com, export fresh cookies and link again.
