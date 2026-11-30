# Plan 091: `/resync` — put a mirror topic's name back to the title the core has

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P3
- **Effort**: S–M
- **Depends on**: —
- **Category**: core, runtime, storage (one query, no migration), Telegram

## Why

The owner asked (2026-12-01) for a command to resync topic names "in case
new info has shown up for them". A mirror topic is renamed only when the
core records a *changed* title (`retitle_conversation`), so a topic stays
wrong when:

1. its rename dispatch failed (since 593d835 a Telegram 400 is permanent):
   the core already stored the new title, so it never tries again;
2. someone renamed the topic by hand on Telegram.

## Design decisions (asked of the owner, 2026-12-01)

| # | Decision |
|---|---|
| 1 | **`/resync` in a mirror topic resyncs that topic; `/resync all` (in any mirror topic) resyncs every mirror topic of that forum**, paced. |
| 2 | **The title is the one the core already stores** (`Conversation.title`). No new protocol request; the source connectors are not asked again. A name only the source connector knows (a push name learned from a group, a LID mapped to a number later) still waits for that chat's next message or contact sync. |
| 3 | **Name only**: nothing else of the chat's profile is touched, no notes. |
| 4 | **Silent**: the command message is deleted; the topic just gets its name (Telegram adds its own "renamed" line only when the name really changes). |

## Cost

- `/resync`: one `messages.editForumTopic` call. No WhatsApp or Instagram
  traffic.
- `/resync all`: one edit per mirror topic of the forum, at most one every
  `RESYNC_EVERY` (3 s): 300 topics take 15 minutes. Dispatches reach a
  connector one at a time, so an unpaced burst would run into Telegram's
  FLOOD_WAIT and hold every mirrored message behind it; paced, ordinary
  messages interleave. Topics already right cost an edit that Telegram
  answers `TOPIC_NOT_MODIFIED` (no service message).

## Design

- **Command parsing** (core, new `commands.rs`): one parser for owner
  commands, `/word[!][@bot] [rest]` → `OwnerCommand { word, bang, rest }`.
  `posts::post_command` moves onto it; `/resync` is the second user. Words
  are case-insensitive; `/resync all` is `rest == "all"`; any other rest is
  a plain `/resync`.
- **Who and where**: the owner only (`routing.is_owner`, as `/status`), only
  in a mirror topic (the origin endpoint has a thread and is a mirror of
  its conversation). Anywhere else the message is routed as today.
- **Ingest** (`ingest.rs`, next to the post command; new `resync.rs`): the
  command is stored (dedup) but never routed. The outcome's dispatches are
  `Action::Delete` of the command at its origin endpoint plus:
  - `/resync`: `route_retitle(conversation, title)` restricted to the origin
    endpoint, *without* `retitle_conversation`'s unchanged check. A
    conversation without a title yet (topic named with the raw chat id)
    gets nothing.
  - `/resync all`: every mirror thread endpoint of the origin's
    `(connector, chat)` is put on the core's in-memory resync queue
    (`Mutex<VecDeque<EndpointId>>` plus a set, so a second `/resync all`
    adds nothing twice). Lost on restart; the owner sends it again.
- **Storage**: `thread_endpoints(connector_id, chat_id) -> Vec<Endpoint>`
  (endpoints with a thread id in that chat; SQLite query on the existing
  table, no migration) in the `Storage` trait and both implementations.
- **Pacing** (runtime, as story expiry and reaction polls):
  `Core::next_resync() -> Option<Dispatch>` pops the next endpoint and
  builds its rename (skipping one whose conversation lost its title or
  thread); `OwnerMessageSender::spawn_title_resyncs(RESYNC_EVERY)` injects
  it. Wired where the other two tasks are spawned.
- **Telegram** (`sender.go` `RetitleThread`): `TOPIC_NOT_MODIFIED` is a
  success (as `chatstate.go` already treats it), not a permanent 400.
- **Deleting the command**: the core's `Action::Delete` at the origin
  endpoint, delivered like any mirror delete.

## Tests

- core: `/resync` in a mirror topic renames that topic even when the title
  is unchanged, deletes the command, routes nothing; from a non-owner or
  outside a mirror topic it is an ordinary message; a conversation without
  a title renames nothing.
- core: `/resync all` queues every thread endpoint of the forum once (twice
  sent, queued once); `next_resync` yields one rename per call, then
  `None`.
- core: `commands.rs` parsing table; `/status` tests unchanged.
- storage: `thread_endpoints` in both backends.
- Telegram: `RetitleThread` with `TOPIC_NOT_MODIFIED` acknowledges.

## Docs

Wiki Configuration "Common setups" (owner commands in a topic:
`/status`, `/pack`, `/resync`), Concepts (titles), `plans/README.md`.

## Not now

- Asking the source connector for a fresh title (decision 2). It would be a
  `DescribeChats` request answered with `ChatUpdate`s, like `ProbeChats`,
  in all three source connectors: one local-store read per WhatsApp DM, one
  group-info query per WhatsApp group, one thread fetch per Instagram
  thread, which `/resync all` would also have to pace.
- Skipping edits of topics already right by reading the forum's topics
  first (`channels.getForumTopics`, 100 per call) in the Telegram
  connector.
