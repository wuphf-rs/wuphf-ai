# Plan 094: A named Status topic, and a Calls topic for WhatsApp calls

> **Executor instructions**: as plan 080.

## Status

- **Priority**: P2
- **Effort**: M–L
- **Depends on**: — (093 imports watgbridge's calls topic into what this
  plan defines; either order works)
- **Category**: protocol, core, whatsapp-rust, WhatsApp (Go)

## Why

The owner asked (2026-12-02):

1. **The Status topic is named `status@broadcast`.** Neither connector
   titles that chat. whatsapp-rust's `Names::title` returns `None` for
   `Server::Broadcast`. The Go connector's `chatNamer.resolve` falls through
   to `tagged("P", contactName(...))`, which is empty for it. The core then
   names the topic by its chat id.
2. **WhatsApp calls show nowhere.** watgbridge posted every incoming call
   into a "Calls" topic. wuphf never added that. Both libraries report
   calls, and neither connector listens:
   - whatsapp-rust (`f326af66`) has `Event::IncomingCall` (with
     `CallAction::Offer { is_video, group_jid }`,
     `OfferNotice { is_video, is_group }`, `Terminate`, …),
     `Event::MissedCall` (an offer replayed from the offline queue) and
     `Event::CallEndedElsewhere` (`ElsewhereOutcome`: accepted or rejected
     on another of our devices).
   - whatsmeow (the `wuphf-rs` fork) has `events.CallOffer`,
     `CallOfferNotice` (group calls, `Media` = audio/video),
     `CallTerminate` (`Reason`), `CallAccept` and `CallReject`.

## Design decisions (owner, 2026-12-02)

| # | Decision |
|---|---|
| 1 | **Names**: `📢 Status` and `📞 Calls`. |
| 2 | **Ring, then outcome**: a note when a call rings, edited once the call ends: missed, answered on another device, or declined on another device. |
| 3 | **Calls topic only**: no note in the caller's own topic. The note links to the caller's topic when one exists. |
| 4 | **093 reuses watgbridge's `calls` topic** as wuphf's Calls topic. |

## Design

### Status title (both connectors)

`status@broadcast` is titled `📢 Status`, in whatsapp-rust's `Names::title`
(the `Server::Broadcast` arm, status only) and in Go's `chatNamer.resolve`
(`isStatusBroadcast`). Broadcast lists are not affected: plan 085 already
moves them to DMs. A Status topic named `status@broadcast` today has no
stored title (or the id). The first story after the update therefore
renames it through `retitle_conversation`; `/resync` renames it at once.

### Protocol (client.proto)

A new frame `CallEvent call = 19`:

```
message CallEvent {
  string call_id = 1;          // the offer's call id (not the stanza id)
  string caller_id = 2;        // canonical JID
  string caller_name = 3;      // as a sender name is resolved
  optional string group_chat_id = 4;   // a group call's group, canonical
  bool video = 5;
  Phase phase = 6;
  int64 timestamp_ms = 7;
  enum Phase {
    RINGING = 0;               // an offer or group offer notice
    ENDED = 1;                 // terminated (by the caller, or after ringing out)
    MISSED = 2;                // never rang: replayed from the offline queue
    ANSWERED_ELSEWHERE = 3;
    DECLINED_ELSEWHERE = 4;
  }
}
```

Connectors only map library events to phases. They keep no per-call state
and do not decide what "missed" means: the core does.

- **whatsapp-rust**: `Offer` / `OfferNotice` → `RINGING`; `Terminate` →
  `ENDED`; `MissedCall` → `MISSED`; `CallEndedElsewhere` → `ANSWERED_ELSEWHERE`
  or `DECLINED_ELSEWHERE`. Other actions (preaccept, accept, reject, rekey)
  are ignored. Offers *we* placed are ignored.
- **Go**: `CallOffer` / `CallOfferNotice` → `RINGING`; `CallTerminate` →
  by `Reason`. Check what whatsmeow sends when another device of ours
  answers or declines (`CallAccept` / `CallReject` from our own JID, or a
  terminate reason), and map it to the `*_ELSEWHERE` phases. If it cannot
  be told apart, report `ENDED`.

### Core

- **The Calls chat** is a core-owned chat on the reporting connector:
  chat id `calls`. That cannot collide with a JID, because those always
  contain `@`. Its title is `📞 Calls`, and its profile is receive-only
  (`posting.messages = false`, `reactions = false`), so anything typed in
  the topic gets plan 083's 👎 and note. It goes through the routing rules
  like any chat: a `many-to-one` rule mirrors it into its own topic, and
  `except_chats = ["<connector>:calls"]` turns it off.
- **Ringing** becomes a new message in that chat, with source copy
  `native_id = call_id`. It is deduplicated with `claim_event` on
  `(connector, calls, call_id)`, so a replayed offer does not post twice.
  - 1:1: "📞 Bob is calling", or "📹 Bob is video calling".
  - Group: "📞 Bob is calling in [G] Family", or the video form.
  - The caller's name (and the group's) links to their topic when one exists
    in the same forum, as plan 089's mentions do: `TextSpan` link, else
    `wa.me`.
- **The outcome edits that message** (looked up by
  `message_id_for_copy(calls endpoint, call_id)`):
  - `ENDED` after `RINGING` with no outcome yet → "📞 Missed call from Bob".
  - `MISSED` with no ringing message → a new message "📞 Missed call from
    Bob" (sent while we were offline), keyed the same way.
  - `ANSWERED_ELSEWHERE` → "📞 Bob called · answered on another device".
  - `DECLINED_ELSEWHERE` → "📞 Bob called · declined on another device".
  - An outcome after an outcome is ignored, so the first one wins. An
    `ENDED` that follows `ANSWERED_ELSEWHERE` (the call finished normally)
    does not change the note to missed.
  - The call's state lives in the message itself (its current text tells
    "ringing" from "settled"). Keep it as a small enum on the message's
    payload (`Message.call: Option<CallState>`, JSON, no migration),
    not parsed back out of the text.
- **Rendering stays in the core**, so both WhatsApp connectors (and any
  later platform that reports calls) read the same.

### Telegram

Nothing new: ringing is a normal message (it notifies), and the outcome is
an edit (silent).

## Tests

- core: ringing posts once and a replay does not post again; ended after
  ringing reads missed; answered and declined elsewhere read so, and a
  later ended keeps that text; missed with nothing rung posts a new missed
  note; a group call names its group; the caller links to their topic when
  one exists, else `wa.me`; typing in the Calls topic gets 👎;
  `except_chats` with `:calls` posts nothing; the Calls topic is titled
  `📞 Calls`.
- whatsapp-rust: each library event maps to its phase; our own offers and
  other actions are ignored; `status@broadcast` is titled `📢 Status` and a
  broadcast list is not.
- Go: the same mapping and title tests.

## Not now

- Calls the owner places from the phone.
- Answering or declining from Telegram, or real call forwarding (plan 024).
- A per-chat setting to mute calls from one person; `except_chats` turns off
  the whole topic only.

## Notes (as built, 2026-12-02)

- whatsmeow reports "answered / declined on another device" the same way
  whatsapp-rust does: as a `CallTerminate` whose `Reason` is
  `accepted_elsewhere` / `rejected_elsewhere`. Both connectors map those
  reasons, so the Go connector tells the outcomes apart too.
- whatsapp-rust also raises `MissedCall` (`Offline` → `MISSED`, `Remote` →
  `ENDED`) and `CallEndedElsewhere` alongside the terminate; the core takes
  the first outcome and ignores the rest, so the double report is harmless.
- whatsmeow does not expose the `offline` attribute of a replayed offer: an
  offer replayed while the Go connector was offline rings, and its replayed
  terminate then reads it missed.
- Nothing is ever sent into a core-owned chat: `Core::screen` refuses a
  message or an edit for it (👎 and the note) and drops anything else (mark
  read, pin / mute / archive, typing, deletes). Health probes skip it.
- The info card is posted for the Calls topic like any topic (it names the
  connector).
