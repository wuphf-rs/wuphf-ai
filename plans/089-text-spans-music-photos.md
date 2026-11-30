# Plan 089: Text spans (linked mentions, labelled links) and Instagram photos with music

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P2
- **Effort**: M–L
- **Depends on**: — (087 and 088 sit on the unmerged `chat-state-override-aliases` branch; 089 takes the dispatch field after theirs)
- **Category**: protocol, core, WhatsApp, Telegram, Instagram, mediaconv

## Why

Three things the owner saw on the mirror (2026-11-30):

1. A WhatsApp mention arrives on Telegram as the text `@<name>`, which
   Telegram reads as a username: it links to whoever owns that username. An
   edit of a message with mentions arrived with raw `@<number>`s: both
   WhatsApp connectors rendered names on new messages only.
2. An Instagram share ends with the post's raw link, tracking query included.
   The owner asked for buttons, if they cost no rate limits.
3. An Instagram photo post with music arrives as the photo alone: the media
   API names the track under `music_metadata`, which the connector ignored.

## Design decisions (asked of the owner, 2026-11-30)

| # | Decision |
|---|---|
| 1 | **A mention links to the mentioned person's DM topic** in the same forum when their DM is mirrored there, else to `wa.me/<number>`; one with neither (a LID with no known number) stays text Telegram does not read as a username (a word joiner after the `@`). |
| 2 | **No buttons.** telegram-main is a user account: buttons need the helper bot (an inline query and a re-upload per message, a "via @bot" tag, none on albums). The share's link line becomes the canonical link, which Telegram shows as an "Open on Instagram" text link: no extra calls. |
| 3 | **A photo with music becomes one video**: the photo over the clip Instagram plays (start and length from `music_consumption_info`), made by mediaconv's new `media.still_video@1` (ffmpeg, H.264/AAC MP4, which WhatsApp plays too). The text names the track; without a provider the photo arrives alone. Single-photo posts only: a carousel's music plays over all its items. |

## Design

- **Spans** (`TextSpan` in common.proto) on `MessageCreateEvent`,
  `MessageEditEvent` and both dispatches: UTF-8 byte ranges of the text, a
  `link { url, label? }` or a `mention { user_chat_id, phone?, thread_id? }`.
  The text stays complete, so targets that cannot link ignore them. The core
  stores them on the message (JSON, no migration), replaces them on an edit,
  drops unsound ones (`sound_spans`), and per dispatch fills a mention's
  `thread_id` with the target chat's thread that mirrors the person's direct
  chat (`router/mentions.rs`: address forms → endpoint → conversation →
  its endpoint in the target chat). Spans alone never make an edit.
- **WhatsApp** (both connectors): `render_mentions` returns the spans; the
  mention's chat is the canonical id (as DM chats are reported) and the
  phone comes from a phone JID or its mapped phone form. Edits render their
  new body's mentions. The Go renderer now matches whole user parts only.
- **Telegram** (`links.go`): a `richText` of text and resolved links;
  `attributedText` renders plain runs and `TextURL` entities. A cut caption
  keeps the links that fit.
- **Instagram**: `postLinkSpans` canonicalizes a line that is a post link
  and labels it; `musicOf` reads `music_metadata` (licensed track or
  original sound). The web media API sends that object with every field
  null, so for a single photo `MediaCodec.musicFor` asks the app media API
  (`AppAPI.FetchMusic`, `i.instagram.com/api/v1/media/<id>/info/`, the
  session the forwarded-comment lookup uses): one more request per shared
  single photo. `MediaCodec.WithStillVideos` composes through
  `functions.StillVideoMaker`, downloads the MP4 and stores it as the
  connector's own attachment. `instagram.fetch_media` does the same and
  names the track in its result's `music`, which wuphf-misc appends to the
  caption. New key `functions_token_env` for the caller's invoke token.
- **mediaconv** serves `media.still_video@1` (image, then audio; optional
  `audio_start_ms`, `duration_ms` up to 90 s). The NixOS module allows it by
  default.

## Steps

1. Protocol, model, core (router mentions), runtime conversions; core tests.
2. Both WhatsApp connectors; tests.
3. Telegram rendering; tests through gotd's entity builder.
4. mediaconv function (a real ffmpeg encode in the tests), Instagram music and
   link lines, misc's caption; tests.
5. Docs (connector protocol, mediaconv, wiki), examples, module, vendor hashes.

## Not done

- A carousel with music keeps its photos without the track.
- WhatsApp targets ignore spans: a mention from Telegram is not turned into a
  WhatsApp mention.

## Notes

- Live test, 2026-12-01: the example post (`DgUWXGlsVpU`, an original sound)
  still arrived as the photo. Its web media API item had `music_metadata`
  with `music_info` and `original_sound_info` null; the logged-out GraphQL
  item names no audio either. The app media API names it in
  `original_sound_info` (`progressive_download_url`, 83 s, no clip window),
  the shape `musicOf` reads, so the connector now asks that API.
- Its first deploy failed to decode the app response with messagix's web
  types (the app API's `pk` is a number); `AppAPI.FetchMusic` now decodes
  its own `appMediaInfo` (music_metadata, video_versions, carousel_media)
  and tests run through it with the real response's id types.
