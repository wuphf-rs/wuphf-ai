# Plan 095: Owner commands in bridged groups, /help and /start, startup notices

> **Executor instructions**: as plan 080. Written as built (2026-12-02).

## Status

- **Priority**: P2
- **Effort**: M
- **Depends on**: —
- **Category**: Telegram, runtime, settings

## Why

The owner asked (2026-12-02):

1. **`/wuphf` does nothing in a bridged group's General topic**, even with
   the helper bot's privacy mode off and `/wuphf@<helper bot>`. The bridge
   runs on a user session through another account, with a helper bot. A
   user session's panel only obeys its own account (`userFront.open`), so an
   owner typing from their own account was refused without a word. And
   `HelperChats` only served the helper's private chats ("groups it happens
   to be in get no answer").
2. **Notices when something starts:** the core, and each connector or
   provider (every reconnect, the owner chose), on Telegram.
3. **`/help` and `/start`**, in private chats and groups, registered so they
   show when typing `/`. `/start` shows the version and uptime.

## Decisions

| # | Decision |
|---|----------|
| 1 | The helper bot serves `/wuphf`, `/help` and `/start` in groups too, to owners only (the core's `Render` probe), as a bot panel in the command's topic (General: no topic), with the chat as the panel's context. It skips the bridge account's own messages, which the user session answers, so a command is answered once. Channel access hashes are remembered from update entities, like users'. |
| 2 | One Go table (`botCommands`) feeds the command menus and `/help`. Menus: private chats get `wuphf`, `help`, `start`; group admins also get `status`, `post`, `resync`. `/pack` is listed in `/help` but left out of the menu (from the menu Telegram may send `/pack@bot`, which the normalizer does not read). |
| 3 | `/help` and `/start` answer owners only, as text replies in the command's topic. A bot session takes them everywhere. A user session takes them in groups, or addressed to one of its names; a plain `/start` in a private chat is left alone (likely meant for that chat's bot). It answers only its own account's; anyone else's is the helper's. |
| 4 | `/start` shows the connector's version (`version.Version`) and its process uptime. |
| 5 | Startup notices go through `announce` (the `notify` targets): `🟢 wuphf core <v> started` once the listener is bound (bound before announcing, so a taken port fails instead), `🔌 <connector> connected` on each connector session registration in `ConnectorHub`, `🧩 Provider <id> connected` on each provider registration in `FunctionHub` (a callback: the functions crate does not depend on the runtime). One task words and sends them in report order. |
| 6 | `[notices] startups` (runtime, default on) turns startup notices off, read at each notice. No migration: a new optional setting. |

## Notes (as built)

- Telegram: `bot_commands.go` (table, menus, help/start text, uptime),
  `helper_chats.go` (groups, bridge skip, peer hashes, `helperContext`),
  `panel.go` (`Take` takes `/help`/`/start`; `panelFront.info`),
  `connector.go` (helper reads `UpdateNewChannelMessage`; both bots set the
  menus; `startHelper(bridge)` sets the bridge account first).
- Runtime: `startups.rs` (`Started`, `StartupNotices`);
  `ConnectorHub::with_startup_notices`; `FunctionHub::with_on_register`;
  `wuphf-server serve` binds with `TcpIncoming` before announcing.
- Tests: Go `bot_commands_test.go` and new group cases in
  `helper_chats_test.go`; Rust `startups/tests.rs`,
  `hub_reports_each_registered_session`,
  `each_registered_provider_session_is_reported`, the settings listing.
- Plugins (wuphf-misc) have no session to watch, so they get no notice.
- Live test pending the owner: `/wuphf`, `/help`, `/start` in a bridged
  group's General topic and in a mirror topic from the owner's own account;
  the menus on typing `/`; restart the core and a connector.
