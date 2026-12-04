# Plan 098: Sender labels on WhatsApp and Instagram copies; Telegram groups as labelled sources

## Status

- **Priority**: P2
- **Effort**: L
- **Depends on**: none (builds on 080's `by_owner`, 087's rendering, 089's spans)
- **Planned at**: `6482792`, 2026-12-04
- **Status**: DONE (2026-12-04; migration 0030; live test pending the owner; see Notes)

## Why

A WhatsApp group bridged to a Telegram group (one-to-one, or a Telegram
group as the source of a many-to-one rule) has people on both sides. The
Telegram copies say who wrote each WhatsApp message ("🗣️: Alice"), but the
WhatsApp copies of Telegram messages carry no name: every Telegram member
shows up on WhatsApp as the owner's own number. Two gaps cause it:

- The Telegram connector never sets `MessageCreateEvent.participant`
  (`updates.go` `newEvent`), so the core never learns a Telegram message
  came from a group member who needs a label.
- Only Telegram renders a label (`sender.go` `senderLabel`). Both WhatsApp
  connectors and Instagram ignore the dispatch's `participant` and
  `sender_name`.

Today, owners typing in a Telegram mirror topic reach WhatsApp unlabelled,
and that must stay so: on WhatsApp the copy already comes from their own
number.

## Owner decisions (2026-12-04)

- **Owners are never labelled** on a platform whose account is the owner's
  (WhatsApp, Instagram). Everyone else is labelled.
- **Format matches Telegram**: a bold `🗣️: Alice` line, a blank line, then
  the text. WhatsApp bold is `*…*`; Instagram has no bold, so plain text.
- **Media with no caption** (stickers, voice notes, audio) get a short label
  message (`🗣️: Alice` plus the kind, like Telegram's `(Sticker)`), and the
  medium is sent as a reply to it. **Deleting the copy deletes both.**
- **Scope**: both WhatsApp connectors (Go `whatsapp`, `whatsapp-rust`) and
  Instagram.

## Design

### Who is labelled: the core decides owner-ness, the connector draws

This follows plan 080's `ReactionDispatch.by_owner`. The core says whether
the author is an owner; each connector knows whether its account is the
owner's and renders to match:

- **Core**: at ingest, `Message` gains `by_owner: bool` (serde default
  `false`, `skip_serializing_if` not). It is computed once with
  `CoreConfig::is_owner(origin.connector_id, author_account.unwrap_or(author_id), false)`,
  the same check `ingest.rs` already makes for 081/084/091. It is stored on
  the message, so edits (which rebuild from the stored `Message`) carry the
  same decision. This is a new field with a default, not a rename, so it
  needs no migration (the memory rule is about renames).
- **Wire**: `MessageCreateDispatch.by_owner = 20`
  and `MessageEditDispatch.by_owner = 10`, filled from
  `message.by_owner` in `grpc.rs` for `Action::Send` and `Action::Edit`.
  Notes and posts send `false`, and their connectors already skip labels.
- **Rule every connector applies**: label when `participant` is set and the
  dispatch is neither `system_note` nor `post`. WhatsApp and Instagram also
  require `!by_owner`, because their account is the owner's. Telegram keeps
  labelling owners: its user session is "not assumed to be your account"
  (README), so mirror topics keep today's behaviour exactly.
- `participant` stays what it is: the source's author id. Its other use,
  `MessageAuthor` for WhatsApp reaction keys, is unaffected. Copies on
  WhatsApp of a Telegram message are bridge-authored, so the key never reads
  a `telegram:user:N` id. Verify this; see STOP.
- `send.rs` (owner sends from the panel) keeps its manual unlabelled direct
  copy. Folding it into `by_owner` is a possible follow-up, not this plan.

### Telegram as a labelled source

`newEvent` sets `participant = senderID(message)` when the message is in a
group:

- `telegram:chat:N` (basic group): always.
- `telegram:channel:N`: only when it is a megagroup, not a broadcast post.
  `message.Post` set means a broadcast post: no participant, like
  whatsapp-rust's newsletter rule (`normalize.rs:552`). A message an admin
  sends "as the channel" or anonymously has a channel `from_id`: its
  participant is that peer and its name is the peer's title (already what
  `chatTitle(entities, from)` gives).
- `telegram:user:N` (DM): never.

This also makes messages in mirror topics (a megagroup) carry a
participant. Owners there are `by_owner`, so WhatsApp still gets them
unlabelled. A non-owner who writes in the mirror forum is now labelled on
WhatsApp, which is the point.

### Rendering on WhatsApp (both connectors)

One shared description, implemented twice (Go `sender.go`, Rust
`sender.rs`/`outbound.rs`):

- **Text**: `*🗣️: Name*\n\n` + text. Neither WhatsApp connector renders
  spans (plan 089) on its sends, so there is nothing to shift; Telegram
  already styles its body after its own label.
- **Captioned media** (image, video, document, GIF): the label goes in the
  first part's caption, before any text. Later album parts stay as today.
- **Text past `max_message_length`** (sent as `message.txt`): the label goes
  in the document's caption; the file holds only the text.
- **Uncaptioned media** (sticker, PTT voice note, audio): first a label
  message `*🗣️: Name*` + `\n_(Sticker)_` / `_(Voice note)_` / `_(Audio)_`.
  It carries the dispatch's quote (`ContextInfo`), if any, and the timer.
  Then the medium, quoting the label message, with the timer. **The
  medium's id is the copy**, so reactions and replies target it. The label
  message's id is reported as a part (below).
- **Name**: `sender_name`, falling back to `participant`, the same as
  Telegram's `senderLabel`.
- **Edits**: an in-place edit of text or caption re-renders the label with
  the same rule. The edit dispatch already carries `participant` and
  `sender_name`; it adds `by_owner`. Long-edit handling in whatsapp-rust
  measures the labelled text.

### Rendering on Instagram

Instagram sends text only (attachments are refused as unimplemented). Text
and edits get `🗣️: Name\n\n` + text, plain, with the same rule. Spans:
Instagram renders none today; if it gains them, shift them too.

### Copy parts: a copy made of several native messages

A label message is a second native message for one copy. To delete it with
the copy and to resolve a reply quoting it:

- **Wire**: `Acknowledgement.part_message_ids = 5` (repeated string): native
  messages sent for this dispatch besides `platform_message_id`.
  `MessageDeleteDispatch.target_part_message_ids` = 6:
  every recorded part, so the connector deletes them all (WhatsApp revokes
  each; tombstone mode tombstones only the main copy and revokes the
  label).
- **Storage** (`MessageStore`, migration `0030_message_copy_parts.sql`):
  table `message_copy_parts(endpoint_id, platform_message_id, message_id,
  PRIMARY KEY(endpoint_id, platform_message_id))`. `record_sent_copy`
  takes the parts. `message_id_for_copy` and `message_id_for_chat_copy`
  fall back to parts, so a WhatsApp reply quoting the label message
  resolves to the logical message. `is_sent_copy` also checks parts. Both
  backends implement it (`memory.rs`, `sqlite.rs`), with parity tests, and
  a `migration_tests` case.
- **Go `coreclient`**: `Sender.SendMessage` keeps its signature. A sender
  calls `coreclient.RecordPart(ctx, id)` on the context its send was given;
  each delivery attempt collects its own (`WithParts`), and the succeeding
  one's go on the ack. The Rust SDK's `Delivery` gains `parts`.
- **Also use it in Telegram's sticker-label fallback** (`sender.go:690`):
  the same orphaned label on delete, fixed for free. Album parts on
  WhatsApp and plan 086's long-caption reply are follow-ups, not this plan.

### Settings

None. The rule is fixed by the owner's decisions. A per-chat override
(`rendering.labels = auto|always|never`, plan 087) can be added later
without changing the wire: the core would set `by_owner`/`participant`
accordingly.

## Steps

1. **Core + model**: `Message.by_owner`, computed in `ingest_create`. Proto
   fields (create, edit, ack parts, delete parts), with `grpc.rs` mapping
   both ways. Regenerate Go bindings (`proto/go`) and refresh Go
   `vendorHash`es.
2. **Storage**: migration 0030, `MessageStore` parts methods, both backends,
   parity and migration tests. Ack handling in the core records parts;
   `Action::Delete` carries them.
3. **Telegram inbound**: `participant` for basic groups and megagroups, none
   for DMs and broadcast posts. Tests in `updates_test.go` for each kind,
   including sent-as-channel.
4. **whatsapp-rust**: label rendering (text + span shift, captions, text
   file, uncaptioned label message + reply, edits), parts on the ack, delete
   of parts. Unit tests per kind, owner unlabelled, note/post unlabelled.
5. **Go whatsapp**: the same as step 4.
6. **Instagram**: text and edit labels, tests.
7. **Telegram**: report the sticker-label fallback's label id as a part;
   delete parts.
8. **Docs**: `docs/architecture.md` (labels: who and where), each
   connector README, `docs/connector-protocol.md` (by_owner, parts),
   `docs/wiki/Concepts.md` if it describes labels. Update this plan's row
   in `plans/README.md`.

## Tests the core must have (AGENTS.md: identity, routing, storage)

- An owner's Telegram message (by `sender_account` in `owner_ids`) is
  stored `by_owner`; a member's is not; the edit dispatch carries the
  stored value.
- An ack with parts records them; a reply on the target quoting a part
  resolves to the message; a delete dispatch lists the parts; a reported
  delete of a part is recognised as the copy (echo-safe).
- Old stored messages without `by_owner` decode as `false`.

## Done criteria

- `cargo test --workspace`, clippy and `cargo fmt --check` are clean. Go
  `shared`, `telegram`, `whatsapp`, `instagram` tests are green and `go vet`
  is clean.
- Live (owner): in a WhatsApp group ↔ Telegram group bridge, a Telegram
  member's text, photo, sticker and voice note show on WhatsApp with
  `🗣️: Name`. The owner's own do not. Deleting the sticker on Telegram
  removes both WhatsApp messages. A WhatsApp member quoting the label
  message threads correctly on Telegram. Mirror topics look exactly as
  before.

## STOP conditions

- Any WhatsApp path builds a reaction or quote key from a dispatch's
  `participant` for a bridge-authored copy: a `telegram:user:N` id would
  then reach WhatsApp as a JID. Report it before changing the rule.
- A WhatsApp connector receives its own sends back as events (the label
  message would be mirrored as an owner message). Today neither does;
  if one does, parts must be recorded before the send returns. Report it.
- WhatsApp refuses a sticker or PTT that quotes a message.

## Rollback

Connectors that ignore `by_owner`/parts behave as before (proto3 defaults).
Reverting the Telegram `participant` change alone restores today's
unlabelled WhatsApp copies. Migration 0030 only adds a table.

## Notes (implementation, 2026-12-04)

- **Where the rule lives**: `rendering.SenderLabel(dispatch, ownerAccount)`
  in `connectors/shared/rendering/label.go` for Go,
  `wuphf_connector::sender_label` (`crates/wuphf-connector/src/label.rs`)
  for Rust. Telegram keeps its own `senderLabel`, which labels owners too.
- **Core**: `Message.by_owner` (serde default, skipped when false, so stored
  payloads are byte-identical); set in `ingest_create` with
  `is_owner(origin connector, author_account or author_id)`, and `true` on
  the owner's sends from wuphf (`send.rs`) and posts (`posts.rs`).
  `DispatchAck.parts`, `MessageCopy.parts` and `Action::Delete.parts` carry
  the parts; `fan_out_to_copies` hands each action its copy's parts and
  `release_blocked` binds them into a blocked delete.
- **Storage**: migration 0030 adds `message_copy_parts`;
  `acknowledge_dispatch(id, native_id, parts)`; `is_sent_copy`,
  `message_id_for_copy` and `message_id_for_chat_copy` fall back to parts.
  The in-memory backend indexes parts in `copy_ids`/`sent_copies`.
- **A failure after a label message was sent is permanent** (both WhatsApp
  connectors), like a partly sent album: a redelivery would send a second
  label.
- **Tombstones**: Telegram's tombstone mode replies to the copy and leaves
  its parts; the WhatsApp connectors always revoke.
- **Not labelled**: WhatsApp channel posts and story posts (owner posts),
  sticker packs (`/pack` is the owner's), notes.
- **Tests**: core +3, storage +3 (both backends, migration 0030), runtime wire +1, SDK +4,
  shared Go +2, Telegram +3, WhatsApp Go +8, Instagram +1, whatsapp-rust
  +7.
- **Live test (owner)**: in a WhatsApp group ↔ Telegram group bridge, a
  Telegram member's text, photo, sticker and voice note show on WhatsApp
  with `🗣️: Name`; yours do not; deleting the sticker on Telegram removes
  both WhatsApp messages; mirror topics look as before.
