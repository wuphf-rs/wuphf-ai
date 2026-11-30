# Plan 090: Send a whole Telegram sticker set to WhatsApp as installable packs

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P2
- **Effort**: L
- **Depends on**: —
- **Category**: protocol, core, Telegram, WhatsApp (both), mediaconv

## Why

The owner wants to give a WhatsApp chat a whole Telegram sticker set, not
one sticker at a time (2026-12-01). WhatsApp has an installable sticker pack
message (`StickerPackMessage`: a zip of WebP stickers, a cover, a JPEG
thumbnail; the recipient taps Add). whatsapp-rust builds one
(`wacore::sticker_pack`); whatsmeow downloads them but cannot upload the
thumbnail under the pack's media key (`Upload` always picks a fresh key and
has no thumbnail media type).

## Design decisions (asked of the owner, 2026-12-01)

| # | Decision |
|---|---|
| 1 | **`/pack` as a reply to a sticker** in a chat that mirrors a WhatsApp chat (a forum topic) sends the sticker's whole set there. The `/pack` text is not mirrored as text. |
| 2 | **Installable packs**, at most 60 stickers each (WhatsApp Web's limit): a 120-sticker set is two packs, "Title (1/2)" and "Title (2/2)". |
| 3 | **Both WhatsApp connectors.** The Go one sends the pack **without its thumbnail** (the preview in the chat may be blank) until whatsmeow can upload with a given media key; that patch now lives on the `wuphf-rs/whatsmeow` fork (plan 092), and the Go connector sends the thumbnail. |
| 4 | **Telegram → WhatsApp only.** A pack shared on WhatsApp arrives as before. |

## Design

- **Protocol.** `StickerPack { pack_id, title, url? }` (common.proto) on
  `MessageCreateEvent` and `MessageCreateDispatch`: the message *is* the
  pack, its attachments the stickers in order. `Attachment.emojis` /
  `MediaMetadata.emojis`: a sticker's emojis. `Capabilities.
  supports_sticker_packs`. The text is the fallback ("Sticker pack: Title"
  and the pack's link), shown by a target that cannot send packs.
- **Core.** The message keeps the pack (JSON payload, no migration). Every
  routed send goes through `screen`; a pack to a connector that does not
  declare `supports_sticker_packs` loses the pack and its stickers there and
  goes as its text, so no target ever gets 120 single stickers.
- **Telegram.** `/pack` (exact, or `/pack@<name>` never) replying to a
  sticker: the connector reads the replied message, its sticker's set
  (`messages.getStickerSet`), downloads every sticker into the core with its
  emojis (the set's emoji packs, else the sticker's alt), and reports one
  message with the pack. Custom-emoji sets are refused. A `/pack` that
  replies to anything else is dropped with a log line.
- **mediaconv** serves `media.sticker_pack@1`: the stickers in (args name
  each one's MIME type and file name), each made a 512×512 WebP (padded,
  static ≤100 KB, animated ≤500 KB, quality stepped down until it fits; a
  `.tgs` is rasterized, a WebM transcoded), then the cover (96×96 WebP) and
  the thumbnail (252×252 JPEG) from the first. A sticker that cannot be made
  is left out; the result names the kept ones.
- **WhatsApp (both).** A dispatch with a pack: chunks of 60, each prepared
  by `media.sticker_pack`, zipped (store-only: `{pack_id}.webp` cover,
  `{base64url(sha256)}.webp` stickers), uploaded (`sticker-pack`; Rust also
  the thumbnail with the same key) and sent as a `StickerPackMessage`. The
  pack id is a UUID derived from the source pack id and the part, so the same
  set sent twice is the same pack. Like an album, the first pack's id is the
  copy, and a failure after it was sent is permanent.

## Steps

1. Protocol, model, core screen, runtime conversions; core tests.
2. mediaconv `media.sticker_pack@1` (real ffmpeg/ImageMagick encode tests).
3. Telegram `/pack`; tests.
4. whatsapp-rust packs; tests.
5. Go WhatsApp packs (no thumbnail); tests; the whatsmeow patch.
6. Docs, examples, module (mediaconv's functions), vendor hashes.

## Not done

- WhatsApp → Telegram packs.
- The Go connector's thumbnail (needs whatsmeow).
- Live test: WhatsApp has accepted packs built this way from WhatsApp Web's
  format; whether a set mixing static and animated stickers installs is to
  be seen.
