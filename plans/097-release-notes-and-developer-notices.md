# Plan 097: Release notes and developer notices to the owner

## Status

- **Priority**: P2
- **Effort**: M
- **Depends on**: none (uses plan 064's signed-release machinery)
- **Planned at**: `5acc1e4`, 2026-12-04

## Why

The developer has no way to tell users anything. Release notes are GitHub's
generated commit list, which nobody running wuphf reads. Users update by
pulling a Docker image, a Nix rebuild or `wuphf-server update`, and none of
these shows what changed. There is also no channel for an urgent word
between releases ("WhatsApp broke login; update to 0.5.1").

## Owner decisions (2026-12-04)

- **Release notes are built into the binary**: `release/notes/X.Y.Z.md`,
  written before tagging. The first start at a new version sends the notes
  of every version since the one this database last saw. Works the same for
  Docker, Nix and `update`, and offline.
- **Developer notices come from a signed remote feed**: `release/notices.toml`
  in the repository, signed with the release minisign key (trusted comment
  `wuphf notices`). The core polls it, and sends each notice once.
- **Delivered to the `notify` chats**, with two runtime toggles,
  `notices.release_notes` and `notices.developer`, both on by default.

## Design

### Release notes

- `release/notes/<version>.md`: plain text (Telegram shows Markdown
  markers as they are), short bullets. Other files there (`README.md`) are
  ignored.
- `wuphf-update`'s build script embeds every note (`OUT_DIR/release_notes.rs`).
  A file name that is not a semver version fails the build.
- At start, `wuphf-cli` decides from the database's history:
  - **fresh database** (no announcements, no conversations): send nothing
    and mark every embedded note up to this version as announced;
  - **upgraded from before plan 097** (no announcements, has
    conversations): send this version's note only, mark the older ones;
  - **otherwise**: send every note up to this version not yet announced,
    oldest first.

  Notes newer than the running version (a dev build on `main`) are ignored.
  With `notices.release_notes` off, the notes are marked, not sent, so
  turning it on later sends no backlog.
- `scripts/release.sh X.Y.Z` refuses to tag without `release/notes/X.Y.Z.md`.

### Developer notices

```toml
# release/notices.toml
[[notice]]
id = "2026-12-05-whatsapp-login"   # unique forever; sent once per core
versions = "<0.5.1"                # optional semver requirement on the core
text = """
WhatsApp changed its login. Update to 0.5.1 …
"""
```

- The developer edits the file, runs `scripts/sign-notices.sh` (minisign,
  key at `~/.minisign/wuphf-release.key` or `$MINISIGN_KEY`), and commits
  both files to `main`.
- The core fetches `notices.feed_url` (default: the file on `main`, raw from
  GitHub) and `<feed_url>.minisig`. It checks the signature with the key from
  `updates.wuphf.public_key` (default: wuphf's built-in release key) and the
  trusted comment, then sends each notice whose `versions` matches the
  running version and whose id was not announced yet. The fetch runs 2
  minutes after start, then every 6 hours, while `notices.developer` is on.
  It is independent of `updates.check_interval_seconds` (the Docker image
  turns that check off). A feed that fails to fetch or verify is logged and
  sends nothing.
- A replayed older feed is harmless: it is validly signed, and its ids were
  already announced.

### Storage

Migration `0029_announcements.sql`: `announcements(id TEXT PRIMARY KEY,
announced_at_ms INTEGER NOT NULL)`. Ids are `release-notes/<version>` and
`notice/<id>`. A new role trait `AnnouncementLog`, outside `Storage` like
`PanelTokens`: `announced_ids()` and `record_announced(ids, at_ms)`.

### Where code lives

- `wuphf-update/src/news.rs`: the embedded notes, the feed (parse, verify,
  fetch, filter), the release-note decision, and the wording. Pure, apart
  from the fetch behind `Fetch`.
- `wuphf-cli/src/news.rs`: the start-time notes and the polling task, over
  `AnnouncementLog` and `OwnerMessageSender::announce`.

### Settings

`[notices]`: `release_notes` (runtime, default true), `developer` (runtime,
default true), `feed_url` (file only).

## Steps

1. Migration 0029, `AnnouncementLog` on both backends, parity and
   migration tests.
2. `wuphf-update`: build script, `news.rs`, tests (decisions, feed
   verification, version filter, fetch over fixtures, embedded notes parse).
3. Settings: the three keys, runtime-settings test, example regenerated.
4. CLI: `news.rs`, wired into `serve`.
5. Release tooling: `release/notes/`, the first note, `release/notices.toml`
   signed empty, `scripts/sign-notices.sh`, `release.sh`'s check, the Nix
   source set gains `release/notes`.
6. Docs: `release/README.md`, wiki Configuration, README row.

## Done criteria

- [x] `cargo test -p wuphf-storage -p wuphf-update -p wuphf-settings -p wuphf-cli` green; clippy clean
- [x] `release/notices.toml.minisig` verifies against `release/minisign.pub`
- [x] Docs and README row updated

## STOP conditions

- The local signing key does not match `release/minisign.pub`. Notices would
  then be refused by every core, so report it instead of committing a
  signature.
