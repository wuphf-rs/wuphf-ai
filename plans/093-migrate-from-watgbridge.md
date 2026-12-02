# Plan 093: Migrate a watgbridge database into a fresh wuphf database

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P2
- **Effort**: M–L
- **Depends on**: —
- **Category**: new crate `wuphf-watgbridge`, cli, docs

## Why

The owner asked (2026-12-01) for a way for watgbridge users to move to
wuphf without losing their topics. Without one, wuphf opens a new topic for
every chat, and replies, edits and deletes on everything bridged before the
switch stop crossing over.

watgbridge (`akshettrj/watgbridge`, the topic-based schema since 2023-01)
keeps its bridge state in five GORM tables. Its WhatsApp login database
(whatsmeow) is separate:

| watgbridge table | Holds | Imported as |
|---|---|---|
| `chat_thread_pairs` (`id` = WA chat, `tg_chat_id`, `tg_thread_id`) | chat ↔ topic | conversation + 2 endpoints + canonical aliases |
| `msg_id_pairs` (`id` = WA message id, `participant_id`, `wa_chat_id`, `tg_chat_id`, `tg_thread_id`, `tg_msg_id`) | message ↔ Telegram message | message + 2 copies |
| `contact_names` (`id` = JID user part, `server`, names) | names | `author_name` of imported messages only |
| `message_receipts`, `chat_ephemeral_settings`, `mark_read`, `auto_reacted` | per-message state | not imported (no wuphf equivalent, or read live) |
| whatsmeow `whatsmeow_lid_map` (`lid`, `pn`) in the login DB | phone ↔ LID | address links, and the canonical form of DM chats |

Found while surveying the owner's own `gobot.sqlite.db` (28 topics, 690
pairs):

1. **DMs are keyed by phone JID** in `chat_thread_pairs`
   (`918199984679@s.whatsapp.net`). Both wuphf WhatsApp connectors report a DM
   by its LID when they know it (`Identity::canonical`, Go `identity.go`), and
   the conversation is looked up by that form (`conversation_for_source`).
   Imported as-is, every DM would get a new topic.
2. **228 of 690 message pairs** have a `wa_chat_id` (an `@lid`) that matches
   no `chat_thread_pairs.id`. Every pair *does* match a topic by
   `(tg_chat_id, tg_thread_id)`, so messages are joined to their topic by
   that, not by chat id.
3. **Pseudo-chats**: `calls` (watgbridge's call log topic; plan 094 gives
   wuphf a Calls chat with the same id) and `status@broadcast` (which wuphf
   mirrors).
4. watgbridge never stored message text, media or timestamps.

## Design decisions (owner, 2026-12-01)

| # | Decision |
|---|---|
| 1 | **Fresh wuphf database only.** No merging into a database that already has conversations. |
| 2 | **Message pairs are imported**, so replies, edits, deletes and reactions on old messages keep working. |
| 3 | **For every watgbridge user**, not only the owner. So it reads every backend watgbridge supports (SQLite, Postgres, MySQL), and comes with a user guide. |
| 4 | **watgbridge's `calls` topic becomes wuphf's Calls topic** (plan 094; owner, 2026-12-02), so no second one is opened. |

Defaults taken by the planner (change them in review if wrong):

- Status-message pairs are skipped. Stories expired long ago, and an
  imported story would need an expiry. The `status@broadcast` topic itself
  is imported.
- Conversations are imported with `title: None` and `introduced: true`: no
  info card. The first title a chat reports renames its topic once into
  wuphf's format (`retitle_conversation`). `/resync all` (plan 091) does them
  all at once.
- A DM with no LID in the login DB is imported under its phone JID. The
  connector's `IdentityMigrated` moves it when it learns the LID.

## Design

### Command

```
wuphf-server migrate-watgbridge \
  --config config.local.toml \
  --watgbridge-config /path/to/watgbridge/config.yaml   # or --db URL + --wa-store URL
  [--rule <id>] [--dry-run]
```

- `--watgbridge-config` reads `database` (sqlite `path`, or the postgres or
  mysql keys) and `whatsapp.login_database` (default
  `file:wawebstore.db?foreign_keys=on`, relative to the config's
  directory). `--db` and `--wa-store` take URLs directly and override it.
  Without a login DB, DMs stay under phone JIDs and a warning says so.
- `--rule`: the wuphf rule the conversations belong to. It must be
  `many-to-one`, its `destination_chat` must be watgbridge's Telegram group,
  and its source connector must be a WhatsApp connector. When `--rule` is
  omitted, the importer picks the single rule that matches; zero or several
  matches is an error that lists the candidates.
- Refused while a core runs on the target database (`backup::lock_database`)
  and when the database has any conversation.
- Writes into `<database>.watgbridge-import`, then renames it over the
  target once everything is written and the pool is closed. A failure leaves
  the target untouched.
- `--dry-run` reads, translates and prints the report without writing.
- Report: topics imported (groups, DMs by LID, DMs by phone,
  status), pairs imported, and skipped counts by reason. Each reason names a
  few example ids.

### Crate `wuphf-watgbridge`

Three modules, so the translation is pure and testable without a database:

- **`source`**: `WatgbridgeSource` reads the rows above into plain structs
  (`TopicRow`, `PairRow`, `ContactRow`, `LidRow`) through sqlx, one
  implementation per backend. Add the `postgres` and `mysql` sqlx features
  to this crate only. Before reading, check that the needed columns exist.
  A pre-topic schema (`msg_id_pairs` without `tg_thread_id`) is refused with
  a message saying so. Optional columns are never read.
- **`translate`**: `fn translate(rows, target: &ImportTarget) -> ImportPlan`.
  Here `ImportTarget` is the rule id, both connector ids and platforms, and
  the Telegram group. `ImportPlan` holds the model objects plus the
  report. Rules:
  - Telegram chat: `-100<n>` → `telegram:channel:<n>`, thread →
    `Some("<tg_thread_id>")`. A pair or topic in another Telegram chat than
    the rule's is skipped ("other group"). A `tg_chat_id` not in the
    `-100…` form is skipped ("not a forum").
  - WhatsApp chat: a `@s.whatsapp.net` id with a LID becomes `<lid>@lid`
    (canonical alias) plus a non-canonical alias for the phone form. Store
    both directions as an `AddressLink`, and add links for every
    `whatsmeow_lid_map` row, so rule chat lists written by phone match.
    Groups, `@newsletter` and `status@broadcast` stay as they are. `calls`
    becomes plan 094's Calls chat on the rule's WhatsApp connector (chat id
    `calls`), with `title: None`, so the first call renames it to
    `📞 Calls`. Its message pairs are skipped: they carry no call id to
    edit.
  - Two topics that canonicalize to the same chat: keep the topic with the
    newest message (highest `tg_msg_id`). The others are skipped and
    reported. Their pairs are imported only if the topic they sit in was
    kept.
  - Conversation: `rule_id`, `source` = the WhatsApp chat (canonical),
    endpoints `[whatsapp, telegram-topic]`, `title: None`,
    `introduced: true`.
  - Message per pair, joined to its conversation by
    `(tg_chat_id, tg_thread_id)`: `author_id` = `participant` = the
    participant JID. `author_name` comes from `contact_names` (full name,
    else first name, push name, business name), matched on user part and
    server, and is `None` for the owner's own JID. `text: None`, no
    attachments, `reply_to: None`. `timestamp_ms` is the earliest
    `message_receipts.receipt_time` of the pair, else `0`. A zero reads as
    "old" everywhere it is compared (channel summaries, holds), which is
    correct.
  - Copies: WhatsApp is treated as the origin, since watgbridge does not
    record which side a message came from. The WhatsApp copy
    (`native_id` = the message id) is received; the Telegram copy
    (`native_id` = `tg_msg_id`) is sent. A pair whose Telegram id is already
    used, or whose `tg_msg_id` is 0, is skipped.
  - Every id (`ConversationId`, `EndpointId`, `MessageId`) is minted fresh.
- **`apply`**: writes an `ImportPlan` through `TopologyStore` and
  `MessageStore` only (`put_endpoint`, `put_alias`, `put_address_link`,
  `put_conversation`, `put_message`, `put_received_copy`,
  `record_sent_copy`). No SQL here.

`wuphf-cli` gets the subcommand and the watgbridge YAML reading (`serde_yaml`
for the two keys it needs). The new crate has no dependency on the CLI.

### Docs

`docs/migrating-from-watgbridge.md`, linked from the README:

1. Stop watgbridge, and keep its database.
2. Set up wuphf: the Telegram connector **with the same bot token**, because
   a bot can only edit and delete its own messages, and old copies need
   that. The bot stays admin with "manage topics". Add a WhatsApp connector,
   and a `many-to-one` rule from it to watgbridge's group.
3. Run `migrate-watgbridge --dry-run`, read the report, then run it for
   real.
4. Start wuphf and link WhatsApp again. watgbridge's whatsmeow session is
   not reused.
5. Optionally run `/resync all` in the group to rename every topic now.
6. What does not carry over: text and media of old messages (a reply to
   one quotes it without a preview on other devices), receipts, and the old
   call notes (the Calls topic itself is kept).

## STOP conditions

- An imported PN-keyed DM is not moved by the connector's
  `IdentityMigrated` (it gets a second topic once the LID is learned). Stop
  and report; the fix belongs in the core, not the importer.
- A reply from Telegram to an imported message reaches WhatsApp without the
  quote resolving (`message_id_for_copy` misses). Stop and report.

## Tests

- **translate** (pure): Telegram id conversion; a PN DM with a LID becomes
  LID + phone alias + links; one without stays phone; a LID-keyed pair joins
  its PN-keyed topic by thread; the `calls` topic becomes the Calls chat and
  its pairs are skipped; status pairs skipped and the topic kept; duplicate canonical topics keep the newest; another group
  skipped; a reused Telegram id skipped; owner's messages have no
  `author_name`; the report counts match.
- **source**: a SQLite fixture created from watgbridge's GORM schema (the
  `CREATE TABLE`s in `tests/fixtures`), plus a pre-topic schema that is
  refused. Postgres and MySQL share the queries and are not run in CI.
- **apply**, on both backends: after an import, `conversation_for_source`
  finds the conversation under the LID and under nothing else.
  `resolve_endpoint` resolves the phone alias. `message_id_for_copy` finds
  the message from both copies. `is_sent_copy` is true for the Telegram copy
  only.
- **core**, end to end on `InMemoryStorage`: after an import, a new message
  in an imported chat goes to the existing topic with no info card. A
  Telegram reply to an imported message quotes the WhatsApp copy. A
  WhatsApp edit of an imported message edits the Telegram copy.
- **cli**: refuses with conversations present; refuses while locked;
  `--dry-run` writes nothing; a failed run leaves the target untouched; rule
  auto-pick and its errors.

## Not now

- Reusing watgbridge's whatsmeow session for the Go WhatsApp connector, so
  no relinking is needed (same library; check the store format and the
  device identity first).
- Importing into a wuphf database that already has conversations.
- Topic names from Telegram (watgbridge never stored them; the first title
  report renames anyway).

## Notes (as built, 2026-12-02)

- **Writes in place, after a backup**, not into a temporary file renamed
  over the target. A "fresh" database may already hold settings (a setup or
  panel run before the import), and a rename would lose them. The CLI takes
  `SqliteStorage::backup_to` (`VACUUM INTO`, next to the database as
  `<database>.before-watgbridge`) and on a failure says to put it back.
  `TopologyStore::has_conversations` is the "fresh" check (both backends,
  parity tests).
- **No timestamps**: `message_receipts.receipt_time` is a different type in
  each of watgbridge's three backends, and the Any driver reads none of them
  portably. Every imported message has `timestamp_ms = 0`.
- **One reader for three backends**: sqlx's Any driver (`any`, `postgres`,
  `mysql` features on this crate only). `serde_yaml` reads the watgbridge
  config. A YAML number (`port: 5432`) is taken as text.
- watgbridge's Telegram group comes from `telegram.target_chat_id`, else the
  group most topics are in. With `--db` and no config, the login database is
  only read when `--wa-store` names it.
- The guide is a wiki page (`docs/wiki/Migrating-from-watgbridge.md`),
  linked from the sidebar and the README.
- On the owner's database (28 topics, 690 pairs): 28 conversations (9
  groups, 17 direct chats all under their LIDs, Status, Calls), 687
  messages (3 stories skipped), 3,584 links. It took 0.6 s. A second run is
  refused.
- Both STOP conditions are covered by `crates/wuphf-watgbridge/tests/core.rs`
  (through the real core) and pass: a phone-keyed DM moved to its LID keeps
  its topic, and a Telegram reply to an imported message quotes its
  WhatsApp copy.
