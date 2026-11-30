# Plan 092: WhatsApp bios, picture updates and number changes

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P2
- **Effort**: M–L
- **Depends on**: — (the whatsmeow fork below)
- **Category**: protocol, core, settings, whatsapp-rust, WhatsApp (Go)

## Why

The owner asked (2026-12-01) for bio and picture updates, each set to post
only into existing topics or also to open a topic for a chat that has none,
and whether a WhatsApp number change is handled. Found:

1. **Pictures** are reported by both connectors and posted as "🖼️ Photo
   changed" — but only into existing topics, and a chat's *first* reported
   picture is stored silently as the baseline (`profile::apply`), so the
   first change of a DM's picture shows nothing.
2. **Bios** are not handled. whatsapp-rust raises `UserAboutUpdate`,
   whatsmeow `events.UserAbout`; neither connector listens.
3. **Empty bios**: WhatsApp sends status notifications with an empty
   `<set/>`. whatsmeow logs "Set status notification has unexpected content
   (<nil>)" and drops them; whatsapp-rust passes `""`. Most likely an
   expiring About (rolled out November 2025) running out, or the bio being
   hidden from this account; not the person deleting it.
4. **Number changes** are not handled. whatsapp-rust raises
   `ContactNumberChanged` (old/new phone JID, old/new LID) and stores the
   LID mappings; whatsmeow ignores `<notification type="contacts">`
   entirely. A LID-keyed DM keeps its topic only if the LID survives, the
   old number stays its alternate address, and a title taken from a contact
   saved under the old number goes stale; a phone-keyed DM gets a new topic.

## Design decisions (asked of the owner, 2026-12-01)

| # | Decision |
|---|---|
| 1 | **Bio and picture updates are separate per-chat settings** in `[chats]` blocks (and their connector-wide default), editable from the panel: `off`, `topics` (default: existing topics only), `mirror` (also open a topic for a chat that has none, when the routing rules mirror it; a chat no rule matches never gets one). |
| 2 | **Empty bios are ignored** by both connectors: no note, nothing stored. |
| 3 | **Number changes in both connectors**: a note in the DM's topic, the chat moved to the new number (same topic, old number still recognised), the topic renamed when its title changes. |
| 4 | **The Go connector uses a whatsmeow fork**, `github.com/wuphf-rs/whatsmeow`, branch `wuphf` (base: the pinned 1956f9683795), carrying: number changes (`events.ContactNumberChanged`, LID mappings stored), empty abouts dispatched as `UserAbout{Status: ""}` instead of the warning, and plan 090's `UploadWithMediaKey` + `MediaStickerPackThumbnail` (Go packs get their thumbnail). |

## Design

### Protocol (client.proto)

- `ChatUpdate.about = 14` (optional string): a person's bio. Distinct from
  `description` (a group's), so the wording and the setting differ.
- `ChatUpdate.number_change = 15`: `NumberChange { old_number, new_number }`
  (E.164 digits), reported on the DM's new canonical chat id. Never part of
  a snapshot.
- The move itself is the existing `IdentityMigrated`.

### Core

- **Profile** (`ChatProfile.about`, JSON, no migration): merged like
  `description`. A *live* (non-snapshot) bio or picture report is a change
  even with nothing stored: the platform only sends one when it changed.
  Snapshots stay silent baselines. (Check while implementing that neither
  connector sends a live picture report that is not a change.)
- **Notes**: "💬 Bio: <text>" (DMs; an empty about from a connector reads
  "💬 Bio removed", though both connectors drop empties), "🖼️ Photo
  changed" as now, "📱 Changed their number from +old to +new".
- **Settings**: `ChatSettings.bio_updates` and `picture_updates`
  (`ProfileUpdates`: `off | topics | mirror`, default `topics`), declared
  in the settings macro so merging, clash checks and the panel cover them.
  Group descriptions and participant notes are not affected.
- **Routing a profile note** (`profile.rs`): per conversation of the chat,
  the setting decides: `off` drops the note; `topics` keeps today's
  behaviour (a mirror without a thread is skipped); `mirror` also resolves
  the chat through the rules (`resolve_origin`, minting the endpoint and
  conversation as a first message would) and routes the note with
  `create_thread`, titled from the profile's title, else the chat id.
- **Number change**: the note goes to existing topics only (no setting);
  the title in the same report renames the topic as any title does.

### whatsapp-rust

- `Event::UserAboutUpdate`: an empty status is dropped (debug log); else a
  non-snapshot `ChatUpdate { chat_id: canonical, about, title }`.
- `Event::ContactNumberChanged`: `IdentityMigrated` old PN → new PN, and old
  LID → new LID when both are present and differ; then a `ChatUpdate` on the
  new canonical id with `number_change` and the DM's fresh title.
- Picture reports carry the DM's title (for a topic `mirror` opens).

### WhatsApp (Go)

- `go.mod`: `replace go.mau.fi/whatsmeow => github.com/wuphf-rs/whatsmeow
  <wuphf pseudo-version>`; vendorHash refreshed.
- `events.UserAbout` and `events.ContactNumberChanged` handled as above.
- Sticker packs: thumbnail uploaded with `UploadWithMediaKey(zip key)` as
  `MediaStickerPackThumbnail`, as whatsapp-rust does; plan 090's patch file
  is then superseded by the fork.

## Tests

- core: a live bio with nothing stored posts a note; a snapshot does not;
  `off` posts nothing; `topics` skips a chat without a topic; `mirror`
  opens one for a chat the rules mirror and not for one they do not; a
  number change posts its note and the move keeps the topic.
- settings: both keys parse in `[chats]` blocks and reach the panel.
- whatsapp-rust and Go: empty about dropped, about reported, number change
  reports the migration(s) then the update.

## Not now

- Bios of group members who have no DM conversation, in the group's topic.
- Upstreaming the fork's patches to tulir/whatsmeow.
