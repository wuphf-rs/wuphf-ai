# Plan 096: Media retention — purge stored media by age and total size

> Supersedes spike 016 (its questions are answered below, against the code at
> `8a9c9ad`). Plan 074's manual "purge media" builds on the storage methods
> added here; its "there is no retention policy" line no longer holds.

## Status

- **Priority**: P1
- **Effort**: M
- **Depends on**: none
- **Planned at**: `8a9c9ad`, 2026-12-04

## Why

Every media file the core receives is stored as a BLOB in `media_blobs` and
kept forever once a message refers to it. Only orphans are pruned, and only
inline while another upload runs. The database grows without bound, and
every backup copies all of it.

## Owner decisions (2026-12-04)

- **Runtime setting plus per-chat overrides.** The global policy is a runtime
  section changeable from `/wuphf` and `wuphf-server settings`. A `[chats]`
  block can override the age for one chat, or keep its media forever.
- **Default: a 5 GiB size cap, no age limit.** Existing installs over 5 GiB
  lose their oldest media on the first sweep after upgrading.
- **Space is given back to the OS** with incremental auto_vacuum: the
  database is converted once at startup, then `PRAGMA incremental_vacuum`
  runs after each sweep that removed anything.

## Design

### What a purge does

Purging removes the bytes and keeps the media row and its metadata:
`contents` becomes an empty blob and `purged_at_ms` is set. Messages,
copies, attachments and reply mapping are untouched, so edits, deletes,
replies and reactions keep working (they need ids and metadata, never bytes).
`MediaStore::media` returns `None` for purged media, so a late download gets
NOT_FOUND, exactly as for media that never existed.

Bytes are only read when a destination connector executes a create dispatch
(Telegram `sender.go` `sendAttachment`/`albumItem`, `sender_read.go`
`sendInlineCopy`; WhatsApp Go `sender.go:479`; whatsapp-rust `sender.rs:57`)
and by function providers during such a dispatch. Long-edit swaps (plan 086)
reuse the copy already on Telegram (`edit_long.go`). Reply quotes carry only
`Attachment` metadata. So once no undelivered dispatch needs a media file, its
bytes are only an archive.

### Never purged

- Media of a message with a `pending` or `blocked` dispatch.
- Media named in a held dispatch (plan 079) or a message in the provisioning
  stash.
- A chat profile's avatar (info cards use it).
- Media no message refers to: the orphan prune deletes these whole, after
  `orphan_media_retention_seconds`, as before.
- Media of a conversation whose `[chats]` settings say `keep_media = true`.

A dispatch that is `failed` does not protect its media. Retrying it after
the purge fails with "media not found".

### Settings

`[media_retention]` (runtime):

| Key | Default | Meaning |
|-----|---------|---------|
| `max_age_days` | `0` | Media stored longer than this loses its bytes. `0` = no age limit. |
| `max_total_mb` | `5120` | When the stored media add up to more than this many MiB, the oldest lose their bytes until they fit. `0` = no cap. |

The total counts only the media bytes still stored, not the database file.

Per chat (`[chats.<name>]`, resolved for a conversation from its source chat,
like `stories`):

| Key | Meaning |
|-----|---------|
| `media_max_age_days` | This chat's age limit instead of the global one. `0` = no age limit here (the size cap still applies). |
| `keep_media` | `true`: this chat's media is never purged, by age or by size. |

### The sweep

`Core::sweep_media(now_ms, orphan_cutoff_ms)` in `wuphf-core/src/media_retention.rs`.
A runtime task (`wuphf_runtime::media::spawn_media_sweeps`) runs it every
15 minutes, starting at once. Inline pruning on upload is removed: the sweep
owns both prunes, so an idle server reclaims space too.

1. Prune orphans older than the orphan cutoff.
2. If any `[chats]` block sets `media_max_age_days` or `keep_media`, resolve
   the settings of every conversation that still holds media
   (`MediaStore::media_conversations`). Each conversation then counts as
   kept, custom (its own age), or default. With no such blocks, skip this
   step: the common case costs nothing.
3. Age pass: the global age over every conversation except the kept and
   custom ones, then each custom age over its own conversation. Batches of
   500, oldest first, until a batch comes back empty.
4. Size pass: while the stored total is over the cap, purge the oldest
   purgeable media (except kept conversations) until it fits. If nothing
   purgeable is left and the total is still over the cap (everything is
   in flight or kept), log a warning and stop.
5. If anything was removed, call `MediaStore::reclaim_space`
   (`PRAGMA incremental_vacuum`; a no-op in memory).

Errors are logged, and the next tick tries again.

### Storage

Migration `0028_media_retention.sql`:

- `media_blobs.purged_at_ms INTEGER` (NULL = bytes present);
- `message_media.conversation_id TEXT`, backfilled from
  `messages.payload ->> '$.conversation_id'`, kept by `put_message`, and
  indexed, so a per-conversation pass is an index lookup and not a scan of
  JSON payloads;
- `media_blobs_unpurged_idx ON media_blobs (stored_at_ms, id, length(contents))
  WHERE purged_at_ms IS NULL`, named by `INDEXED BY` in every sweep query.
  `stored_at_ms` and `purged_at_ms` sit after the `contents` blob, so reading
  them from a row walks the blob's overflow pages. A sweep reads only this
  index and never a row (checked with `EXPLAIN` on a copy of the owner's
  database: no column read on the table cursor).

`MediaStore` additions:

- `purgeable_media(&PurgeableMedia) -> Vec<StoredMediaInfo>`, oldest first
  (`stored_at_ms`, then id). `PurgeableMedia { stored_before_ms: Option<i64>,
  conversation: Option<ConversationId>, except_conversations:
  Vec<ConversationId>, limit: usize }`. Applies every "never purged" rule
  except the per-chat ones, which the core passes in.
- `purge_media(&[MediaId], purged_at_ms) -> u64`: the bytes freed.
- `stored_media_bytes() -> u64`.
- `media_conversations() -> Vec<ConversationId>`.
- `reclaim_space()`.

`SqliteStorage::enable_incremental_vacuum()` is called once by `serve()`. When
`PRAGMA auto_vacuum` is not already `INCREMENTAL` (2), it sets it and runs
`VACUUM`, logged before and after. The `VACUUM` needs free disk equal to the
database size and blocks startup while it runs (one time only).

Plan 074 can build its "purge one conversation's media older than N days" on
`purgeable_media` + `purge_media`.

## Steps

1. Migration 0028 + a `migration_tests` case: the backfill fills
   `conversation_id`, existing blobs stay unpurged.
2. Storage: the new `MediaStore` methods on both backends; `put_message`
   writes `conversation_id`; `media()` hides purged media. Parity tests (both
   backends): never purged rules (pending/blocked dispatch, held dispatch,
   stash, avatar, orphan), oldest-first order, conversation filter, except
   list, byte accounting, purged media reads as `None` and is not offered
   again.
3. Settings: `[media_retention]` (`MediaRetentionConfig`, runtime, new panel
   kinds), `media_max_age_days` / `keep_media` in `ChatSettings` and the
   `[chats]` panel form, `MediaRetentionSettings` on `RoutingConfig`.
   Regenerate `config/example.toml`; extend the runtime-settings test.
4. Core: `media_retention.rs` with `sweep_media` and core tests: age only,
   size only, both, per-chat age, `keep_media` exempt from both, in-flight
   media survive the cap, policy off does nothing.
5. Runtime: drop inline prune and the orphan argument from
   `GrpcMediaService`; `spawn_media_sweeps`; `serve()` enables incremental
   vacuum and spawns the task.
6. Docs: architecture "Media" section, wiki Configuration, README row.

## Done criteria

- [x] `cargo test -p wuphf-storage -p wuphf-core -p wuphf-settings -p wuphf-runtime -p wuphf-connector` green
- [x] `cargo clippy` clean on those crates
- [x] `config/example.toml` regenerated
- [x] Docs updated; README row DONE

## STOP conditions

- A connector turns out to read media bytes outside create-dispatch
  execution (a purge would then break a live feature).
- `VACUUM` at startup cannot run (for example while another process holds
  the database). Report it instead of skipping the conversion silently.

## Rollback

Set `max_total_mb = 0` and `max_age_days = 0`. Purged bytes cannot come back.
The migration only adds columns and an index. Leaving auto_vacuum on is
harmless.
