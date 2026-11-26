# Plan 088: Chat pickers offer every chat a connector can see

> **Executor instructions**: as plan 087 (same branch, same build limits).

## Status

- **Priority**: P1
- **Effort**: M
- **Depends on**: — (lands before 087 phase 1, whose `[chats]` forms pick
  chats, communities and connectors)
- **Category**: protocol / core / storage / runtime (settings panel) /
  connectors (Telegram, both WhatsApp, Instagram)

## Why

The settings panel's chat picker (`WuphfNames::chat_candidates`,
`crates/wuphf-runtime/src/settings_auth.rs`) lists only
`list_observed_chats`: chats with at least one message logged since the core
started. A chat nobody wrote in since then cannot be picked. The owner hit
this in wuphf-misc's Instagram module: only already-mirrored chats were
offered. wuphf-misc's settings are hosted by the core's panel, so they use
the same `wuphf.chat` domain (not verified from this repo).

The full list exists only at setup time: each connector's setup writes
`<connector_id>.chats.json` (`chat_directory`), read by the setup TUIs. The
core never reads it, and a connector on another machine (plan for remote
parts) has its file there, not on the core's host. Nothing asks a running
connector for its chats: `ProbeChats` only answers facts about chats the core
names.

## Design decisions (owner, 2026-11-26)

| # | Decision |
|---|---|
| 1 | **Every chat picker offers every chat the connector can see**, whether or not it has a mirror topic. |

Planner decisions (no owner input needed; change them in review if wrong):

| # | Decision |
|---|---|
| P1 | **Connectors push their chat list** rather than the core asking on each picker page: a `ChatListEvent { repeated DirectoryChat chats; bool complete }` after registration (complete) and when a new chat appears (incremental). The picker is then fast, works while a connector reconnects, and works for remote connectors. |
| P2 | The core stores it per connector in a new `known_chats` table (next free migration), replaced whole on a `complete` list. Behind the `Storage` trait. |
| P3 | Picker candidates = known chats ∪ observed chats ∪ chat profiles, merged by address form (`address_forms`), most recently active first, then by title. A chat with a mirror topic says so in its label (e.g. `Family · whatsapp-main · mirrored`). |
| P4 | The same list feeds a **community** picker (chats the connector reports as communities, plan 085) for 087's `community` selector. |
| P5 | The setup-time directory files stay as they are (offline setup). |

## Steps

1. Protocol: `ChatListEvent` (client.proto), sharing the `DirectoryChat`
   fields (`chat_id`, `title`, `kind`: direct / group / channel /
   community / broadcast).
2. Storage: `known_chats` table + migration + `migration_tests` case;
   `put_known_chats(connector, chats, complete)`, `list_known_chats()`.
3. Core / runtime: ingest the event; `chat_candidates` merges the three
   sources (P3); community candidates (P4).
4. Connectors, reusing each setup's `chats()` listing:
   - WhatsApp (Go): contacts + joined groups + newsletters at connect, and
     on history sync / group join.
   - whatsapp-rust: the same (`chats.rs`, `contacts.rs`, `groups.rs`).
   - Telegram: dialogs at connect (user session); a bot sees only chats it
     is in, reported as it learns them.
   - Instagram: the inbox threads at connect (`setup.go`'s listing), then
     new threads from the delta stream.
5. Tests: the core merge and dedup (phone + LID listed once), the label, a
   complete list replacing an old one; each connector's list with its fake
   client.
6. Docs: Concepts (where picker chats come from), connector-protocol.

## Open questions

- None blocking. If a WhatsApp account has thousands of contacts, the list
  may be large: send it in pages of ~500 (`complete` on the last page).
